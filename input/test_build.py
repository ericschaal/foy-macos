"""Offline checks for the local Input System build and synthetic controls."""
import json
from pathlib import Path
import shutil
import tempfile
import unittest

import dnfile

from input import build, verify
from text.verify import method_body


def instructions(pe, owner, name):
    cls, = (t for t in pe.net.mdtables.TypeDef if str(t.TypeName) == owner)
    return [op for m in cls.MethodList if str(m.row.Name) == name
            for op in method_body(pe, m.row).instructions]


def literals(pe, owner, name):
    for op in instructions(pe, owner, name):
        if op.opcode.name == "ldstr":
            yield pe.net.user_strings.get(op.operand.rid).value
        elif op.opcode.name.startswith("ldc.i4"):
            yield op.opcode.name, op.operand


class InputBuildTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.output = build.verify_stage()
        cls.report = json.loads((build.BUILD / "verification.json").read_bytes())
        cls.original = dnfile.dnPE(data=(build.MANAGED / build.DLL).read_bytes())
        cls.mac = dnfile.dnPE(data=cls.output.read_bytes())

    def test_artifacts_match_report(self):
        self.assertEqual(build.runtime.digest(build.BUILD / build.ARCHIVE), build.ARCHIVE_SHA)
        self.assertEqual(self.report["scripts"], {"windows": {"files": 236, "types": 471},
                                                  "mac": {"files": 238, "types": 476}})
        self.assertEqual(self.report["exact_baseline_bodies"], 5589)
        self.assertEqual(self.report["path_cases"], 100)

    def test_dll_tampering_rejected_even_with_rewritten_hash(self):
        with tempfile.TemporaryDirectory(dir=build.BUILD) as temp:
            work = Path(temp)
            shutil.copyfile(build.BUILD / "LICENSE.md", work / "LICENSE.md")
            dll = work / build.DLL
            shutil.copyfile(build.MANAGED / build.DLL, dll)
            report = dict(self.report, sha256=build.runtime.digest(dll))
            (work / "verification.json").write_text(json.dumps(report))
            with self.assertRaises(ValueError):
                build.verify_stage(work)

    def test_consumers_use_available_types(self):
        types = {(str(t.TypeNamespace), str(t.TypeName)) for t in self.mac.net.mdtables.TypeDef}
        self.assertNotIn((verify.NAMESPACE + ".XInput", "XInputControllerWindows"), types)
        self.assertEqual(verify.player_references(build.MANAGED, types), self.report["consumers"])
        types.remove((verify.NAMESPACE, "Gamepad"))
        with self.assertRaises(ValueError):
            verify.player_references(build.MANAGED, types)

    def test_ps4_ps5_registration_constants_preserved(self):
        before = list(literals(self.original, "DualShockSupport", "Initialize"))
        self.assertEqual(before, list(literals(self.mac, "DualShockSupport", "Initialize")))
        for name in ("DualShock4GamepadHID", "DualSenseGamepadHID"):
            self.assertIn((verify.NAMESPACE + ".DualShock", name), verify.public_types(self.mac))

    def test_xbox_hid_registration_is_narrow(self):
        values = [x for x in literals(self.mac, "XInputSupport", "Initialize") if isinstance(x, str)]
        wired, wireless = verify.LAYOUTS
        self.assertEqual(values, [wired, "HID", "Xbox.*Wired Controller",
                                  wireless, "HID", "Xbox.*Wireless Controller"])

    def test_namespace_stripping_in_unity_builder(self):
        body = instructions(self.mac, "InputDeviceBuilder", "InstantiateLayout")
        colon, = (i for i, op in enumerate(body) if op.opcode.name == "ldc.i4.s" and op.operand == ord(":"))
        calls = [self.mac.net.mdtables.MemberRef[op.operand.rid - 1]
                 for op in body[colon:] if op.opcode.name == "callvirt" and op.operand.table == 10]
        self.assertEqual([str(call.Name) for call in calls[:3]], ["LastIndexOf", "ToString", "Substring"])


if __name__ == "__main__":
    unittest.main()
