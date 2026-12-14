"""Reproduce the installed MonoScript records and switch platform-only declarations."""
import struct

from text.script_data import static_arrays, string, write_manifest


# Unity's generator records classes and structs, excluding enums. The platform
# guards in this package remove one source file and enable these three on Mac.
WINDOWS = "Plugins/XInput/XInputControllerWindows.cs"
MAC = {
    "Plugins/OSX/OSXGameController.cs": ("OSX.LowLevel|NimbusPlusHIDInputReport", "OSX|NimbusGamepadHid"),
    "Plugins/OSX/OSXSupport.cs": ("OSX|OSXSupport",),
    "Plugins/XInput/XboxGamepadMacOS.cs": (
        "XInput.LowLevel|XInputControllerOSXState", "XInput.LowLevel|XInputControllerWirelessOSXState",
        "XInput|XboxGamepadMacOS", "XInput|XboxOneGampadMacOSWireless",
    ),
}


def emit(pe, package, sources, output, *, mac):
    prefix = f"\\Library\\PackageCache\\{package}\\InputSystem\\"
    arrays = list(static_arrays(pe))
    files, = (data for data in arrays if prefix.encode() in data)
    types, = (data for data in arrays if b"UnityEngine.InputSystem|" in data)
    entries = {}
    i = j = 0
    while i < len(files):
        count, = struct.unpack_from(">I", files, i)
        path, i = string(files, i + 4)
        name = path.removeprefix(prefix).replace("\\", "/")
        if not path.startswith(prefix) or name not in sources or name in entries:
            raise ValueError(f"Unmatched Input System MonoScript source {path}")
        values = entries[name] = []
        for _ in range(count):
            flag = types[j]
            value, j = string(types, j + 1)
            if flag not in (0, 1) or "|" not in value:
                raise ValueError("Invalid Input System MonoScript type")
            values.append((flag, value))
    if i != len(files) or j != len(types):
        raise ValueError("Incomplete Input System MonoScript tables")
    if mac:
        del entries[WINDOWS]
        for name, declarations in MAC.items():
            if name in entries or name not in sources:
                raise ValueError(f"Unexpected platform source {name}")
            entries[name] = [(0, "UnityEngine.InputSystem." + t) for t in declarations]

    def word(number):
        return struct.pack(">I", number)

    def encode(value):
        data = value.encode()
        return word(len(data)) + data

    names = sorted(entries, key=str.lower)
    file_data = b"".join(word(len(entries[n])) + encode(prefix + n.replace("/", "\\")) for n in names)
    type_data = b"".join(bytes([flag]) + encode(t) for n in names for flag, t in entries[n])
    total = sum(map(len, entries.values()))
    write_manifest(output, file_data, type_data, len(entries), total)
    return {"files": len(entries), "types": total}
