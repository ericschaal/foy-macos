from hashlib import sha256
import json
from pathlib import Path
import tempfile
import unittest

from diagnostics import temporal_readback as fixture


class ReadbackTests(unittest.TestCase):
    def test_require_complete_ordered_results(self):
        rows = [f"{d} {f} 1 521 289 0 0" for d in (1, 0) for f in range(16)]
        report = fixture.summarize("\n".join(rows), False)
        self.assertEqual(report["perspective"]["matched_pixels"], 521 * 289 * 16)
        for bad in (rows[:-1], [rows[1], *rows[1:]], [*rows, rows[0]]):
            with self.assertRaises(ValueError):
                fixture.summarize("\n".join(bad), False)

    def test_compare_within_pairs_and_skip_readbacks(self):
        rows = [f"{d} {f} {1 if f < 4 else 8} 3456 1928 1.25 {0 if f < 4 else 1}"
                for d in (0, 1) for f in range(44)]
        output = "\n".join(rows)
        report = fixture.summarize(output, True)["orthographic"]
        self.assertEqual((report["pairs"], report["faster_pairs"], report["saved_ms"]), (40, 40, .25))
        with self.assertRaises(ValueError):
            fixture.summarize(output.replace("1.25", "nan"), True)

    def test_select_by_layout_and_reject_stale_msl(self):
        with tempfile.TemporaryDirectory() as folder:
            cache = Path(folder)
            (cache / "msl").mkdir()

            def pack(code):
                key = sha256(code).hexdigest()
                (cache / "msl" / (key + ".metal")).write_bytes(code)
                return key

            vertex = pack(b"float4 cb0_data[27];")
            fragments = [pack(b"float4 cb0_data[33]; [[ buffer(" + b"[[ texture(" * n +
                              b"[[ sampler (" * (n - 1)) for n in (4, 3)]
            jobs = [["unrelated", vertex, frag, [["float3", 0]], [["float4", i] for i in range(count)], False]
                    for count in (1, 2) for frag in fragments]
            request = cache / "link-requests.json"
            request.write_text(json.dumps(jobs))
            vs, fs, other = fixture.shaders(cache)
            self.assertEqual([p.stem for p in (vs, fs, other)], [vertex, *fragments])
            request.write_text(json.dumps(jobs[:-1]))
            with self.assertRaises(ValueError):
                fixture.shaders(cache)
            request.write_text(json.dumps(jobs))
            fs.write_bytes(b"stale")
            with self.assertRaises(ValueError):
                fixture.shaders(cache)


if __name__ == "__main__":
    unittest.main()
