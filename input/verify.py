"""Verify the platform transition and the two layout names without loading a player."""
import json

import dnfile

from input.script_data import MAC
from text.verify import Metadata, assembly, type_references

NAMESPACE = "UnityEngine.InputSystem"
REGISTER = NAMESPACE + ".XInput.XInputSupport.Initialize"
LAYOUTS = ("XboxGamepadMacOS::XInputControllerWindows", "XboxOneGampadMacOSWireless::XInputControllerWindows")


class Code(Metadata):
    def token(self, value):
        # New layout names move later strings in the #US heap.
        if value.table == 0x70:
            return "string", self.pe.net.user_strings.get(value.rid).value
        return super().token(value)


def registration_changes(stock, port):
    """Only allow RegisterLayout's two name arguments to change from null to a string."""
    for label, value in stock.data.items():
        if label != "user strings" and port.data[label] != value:
            raise ValueError(f"Mac Input System metadata changed in {label}")
    if stock.api != port.api or type_references(stock.pe) != type_references(port.pe):
        raise ValueError("Mac Input System declarations changed")
    changes = []
    for key in stock.methods:
        before, after = stock.body(key), port.body(key)
        if before == after:
            continue
        if (stock.name(key) != REGISTER or not before or not after or before[:2] != after[:2]
                or before[3:] != after[3:]):
            raise ValueError(f"Unexpected Input System change in {stock.name(key)}")
        changes.extend((a, b) for a, b in zip(before[2], after[2], strict=True) if a != b)
    if changes != [((b"\x14", b""), (b"\x72", ("string", name))) for name in LAYOUTS]:
        raise ValueError("Expected exactly two Mac Xbox layout name arguments")


def public_types(pe):
    return {(str(t.TypeNamespace), str(t.TypeName)) for t in pe.net.mdtables.TypeDef if t.Flags.tdPublic}


def player_references(managed, available):
    """Resolve top-level Input System type references in the supplied managed assemblies."""
    users = count = 0
    for path in managed.glob("*.dll"):
        if path.name == "Unity.InputSystem.dll":
            continue
        data = path.read_bytes()
        if b"Unity.InputSystem\0" not in data:
            continue
        pe = dnfile.dnPE(data=data, clr_lazy_load=True)
        references = {
            (str(ref.TypeNamespace), str(ref.TypeName))
            for ref in pe.net.mdtables.TypeRef
            if ref.ResolutionScope.table.name == "AssemblyRef"
            and str(ref.ResolutionScope.row.Name) == "Unity.InputSystem"
        }
        if references - available:
            raise ValueError(f"Unresolved Input System type in {path.name}")
        users += bool(references)
        count += len(references)
    if not users:
        raise ValueError("No assemblies referencing the Input System")
    return {"assemblies": users, "type_references": count}


def candidate(original, clean, output, managed):
    stock = Code(dnfile.dnPE(data=clean.read_bytes()))
    port = Code(dnfile.dnPE(data=output.read_bytes()))
    registration_changes(stock, port)
    tables = original.net.mdtables
    if (port.data["assembly"] != [assembly(t) for t in tables.Assembly]
            or port.data["dependencies"] != [assembly(t) for t in tables.AssemblyRef]):
        raise ValueError("Input System assembly or dependency identity changed")
    before, after = public_types(original), public_types(port.pe)
    if before - after != {(NAMESPACE + ".XInput", "XInputControllerWindows")}:
        raise ValueError("Unexpected missing Input System public types")
    types = {(str(t.TypeNamespace), str(t.TypeName)) for t in port.pe.net.mdtables.TypeDef}
    for declarations in MAC.values():
        for item in declarations:
            namespace, name = item.split("|")
            if (NAMESPACE + "." + namespace, name) not in types:
                raise ValueError(f"Missing Mac script type {name}")
    startup = json.loads((managed.parent / "RuntimeInitializeOnLoads.json").read_bytes())["root"]
    hooks = {(h["nameSpace"], h["className"], h["methodName"], h["loadTypes"])
             for h in startup if h["assemblyName"] == "Unity.InputSystem"}
    methods = {port.name(key) for key in port.methods}
    if (hooks != {(NAMESPACE, "InputSystem", "RunInitializeInPlayer", 4),
                  (NAMESPACE, "InputSystem", "RunInitialUpdate", 1)}
            or any(f"{ns}.{cls}.{method}" not in methods for ns, cls, method, _ in hooks)):
        raise ValueError("Input System startup registration mismatch")
    return {"consumers": player_references(managed, types), "startup_hooks": len(hooks),
            "changed_methods": [REGISTER], "mac_declarations": len(port.api), "layout_names": list(LAYOUTS)}
