"""Verify the exact game variant and isolate the render-time AA policy changes."""
from collections import Counter

import dnfile

from text.script_data import static_arrays
from text.verify import assembly, check_references, method_body

LAYER = "PostProcessLayer"
UTIL = "RuntimeUtilities"
CHANGES = {
    "PostProcessLayer.SetupContext": 1,
    "PostProcessLayer.Render": 2,
    "PostProcessLayer.RenderBuiltins": 1,
    "PostProcessLayer.RenderFinalPass": 2,
    "RuntimeUtilities.IsTemporalAntialiasingActive": 1,
}
# ECMA-335 method signatures. All arguments are int32. Only Begin returns int32.
NATIVE = {
    "FOYBeginShaderPreparation": bytes.fromhex("00 03 08 08 08 08"),
    "FOYShaderPreparationProgress": bytes.fromhex("00 01 01 08"),
    "FOYEndShaderPreparation": bytes.fromhex("00 01 01 08"),
}
HELPERS = {
    LAYER: {"EffectiveAntialiasing", "SetAntialiasing", "TryLocalAntialiasing"},
    UTIL: {"LocalAntialiasing", "ParseLocalAntialiasing", "ReadLocalAntialiasing", "GameBundle",
           "HasParallelWarmup", "BeginWarmup", "WarmLayout", "WarmScene", "WarmResident", "WarmBatch",
           "WarmRequests", "WarmComplete", *NATIVE},
}
TARGET_HELPERS = {LAYER: {"RenderTemporal"}, UTIL: {"CanShareColor"},
                  "TemporalAntialiasing": {"RenderTargets"}}
TARGET_METHODS = {"PostProcessLayer.Render", "TemporalAntialiasing.Render"}
FIELDS = {LAYER: {"m_HasLocalAA", "m_LocalAA"},
          UTIL: {"s_LocalAA", "s_Prewarm", "s_WarmFull", "s_WarmAutomatic", "s_WarmRows", "s_WarmMasks", "s_WarmLayouts",
                 "s_WarmIds", "s_WarmGroups", "s_WarmCalls", "s_WarmVariants", "s_WarmStartup",
                 "s_WarmFailed", "s_WarmLimited", "s_WarmTime", "s_WarmMax"}}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def check_native(t, policy):
    """Only private static imports from the main executable may extend the renderer."""
    expected = NATIVE if policy else {}
    modules = [str(m.Name) for m in t.ModuleRef or ()]
    require(modules == (["__Internal"] if policy else []) and not t.FieldMarshal, "Unexpected native module or marshal")
    methods = {i for i, method in enumerate(t.MethodDef, 1) if method.Flags.mdPinvokeImpl}
    actual = {}
    for row in t.ImplMap or ():
        target = row.MemberForwarded
        name = str(row.ImportName)
        require(row.ImportScope.row_index == 1 and row.struct.MappingFlags == 0x100
                and target.table.number == 6 and target.row_index in methods and name not in actual,
                "Unexpected native binding")
        method = target.row
        # PinvokeImpl | HideBySig | Static | Private, with PreserveSig and no body.
        require(str(method.Name) == name and method.struct.Flags == 0x2091
                and method.struct.ImplFlags == 0x80 and not method.Rva, "Unexpected native method")
        methods.remove(target.row_index)
        actual[name] = method.Signature.value
    require(not methods and actual == expected, "Unexpected native imports or signatures")


def signature(blob, refs, *, type_spec=False):
    """Decode the ECMA-335 signature subset here. Roslyn renumbers TypeRefs."""
    data = iter(blob)

    def number():
        x = next(data)
        if x < 128:
            return x
        if x < 192:
            return ((x & 63) << 8) | next(data)
        require(x < 224, "Invalid compressed integer")
        return ((x & 31) << 24) | (next(data) << 16) | (next(data) << 8) | next(data)

    def vector(f):
        return tuple(f() for _ in range(number()))

    def element():
        kind = next(data)
        if kind in (0x11, 0x12):  # value type or class
            code = number()
            if code & 3 == 1:  # TypeRef
                return kind, refs[code >> 2]
            require(code & 3 == 0, "Unexpected embedded type specification")
            return kind, code >> 2  # TypeDef order is checked independently
        if kind == 0x15:
            return kind, element(), vector(element)
        if kind == 0x14:
            return kind, element(), number(), vector(number), vector(number)
        if kind in (0x10, 0x1D, 0x45):
            return kind, element()
        if kind in (0x13, 0x1E):
            return kind, number()
        require(1 <= kind <= 0x0E or kind in (0x18, 0x19, 0x1C), f"Unknown element type {kind}")
        return kind

    if type_spec:
        result = element()
    else:
        header = next(data)
        if header == 6:  # field
            result = header, element()
        elif header in (7, 10):  # locals or generic instantiation
            result = header, vector(element)
        else:
            generic = number() if header & 0x10 else 0
            count = number()
            result = header, generic, element(), tuple(element() for _ in range(count))
    require(next(data, None) is None, "Trailing bytes in signature")
    return result


class Image:
    """Compare operands by owner, name and resolved signature, independent of row numbers."""

    def __init__(self, pe, *, forwarded=None, policy=False):
        self.pe = pe
        t = pe.net.mdtables
        check_native(t, policy)
        self.tokens = {}
        self.methods = {}
        self.additions = {}
        self.extra_rows = {}
        self.new_fields = set()
        self.api = {}
        self.types = {}
        refs = {}
        # The Game -> baseline forwarding check precedes this comparison.
        for i, row in enumerate((forwarded or t).TypeRef, 1):
            scope = row.ResolutionScope
            parent = refs[scope.row_index] if scope.table.number == 1 else (scope.table.number, scope.row_index)
            refs[i] = (str(row.TypeNamespace), str(row.TypeName), parent)
            self.tokens[1, i] = ("ref", refs[i])

        def sig(value):
            return signature(value.value, refs)

        for i, row in enumerate(t.TypeSpec, 1):
            self.tokens[27, i] = ("spec", signature(row.Signature.value, refs, type_spec=True))
        for i, row in enumerate(t.TypeDef, 1):
            owner = str(row.TypeName)
            fields = []
            for item in row.FieldList:
                r = item.row
                name = str(r.Name)
                key = "field", i, name, sig(r.Signature)
                self.tokens[4, item.row_index] = key
                if policy and name in FIELDS.get(owner, ()):
                    require(r.Flags.fdPrivate and (r.Flags.fdStatic if owner == UTIL else r.Flags.fdNotSerialized),
                            f"Unprotected policy field {name}")
                    self.new_fields.add(name)
                else:
                    fields.append((key, r.struct.Flags))
            self.types[i] = (str(row.TypeNamespace), owner, row.struct.Flags, self.ref(row.Extends), fields)
            for item in row.MethodList:
                r = item.row
                name = str(r.Name)
                key = "method", i, name, sig(r.Signature)
                self.tokens[6, item.row_index] = key
                require(key not in self.methods, f"Duplicate method {owner}.{name}")
                params = []
                for p in r.ParamList:
                    self.tokens[8, p.row_index] = (key, p.row.Sequence)
                    params.append((p.row.Sequence, str(p.row.Name), p.row.struct.Flags))
                if policy and (name in HELPERS.get(owner, ()) or name in TARGET_HELPERS.get(owner, ())):
                    require(r.Flags.mdPrivate or r.Flags.mdAssem, f"Public policy method {name}")
                    require(name not in self.additions, f"Duplicate policy method {name}")
                    self.additions[name] = key
                    self.extra_rows[key] = r
                else:
                    self.api[key] = (r.struct.Flags, r.struct.ImplFlags, params)
                    self.methods[key] = r
        for i, row in enumerate(t.MemberRef, 1):
            self.tokens[10, i] = ("external", self.ref(row.Class), str(row.Name), sig(row.Signature))
        for i, row in enumerate(t.StandAloneSig, 1):
            self.tokens[17, i] = ("locals", sig(row.Signature))
        for i, row in enumerate(t.MethodSpec, 1):
            self.tokens[43, i] = ("generic", self.ref(row.Method), sig(row.Instantiation))
        ref = self.ref
        self.data = {
            "identity": [assembly(r) for r in t.Assembly],
            "dependencies": [assembly(r) for r in t.AssemblyRef],
            "script types and fields": self.types,
            "API": self.api,
            "layout": [(ref(r.Parent), r.PackingSize, r.ClassSize) for r in t.ClassLayout],
            "nesting": [(ref(r.NestedClass), ref(r.EnclosingClass)) for r in t.NestedClass],
            "attributes": Counter((ref(r.Parent), ref(r.Type), r.Value.value) for r in t.CustomAttribute),
            "property owners": [(ref(r.Parent), r.struct.PropertyList_Index) for r in t.PropertyMap],
            "properties": [(str(r.Name), r.struct.Flags, sig(r.Type)) for r in t.Property],
            "accessors": Counter((r.struct.Semantics, ref(r.Method), ref(r.Association)) for r in t.MethodSemantics),
            "interfaces": Counter((ref(r.Class), ref(r.Interface)) for r in t.InterfaceImpl),
            "overrides": Counter((ref(r.Class), ref(r.MethodBody), ref(r.MethodDeclaration)) for r in t.MethodImpl),
            "constants": Counter((ref(r.Parent), r.Type, r.Value.value) for r in t.Constant),
            "generic types": [(str(r.Name), r.struct.Flags, r.Number, ref(r.Owner)) for r in t.GenericParam],
            "constraints": [(ref(r.Owner), ref(r.Constraint)) for r in t.GenericParamConstraint],
            "static data": list(static_arrays(pe)),
        }
        require(t.Event is None and t.EventMap is None, "Unexpected events")

    def ref(self, r):
        if not r.row_index:
            return None
        key = r.table.number, r.row_index
        return self.tokens.get(key, key)

    def operand(self, token):
        if token.table == 0x70:
            return "string", self.pe.net.user_strings.get(token.rid).value
        key = token.table, token.rid
        return self.tokens.get(key, key)

    def name(self, key):
        return self.types[key[1]][1] + "." + key[2]

    def body(self, key):
        row = self.methods[key] if key in self.methods else self.extra_rows[key]
        if not row.Rva:
            return None
        body = method_body(self.pe, row)
        local = self.operand(body.local_var_sig_tok) if body.local_var_sig_tok else None
        instructions = [(i.opcode.name, self.operand(i.operand) if hasattr(i.operand, "table") else i.operand_bytes)
                        for i in body.instructions]
        return body.max_stack, local, instructions, body.raw_bytes[body.header_size + body.code_size:]


def declarations(before, after):
    for name in before.data:
        require(before.data[name] == after.data[name], f"Different post-processing {name}")



def baseline(original, path, managed):
    """Match the two project settings before introducing any local preference."""
    clean = dnfile.dnPE(data=path.read_bytes())
    # The game's System.dll forwards Queue<T> to mscorlib. Require evidence for
    # every changed type scope before comparing the resolved declarations.
    check_references(original, clean, managed)
    stock = Image(original, forwarded=clean.net.mdtables)
    rebuilt = Image(clean)
    declarations(stock, rebuilt)
    for stream in (b"#Strings", b"#US"):
        require(original.net.metadata.streams[stream].__data__ == clean.net.metadata.streams[stream].__data__,
                f"Different baseline string heap {stream}")
    count = 0
    for key, old in stock.methods.items():
        new = rebuilt.methods[key]
        require(bool(old.Rva) == bool(new.Rva), "Missing baseline IL")
        if not old.Rva:
            continue
        a, b = method_body(original, old), method_body(clean, new)
        name = stock.name(key)
        require(a.raw_bytes[a.header_size:] == b.raw_bytes[b.header_size:], f"Different baseline IL for {name}")
        left, right = stock.body(key), rebuilt.body(key)
        if name == "AmbientOcclusion.IsEnabledAndSupported":
            # The shipped false-return stub still declares one unused bool.
            # Roslyn emits a tiny header without it, renumbering later local tokens.
            require(left[:2] == (3, ("locals", (7, (2,)))) and right[:2] == (8, None)
                    and left[2] == [("ldc.i4.0", b""), ("ret", b"")] == right[2], "Unexpected AO stub")
        else:
            require(left == right, f"Changed baseline method metadata for {name}")
        count += 1
    return rebuilt, count


def candidate(clean, path):
    """Accept only the context assignment and six AA reads at the five known call sites."""
    port = Image(dnfile.dnPE(data=path.read_bytes()), policy=True)
    declarations(clean, port)
    require(port.new_fields == set.union(*FIELDS.values()), "Missing private policy state")
    require(port.additions.keys() == set.union(*HELPERS.values()), "Missing internal policy method")
    field, = [v for (table, _), v in clean.tokens.items() if table == 4 and v[2] == "antialiasingMode"]
    setter, = [k for k in clean.methods if clean.name(k) == "PostProcessRenderContext.set_antialiasing"]
    changed = {}
    for key in clean.methods:
        before, after = clean.body(key), port.body(key)
        if before == after:
            continue
        name = clean.name(key)
        require(name in CHANGES and before[:2] == after[:2] and before[3:] == after[3:],
                f"Unexpected post-processing change in {name}")
        instructions = list(before[2])
        read = "ldfld", field
        changed[name] = instructions.count(read)
        if name == "PostProcessLayer.SetupContext":
            i = instructions.index(read) - 2
            require(instructions[i:i+4] == [("ldarg.1", b""), ("ldarg.0", b""), read, ("callvirt", setter)],
                    "Unexpected context assignment")
            instructions[i:i+4] = [("ldarg.0", b""), ("ldarg.1", b""), ("call", port.additions["SetAntialiasing"])]
        else:
            invoke = "callvirt" if name.startswith(UTIL + ".") else "call"
            effective = invoke, port.additions["EffectiveAntialiasing"]
            instructions = [effective if op == read else op for op in instructions]
        require(instructions == after[2], f"Unexpected instructions in {name}")
    require(changed == CHANGES, "Incomplete AA selection changes")
    return dict(changed_methods=sorted(changed), field_reads=sum(changed.values()) - 1,
                types=len(clean.types), original_fields=len(clean.pe.net.mdtables.Field.rows),
                attributes=len(clean.pe.net.mdtables.CustomAttribute.rows), method_signatures=len(clean.api))



def targets(policy, path):
    """Compare the shared-output build to the separately verified AA implementation."""
    before = Image(dnfile.dnPE(data=policy.read_bytes()), policy=True)
    after = Image(dnfile.dnPE(data=path.read_bytes()), policy=True)
    declarations(before, after)
    require(before.new_fields == after.new_fields, "Unexpected shared-output fields")
    require(after.additions.keys() == before.additions.keys() | set.union(*TARGET_HELPERS.values()),
            "Unexpected shared-output helpers")
    for key in before.extra_rows:
        require(key in after.extra_rows and before.body(key) == after.body(key),
                f"Shared-output build changed {before.name(key)}")
    changed = {before.name(k): k for k in before.methods if before.body(k) != after.body(k)}
    require(changed.keys() == TARGET_METHODS, "Unexpected shared-output call sites")

    def calls(image, key):
        return [v for op, v in image.body(key)[2] if op in ("newobj", "call", "callvirt")]

    layer = changed["PostProcessLayer.Render"]
    old = calls(before, layer)
    start = next(i for i, method in enumerate(old) if method[2] == "ConfigureJitteredProjectionMatrix") + 1
    end = next(i for i in range(start, len(old)) if old[i][2] == "ReleaseTemporaryRT")
    require(calls(after, layer) == old[:start] + [after.additions["RenderTemporal"]] + old[end:],
            "Shared output changed the surrounding effect stack")
    solver = changed["TemporalAntialiasing.Render"]
    require(calls(after, solver) == [after.additions["RenderTargets"]], "Unexpected legacy solver entry")
    original = calls(before, solver)
    new = calls(after, after.additions["RenderTargets"])
    start = next(i for i, method in enumerate(original) if method[2] == "get_orthographic") + 1
    end = next(i for i in range(start, len(new)) if new[i][2] == "get_destination")
    require(new[:start] == original[:start] and new[end:] == original[start:] and
            [key[2] for key in new[start:end]] == [
                "get_HasValue", "get_material", "get_shader", "CanShareColor", "get_source", "op_Implicit",
                "BlitFullscreenTriangle", "get_HasValue", "get_Value", "get_sourceFormat", "GetScreenSpaceTemporaryRT"],
            "Shared output changed history setup, shader parameters or MRT fallback")
    return sorted(changed)


def upstream(path, clean):
    """The installed project differs from the registry package at only two sites."""
    stock = Image(dnfile.dnPE(data=path.read_bytes()))
    declarations(stock, clean)
    changed = {stock.name(k) for k in stock.methods if clean.body(k) != stock.body(k)}
    require(changed == {"AmbientOcclusion.IsEnabledAndSupported", "PostProcessLayer.InitLegacy"},
            "Unexpected modification to the upstream package")
