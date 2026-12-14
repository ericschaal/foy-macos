"""Verify CLR declarations, Unity serialization metadata and method bodies without loading game code."""
from collections import Counter

import dnfile
from dncil.cil.body.reader import read_method_body_from_bytes

from text.script_data import static_arrays


def method_body(pe, method):
    return read_method_body_from_bytes(pe.get_data(method.Rva, 65536))


def assembly(row):
    return (str(row.Name), str(row.Culture), row.MajorVersion, row.MinorVersion, row.BuildNumber,
            row.RevisionNumber, row.struct.Flags, row.PublicKey.value if row.PublicKey else b"")


def type_references(pe):
    rows = pe.net.mdtables.TypeRef.rows
    return [(str(t.TypeNamespace), str(t.TypeName), t.ResolutionScope.table.name,
             t.ResolutionScope.row_index) for t in rows]


def check_references(original, rebuilt, managed):
    # Unity's reference assemblies and the player's Mono libraries can disagree
    # on the declaring assembly. Require an actual export forwarding the type.
    scopes = original.net.mdtables.AssemblyRef.rows
    for before, after in zip(type_references(original), type_references(rebuilt), strict=True):
        if before == after:
            continue
        if before[:3] != after[:3] or before[2] != "AssemblyRef":
            raise ValueError(f"Different CLR type reference {before} -> {after}")
        source = str(scopes[before[3] - 1].Name)
        target = str(scopes[after[3] - 1].Name)
        pe = dnfile.dnPE(data=(managed / (source + ".dll")).read_bytes(), clr_lazy_load=True)
        exports = pe.net.mdtables.ExportedType
        if not exports or not any(
            t.Flags.tdForwarder and (str(t.TypeNamespace), str(t.TypeName)) == before[:2]
            and t.Implementation.table.name == "AssemblyRef" and str(t.Implementation.row.Name) == target
            for t in exports.rows
        ):
            raise ValueError(f"No forwarding entry for {before[:2]} from {source} to {target}")


class Metadata:
    """Compare method operands by their declarations when adding a method renumbers CLR tokens."""

    def __init__(self, pe):
        self.pe = pe
        tables = pe.net.mdtables
        self.tokens = {}
        self.methods = {}
        self.api = {}
        types = []
        for i, t in enumerate(tables.TypeDef.rows, 1):
            fields = [(str(f.row.Name), f.row.struct.Flags, f.row.Signature.value) for f in t.FieldList]
            types.append((str(t.TypeNamespace), str(t.TypeName), t.struct.Flags, self.ref(t.Extends), fields))
            for method in t.MethodList:
                row = method.row
                key = (i, str(row.Name), row.Signature.value)
                if key in self.methods:
                    raise ValueError(f"Duplicate method {key}")
                self.methods[key] = row
                self.tokens[6, method.row_index] = key
                params = []
                for param in row.ParamList:
                    self.tokens[8, param.row_index] = (key, param.row.Sequence)
                    params.append((str(param.row.Name), param.row.struct.Flags, param.row.Sequence))
                self.api[key] = (row.struct.Flags, row.struct.ImplFlags, params)
        for i, r in enumerate(tables.MemberRef.rows, 1):
            self.tokens[10, i] = ("external", self.ref(r.Class), str(r.Name), r.Signature.value)
        for i, r in enumerate(tables.StandAloneSig.rows, 1):
            self.tokens[17, i] = ("locals", r.Signature.value)
        for i, r in enumerate(tables.MethodSpec.rows, 1):
            self.tokens[43, i] = ("generic", self.ref(r.Method), r.Instantiation.value)

        ref = self.ref
        self.types = types
        self.data = {
            "assembly": [assembly(r) for r in tables.Assembly.rows],
            "dependencies": [assembly(r) for r in tables.AssemblyRef.rows],
            "types, field signatures and order": types,
            "nesting": [(ref(r.NestedClass), ref(r.EnclosingClass)) for r in tables.NestedClass.rows],
            "class layout": [(r.PackingSize, r.ClassSize, ref(r.Parent)) for r in tables.ClassLayout.rows],
            "interfaces": Counter((ref(r.Class), ref(r.Interface)) for r in tables.InterfaceImpl.rows),
            "type specs": [r.Signature.value for r in tables.TypeSpec.rows],
            "attributes": Counter((ref(r.Parent), ref(r.Type), r.Value.value) for r in tables.CustomAttribute.rows),
            "property owners": [(ref(r.Parent), r.struct.PropertyList_Index) for r in tables.PropertyMap.rows],
            "properties": [(str(r.Name), r.struct.Flags, r.Type.value) for r in tables.Property.rows],
            "event owners": [(ref(r.Parent), r.struct.EventList_Index) for r in tables.EventMap.rows],
            "events": [(str(r.Name), r.struct.EventFlags, ref(r.EventType)) for r in tables.Event.rows],
            "accessors": Counter((r.struct.Semantics, ref(r.Method), ref(r.Association))
                                 for r in tables.MethodSemantics.rows),
            "overrides": Counter((ref(r.Class), ref(r.MethodBody), ref(r.MethodDeclaration))
                                 for r in tables.MethodImpl.rows),
            "constants": Counter((ref(r.Parent), r.Type, r.Value.value) for r in tables.Constant.rows),
            "generic params": [(str(r.Name), r.struct.Flags, r.Number, ref(r.Owner)) for r in tables.GenericParam.rows],
            "constraints": [(ref(r.Owner), ref(r.Constraint)) for r in tables.GenericParamConstraint.rows],
            "user strings": pe.net.metadata.streams[b"#US"].__data__,
            "static data": list(static_arrays(pe)),
        }

    def ref(self, index):
        if not index.row_index:
            return None
        key = (index.table.number, index.row_index)
        return self.tokens.get(key, key)

    def token(self, value):
        key = (value.table, value.rid)
        return self.tokens.get(key, key)

    def body(self, key):
        method = self.methods[key]
        if not method.Rva:
            return None
        body = method_body(self.pe, method)
        local = self.token(body.local_var_sig_tok) if body.local_var_sig_tok else None
        instructions = [(op.opcode_bytes, self.token(op.operand) if hasattr(op.operand, "table") else op.operand_bytes)
                        for op in body.instructions]
        return (body.max_stack, local, instructions, body.raw_bytes[body.header_size + body.code_size:])

    def name(self, key):
        namespace, owner = self.types[key[0] - 1][:2]
        return f"{namespace}.{owner}.{key[1]}"


class Comparison:
    def __init__(self, original, managed):
        self.original = Metadata(original)
        self.managed = managed

    def declarations(self, path):
        old = self.original
        new = Metadata(dnfile.dnPE(data=path.read_bytes()))
        for field, value in old.data.items():
            if new.data[field] != value:
                raise ValueError(f"Different TextMesh Pro {field}")
        check_references(old.pe, new.pe, self.managed)
        for key, value in old.api.items():
            if new.api.get(key) != value:
                raise ValueError(f"Changed signature or access flags of {old.name(key)}")
        return new

    def baseline(self, path):
        old = self.original
        new = self.declarations(path)
        if new.api != old.api:
            raise ValueError("Unexpected method in upstream build")
        for name in (b"#Blob", b"#Strings"):
            if old.pe.net.metadata.streams[name].__data__ != new.pe.net.metadata.streams[name].__data__:
                raise ValueError(f"Different upstream metadata stream {name}")
        count = 0
        for key, method in old.methods.items():
            replacement = new.methods[key]
            if not method.Rva and not replacement.Rva:
                continue
            if method_body(old.pe, method).raw_bytes != method_body(new.pe, replacement).raw_bytes:
                raise ValueError(f"Original IL mismatch for {old.name(key)}")
            count += 1
        return count

    def candidate(self, path):
        old = self.original
        new = self.declarations(path)
        added, = new.api.keys() - old.api.keys()
        if new.name(added) != "TMPro.TMP_MeshInfo.UploadActiveTriangles" or not new.methods[added].Flags.mdAssem:
            raise ValueError("Expected one assembly-internal mesh submission helper")
        changed = []
        for key in old.methods:
            body = new.body(key)
            if body == old.body(key):
                continue
            changed.append(old.name(key))
            if body is None or sum(operand == added for _, operand in body[2]) != 2:
                raise ValueError(f"Expected primary and fallback mesh submissions in {old.name(key)}")
        changed.sort()
        if changed != ["TMPro.TextMeshPro.GenerateTextMesh", "TMPro.TextMeshProUGUI.GenerateTextMesh"]:
            raise ValueError(f"Unexpected changes to TextMesh Pro methods {changed}")
        tables = old.pe.net.mdtables
        return {
            "types": len(old.types), "fields": len(tables.Field.rows), "attributes": len(tables.CustomAttribute.rows),
            "method_signatures": len(old.api), "changed_methods": changed, "internal_helper": new.name(added),
        }
