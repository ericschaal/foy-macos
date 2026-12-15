"""Small native compiler and linker regressions. Requires Metal, no local game."""
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import tempfile
import unittest


HERE = Path(__file__).resolve().parent
HEADER = "#include <metal_stdlib>\nusing namespace metal;\n"
VERTEX = HEADER + "vertex float4 xlatMtlMain() { return float4(0, 0, 0, 1); }"
FRAGMENT = HEADER + "fragment float4 xlatMtlMain() { return float4(1); }"


class NativeToolsTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temp = tempfile.TemporaryDirectory(prefix="Metal tests ")
        cls.addClassCleanup(temp.cleanup)
        cls.root = Path(temp.name).resolve()
        for tool in ("check", "links"):
            subprocess.run(["xcrun", "--sdk", "macosx", "clang", "-target", "arm64-apple-macos11.0",
                            "-fobjc-arc", "-Wall", "-Wextra", "-Werror", "-framework", "Foundation",
                            "-framework", "Metal", HERE / f"{tool}.m", "-o", cls.root / tool], check=True)

    def setUp(self):
        temp = tempfile.TemporaryDirectory(dir=self.root)
        self.addCleanup(temp.cleanup)
        self.work = Path(temp.name)
        self.msl = self.work / "msl"
        self.msl.mkdir()
        self.vs, self.fs = self.add(VERTEX), self.add(FRAGMENT)
        self.job = ["Test", self.vs, self.fs, [], [["float4", 0]], False]

    def add(self, source):
        data = source.encode()
        key = sha256(data).hexdigest()
        (self.msl / f"{key}.metal").write_bytes(data)
        return key

    def execute(self, tool, payload, expected=0):
        cwd, name = (self.work, "link-requests.json") if tool == "links" else (self.msl, "sources.json")
        data = json.dumps(payload).encode()
        (cwd / name).write_bytes(data)
        run = subprocess.run([self.root / tool], cwd=cwd, capture_output=True, timeout=60, text=True)
        self.assertEqual(run.returncode, expected, run.stderr)
        rows = [json.loads(line) for line in run.stdout.splitlines()]
        if tool == "links" and expected != 2:
            self.assertEqual(sorted(row["job"] for row in rows), list(range(len(payload))))
            self.assertTrue(all(row["requests_sha256"] == sha256(data).hexdigest() for row in rows))
        return rows

    def test_check_and_link_each_format_even_when_stages_repeat(self):
        rows = self.execute("check", {self.vs: "vertex", self.fs: "fragment"})
        self.assertEqual({row["sha256"]: row["error"] for row in rows}, {self.vs: "", self.fs: ""})
        jobs = [self.job[:4] + [[[fmt, 0]], False] for fmt in ("float4", "rgb11", "rgba8", "bgra8")]
        self.assertTrue(all(r["error"] == "" for r in self.execute("links", jobs * 4)))

    def test_reject_modified_stage_before_compiling_or_linking(self):
        (self.msl / f"{self.fs}.metal").write_text(FRAGMENT + "\n")
        for tool, manifest in (("links", [self.job]), ("check", {self.fs: "fragment"})):
            row, = self.execute(tool, manifest, 1)
            self.assertEqual(row["error"], "Source digest mismatch")

    def test_reject_wrong_stage_on_reuse(self):
        bad = [*self.job[:2], self.vs, *self.job[3:]]
        rows = sorted(self.execute("links", [self.job] * 8 + [bad], 1), key=lambda r: r["job"])
        self.assertTrue(all(not row["error"] for row in rows[:-1]))
        self.assertIn("shader stage", rows[-1]["error"])
        row, = self.execute("check", {self.fs: "unexpected"}, 1)
        self.assertEqual(row["error"], "Unknown shader stage")

    def test_reject_invalid_slots_before_accessing_metal(self):
        for index, slots in ((3, [["float2", 31]]), (4, [["float4", 8]]), (3, [["float2", -1]]),
                             (4, [["float4", True]]), (3, [["float", 0]] * 2), (4, [[]])):
            job = self.job.copy()
            job[index] = slots
            with self.subTest(index=index, slots=slots):
                self.assertEqual(self.execute("links", [job], 2), [])


if __name__ == "__main__":
    unittest.main()
