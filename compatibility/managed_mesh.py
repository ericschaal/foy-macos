"""Trace Unity CPU mesh reads from managed startup code to serialized mesh fields.

Only direct calls on the component, same-object mesh providers and simple local
aliases are followed. This is a conservative static analysis, not a CIL interpreter.
Conditional paths are possible reads. Unknown receivers never select an asset.
"""
from collections import Counter, defaultdict
from dataclasses import dataclass
import gc
from pathlib import Path

import dnfile
from dncil.cil.body import CilMethodBody
from dncil.cil.body.reader import CilMethodBodyReaderBytes
from dnfile.utils import read_compressed_int
import UnityPy

from .managed import generator_for, managed_node
from .mesh_access import resolve, serialized_files

STARTUP = {"Awake", "OnEnable", "Start"}
PROVIDERS = {"SkinnedMeshRenderer", "MeshFilter", "MeshCollider"}
CPU_READS = {
    "get_vertices", "get_normals", "get_tangents", "get_colors", "get_colors32",
    "get_triangles", "get_boneWeights", "get_bindposes", "get_uv",
    *(f"get_uv{i}" for i in range(2, 9)),
    "GetVertices", "GetNormals", "GetTangents", "GetColors", "GetUVs", "GetIndices",
    "GetTriangles", "GetBindposes", "GetAllBoneWeights", "GetBonesPerVertex",
    "GetBlendShapeFrameVertices", "GetVertexBufferData", "GetIndexBufferData",
}


@dataclass(frozen=True)
class Source:
    field: str = ""
    provider: str = ""


def unity_calls(tables):
    """Resolve the assembly's own MemberRef and generic MethodSpec tokens."""
    calls = {}
    for i, member in enumerate(tables.MemberRef or (), 1):
        parent = member.Class.row
        if str(getattr(parent, "TypeNamespace", "")) != "UnityEngine":
            continue
        owner, name = str(parent.TypeName), str(member.Name)
        if owner not in PROVIDERS | {"Mesh", "Object", "Component", "GameObject"}:
            continue
        calls[0x0A000000 | i] = owner, name, argument_count(member)
    for i, spec in enumerate(tables.MethodSpec or (), 1):
        if spec.Method.table is tables.MemberRef:
            target = calls.get(0x0A000000 | spec.Method.row_index)
            if target:
                calls[0x2B000000 | i] = target
    return calls


def argument_count(method):
    # ECMA-335 signatures encode optional generic arity before argument count.
    signature = method.Signature.value
    start = 1
    if signature[0] & 0x10:
        start += read_compressed_int(signature[start:])[1]
    return read_compressed_int(signature[start:])[0]


def startup_reads(methods, fields, calls, instructions):
    """Return possible field reads in call order. Never infer reads from a draw or BakeMesh."""
    reads, review = {}, set()

    def visit(token):
        if token in seen:
            return
        seen.add(token)
        stack, locals_ = [], {}
        guarded = False
        for op in instructions(token):
            code = op.mnemonic
            operand = getattr(op.operand, "value", None)
            if code == "ldarg.0":
                stack.append("this")
            elif code == "ldfld":
                receiver = stack.pop() if stack else None
                stack.append(Source(fields[operand]) if receiver == "this" and operand in fields else None)
            elif code.split(".")[0] in ("ldloc", "stloc"):
                slot = op.operand.index if op.operand is not None else int(code[-1])
                if code.startswith("ldloc"):
                    stack.append(locals_.get(slot))
                else:
                    locals_[slot] = stack.pop() if stack else None
            elif code == "dup" and stack:
                stack.append(stack[-1])
            elif code in ("call", "callvirt"):
                owner, name, argc = calls.get(operand, ("", "", 0))
                receiver = stack[-1 - argc] if len(stack) > argc else None
                result = None
                if operand in methods and receiver == "this":
                    visit(operand)
                elif owner == "Component" and name == "get_gameObject" and receiver == "this":
                    result = "this"
                elif owner in {"Component", "GameObject"} and name == "GetComponent" and receiver == "this":
                    result = "sibling"
                elif owner in PROVIDERS and receiver == "sibling":
                    if name in ("set_mesh", "set_sharedMesh") and argc == 1:
                        value = stack[-1]
                        # Competing assignments may be in different branches.
                        bound[owner] = value if bound.get(owner, value) == value else None
                    elif name in ("get_mesh", "get_sharedMesh"):
                        source = bound.get(owner, Source())
                        if isinstance(source, Source):
                            result = Source(source.field, owner)
                elif owner == "Object" and name == "Instantiate" and argc == 1 and stack:
                    result = stack[-1]
                elif owner == "Mesh" and name == "get_isReadable":
                    guarded = True
                elif owner == "Mesh" and name == "CombineMeshes":
                    review.add("runtime CombineInstance array")
                elif owner == "Mesh" and name in CPU_READS:
                    if guarded or not isinstance(receiver, Source):
                        review.add("readability guard" if guarded else "runtime or computed mesh")
                    else:
                        reads.setdefault(receiver, (methods[token], name))
                # Do not let an unrecognized call propagate a stale receiver.
                stack[:] = [result]
            elif code.startswith(("ldc.", "ldarg", "ldnull")):
                stack.append(None)
            elif code != "nop":
                stack.clear()

    for root, name in methods.items():
        if name in STARTUP:
            seen, bound = set(), {}
            visit(root)
    return reads, review


def scan_assembly(path, types):
    """Inspect method bodies without loading any game code into a runtime."""
    binary = path.read_bytes()
    if b"Mesh\0" not in binary:
        return {}
    pe = dnfile.dnPE(data=binary, clr_lazy_load=True)
    table = pe.net.mdtables
    calls = unity_calls(table)
    reader = CilMethodBodyReaderBytes(binary)
    plans = {}
    for cls in table.TypeDef:
        name = f"{cls.TypeNamespace}.{cls.TypeName}".lstrip(".")
        if name not in types:
            continue
        methods = {}
        for method in cls.MethodList:
            row = method.row
            if row.Rva and not row.Flags.mdStatic:
                token = 0x06000000 | method.row_index
                methods[token] = str(row.Name)
                calls[token] = name, methods[token], argument_count(row)
        fields = {0x04000000 | f.row_index: str(f.row.Name) for f in cls.FieldList}
        visited = set()

        def instructions(token):
            visited.add(token)
            rva = table.MethodDef.rows[(token & 0xFFFFFF) - 1].Rva
            reader.seek(pe.get_offset_from_rva(rva))
            return CilMethodBody(reader).instructions

        reads, review = startup_reads(methods, fields, calls, instructions)
        # A serialized script can expose optional tooling, coroutine or event
        # paths. Presence of their APIs alone is insufficient to select meshes.
        for token in methods.keys() - visited:
            for op in instructions(token):
                if op.mnemonic in ("call", "callvirt"):
                    owner, api, _ = calls.get(op.operand.value, ("", "", 0))
                    if owner == "Mesh" and (api in CPU_READS or api == "CombineMeshes"):
                        review.add("outside startup calls")
                        break
            if "outside startup calls" in review:
                break
        if reads or review:
            plans[name] = reads, review
    pe.close()
    return plans


def script_plans(data, scripts):
    classes = defaultdict(lambda: defaultdict(list))
    for obj in scripts.objects.values():
        if obj.type.name == "MonoScript":
            script = obj.read_typetree()
            assembly = script["m_AssemblyName"].removesuffix(".dll")
            name = f"{script['m_Namespace']}.{script['m_ClassName']}".lstrip(".")
            classes[assembly][name].append(obj.path_id)
    plans = {}
    for assembly, types in classes.items():
        path = data / "Managed" / (assembly + ".dll")
        if path.parent != data / "Managed" or not path.is_file():
            continue
        for name, (reads, review) in scan_assembly(path, types).items():
            for pid in types[name]:
                plans[pid] = (assembly, name, reads, review)
    return plans


def resolve_uses(obj, node, reads, files, roles, stats):
    """Resolve typed fields or a sibling's mesh, never arbitrary PPtrs in a blob."""
    native = obj.parse_monobehaviour_head()
    if not native.m_Enabled or not native.m_GameObject.m_PathID:
        stats["inactive"] += 1
        return
    tree = obj.read_typetree(node)
    if (resolve(files, tree["m_Script"]) != (files[native.m_Script.m_FileID], native.m_Script.m_PathID)
            or resolve(files, tree["m_GameObject"]) != (files[0], native.m_GameObject.m_PathID)
            or tree["m_Enabled"] != native.m_Enabled):
        raise ValueError("Managed and native script headers do not agree")
    owner = obj.assets_file.objects[native.m_GameObject.m_PathID].read_typetree()
    if not owner["m_IsActive"]:
        stats["inactive"] += 1
        return
    providers = {}
    for item in owner["m_Component"]:
        ptr = item["component"]
        if ptr["m_PathID"] and not ptr["m_FileID"]:
            sibling = obj.assets_file.objects[ptr["m_PathID"]]
            if sibling.type.name in PROVIDERS:
                providers[sibling.type.name] = sibling
    fields = {child.m_Name for child in node.m_Children if child.m_Type in ("PPtr<Mesh>", "PPtr<$Mesh>")}
    for source, role in reads.items():
        if source.provider and source.provider not in providers:
            continue
        if source.field:
            if source.field not in fields:
                stats["uncertain"][role + " (nonserialized source)"] += 1
                continue
            ptr = tree[source.field]
        else:
            ptr = providers[source.provider].read_typetree()["m_Mesh"]
        ref = resolve(files, ptr)
        if ref:
            roles[ref].add(role)
            stats["references"][role] += 1
        else:
            stats["uncertain"][role + " (empty source)"] += 1


def analyze(data: Path):
    scripts = UnityPy.load(str(data / "globalgamemanagers.assets")).file
    plans = script_plans(data, scripts)
    generator = generator_for(data, scripts.unity_version)
    paths = list(serialized_files(data))
    names = {Path(p).name.casefold(): p for p in paths}
    roles = defaultdict(set)
    stats = dict(references=Counter(), uncertain=Counter(), inactive=0)
    for path in paths:
        file = UnityPy.load(str(data / path)).file
        files = {i: names.get(ref.name.casefold(), ref.path) for i, ref in enumerate(file.externals, 1)}
        files[0] = path
        selected = {}
        for i, script in enumerate(file.script_types):
            pid = script.local_identifier_in_file
            if files.get(script.local_serialized_file_index) == "globalgamemanagers.assets" and pid in plans:
                selected[i] = plans[pid]
        if selected:
            nodes = {}
            for obj in file.objects.values():
                if obj.type.name != "MonoBehaviour" or obj.serialized_type.script_type_index not in selected:
                    continue
                index = obj.serialized_type.script_type_index
                assembly, name, reads, review = selected[index]
                for reason in review:
                    stats["uncertain"][f"{name} ({reason})"] += 1
                if not reads:
                    continue
                if index not in nodes:
                    node = managed_node(obj, generator, assembly, name)
                    reasons = {s: f"{name}.{s.field or s.provider} via {method} -> Mesh.{api}"
                               for s, (method, api) in reads.items()}
                    nodes[index] = node, reasons
                resolve_uses(obj, *nodes[index], files, roles, stats)
        del file
        gc.collect()
    stats["meshes"] = len(roles)
    return dict(roles), stats
