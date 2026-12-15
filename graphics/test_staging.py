"""Integration checks against the local game and its staged shader files."""
import json
import math
import re
import unittest
from collections import Counter
from copy import deepcopy
from hashlib import sha256
from pathlib import Path
import tempfile
from unittest.mock import patch

from translate import BUILD, DATA
import UnityPy
import bindings
import capabilities
import compute_support
import inject
import links
import metalsub
import point_storage
import stage
import targets
from compute_shader.rdef import params_from_common, merge
from compute_shader.unityblob import parse_params, parse_program
from dxbc_rdef import sampler_name


def objects(root, path):
    return UnityPy.load(str(root / path)).file.objects


def programs(tree, platform):
    return inject.read_subs(tree, tree["platforms"].index(platform), bytes(tree["compressedBlob"]))[0]


class LinkPlanTests(unittest.TestCase):
    def test_program_reuse_preserves_names_and_checks_content_and_stage(self):
        with tempfile.TemporaryDirectory() as work, patch.object(stage, "MSL", Path(work)):
            programs = stage.ProgramInventory()
            payload = b"packed source"
            entry = b"v0123456789"
            digest = programs.register(payload, "vertex", entry=entry, shader="A")
            path = Path(work) / (digest + ".metal")
            for name in ("A", "B"):
                self.assertEqual(programs.register(payload, "vertex", entry=entry, shader=name), digest)
            self.assertEqual(programs.symbols, {entry.decode(): dict(sha256=digest, shaders=["A", "B"])})
            with self.assertRaisesRegex(RuntimeError, "Conflicting stage"):
                programs.register(payload, "compute")
            with self.assertRaisesRegex(ValueError, "collision"):
                programs.register(b"different", "vertex", entry=entry, shader="B")
            with patch.object(stage, "atomic_write") as write:
                stage.ProgramInventory().register(payload, "vertex", entry=entry, shader="A")
                write.assert_not_called()
            path.write_bytes(b"X" * len(payload))
            stage.ProgramInventory().register(payload, "vertex", entry=entry, shader="A")
            self.assertEqual(path.read_bytes(), payload)

    def test_share_parsing_but_link_every_pair_and_recheck_the_next_batch(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            (root / "msl").mkdir()

            def source(code):
                digest = sha256(code).hexdigest()
                (root / "msl" / (digest + ".metal")).write_bytes(code)
                return digest

            vertex = source(b"float3 pos [[ attribute(0) ]];")
            pixel = source(b"float4 c [[ color(xlt_remap_o[0]) ]];")
            other = source(b"float2 uv [[ color(xlt_remap_o[0]) ]];")
            pairs = {"A": {(vertex, pixel): False, (vertex, other): False},
                     "B": {(vertex, other): True}}
            inventory = (pairs, {pixel: {0}}, set())
            with patch.object(links, "BUILD", root), patch.object(links, "inventory", return_value=inventory), \
                    patch.object(links, "slots", wraps=links.slots) as parse:
                jobs = list(links.requests(True))
                self.assertEqual(parse.call_count, 3)
                self.assertEqual([job[4][0][0] for job in jobs], [
                    "float4", "rgb11", "rgba8", "bgra8", "float2", "float2"])
                self.assertEqual([job[5] for job in jobs], [False] * 5 + [True])
                self.assertTrue(all(job[3] == [["float3", 0]] for job in jobs))
                (root / "msl" / (vertex + ".metal")).write_bytes(b"changed")
                with self.assertRaisesRegex(ValueError, "Stale MSL"):
                    list(links.requests(True))


class StagingTest(unittest.TestCase):
    def test_shared_targets_require_all_packed_variants(self):
        marked = 0
        for path, meta in json.loads((BUILD / "staging.json").read_text()).items():
            count = 0
            for obj in objects(BUILD / "staged", path).values():
                if obj.type.name != "Shader":
                    continue
                tree = obj.read_typetree()
                self.assertEqual(targets.marked(tree), targets.eligible(tree))
                if not targets.marked(tree):
                    continue
                count += 1
                with self.assertRaises(ValueError):
                    targets.annotate(tree, Counter())
                duplicate = deepcopy(tree)
                duplicate["m_ParsedForm"]["m_SubShaders"][0]["m_Tags"]["tags"].append(
                    (targets.TAG.lower(), targets.VALUE))
                with self.assertRaises(ValueError):
                    targets.marked(duplicate)
                packed = programs(tree, 14)
                passes = tree["m_ParsedForm"]["m_SubShaders"][0]["m_Passes"]
                for p in passes:
                    for group in p["progFragment"]["m_PlayerSubPrograms"]:
                        for item in group:
                            if item["m_GpuProgramType"] != 24:
                                continue
                            index = item["m_BlobIndex"]
                            different = packed.copy()
                            different[index] = packed[index].replace(b"SV_Target1 = ", b"SV_Target1 =-")
                            self.assertFalse(targets.eligible(tree, different))
                for key, value in (("zWrite", 1), ("zTest", 4), ("alphaToMask", 1)):
                    state = deepcopy(tree)
                    state["m_ParsedForm"]["m_SubShaders"][0]["m_Passes"][-1]["m_State"][key]["val"] = value
                    self.assertFalse(targets.eligible(state, packed))
                for key in ("rtBlend0", "rtBlend1"):
                    state = deepcopy(tree)
                    blend = state["m_ParsedForm"]["m_SubShaders"][0]["m_Passes"][0]["m_State"][key]
                    blend["colMask"]["val"] = 7
                    self.assertFalse(targets.eligible(state, packed))
                tree["m_ParsedForm"]["m_FallbackName"] = "untested"
                self.assertFalse(targets.eligible(tree, packed))
            self.assertEqual(count, meta["stats"].get("identical_color_shaders", 0))
            marked += count
        self.assertGreater(marked, 0)

    def test_only_straight_line_duplicate_stores(self):
        prefix = targets.OUTPUT + b"\nfragment Mtl_FragmentOut xlatMtlMain()\n{\n"
        prefix += b"    Mtl_FragmentOut output;\n    float4 u_xlat23;\n"
        tail = (b"    output.SV_Target0 = u_xlat23;\n    output.SV_Target1 = u_xlat23;\n"
                b"    return output;\n}\n")
        self.assertFalse(targets.duplicate_colors(prefix + tail))
        prefix += b"    u_xlat23 = float4(1);\n"
        self.assertTrue(targets.duplicate_colors(prefix + tail))
        for directive in (b"#define u_xlat23 f()", b"#define SV_Target1 SV_Target0", b"/* hidden */"):
            self.assertFalse(targets.duplicate_colors(directive + b"\n" + prefix + tail))
        for extra in (b"discard_fragment();", b"return output;", b"if (ok)", b"output.SV_Target0 = value;",
                      b"// comment", b"if (ok) { }", b"device float* p;", b"#if DEBUG"):
            self.assertFalse(targets.duplicate_colors(prefix + extra + b"\n" + tail))
        for old, new in ((b"float4", b"half4"), (b"[1]", b"[0]"), (b"Target1 =", b"Target1.x ="),
                         (b"Target1 = u_xlat23", b"Target1 = u_xlat22"), (b"return", b"u_xlat23++; return")):
            self.assertFalse(targets.duplicate_colors((prefix + tail).replace(old, new)))

    def test_graphics_symbols_resolve_to_the_complete_source_set(self):
        root = BUILD / "msl"
        manifest = json.loads((root / "sources.json").read_text())
        symbols = json.loads((BUILD / "symbols.json").read_text())
        graphics = {key for key, stage in manifest.items() if stage in ("vertex", "fragment")}
        self.assertEqual(len(symbols), len(graphics))
        self.assertEqual({row["sha256"] for row in symbols.values()}, graphics)
        for symbol, row in symbols.items():
            digest = row["sha256"]
            payload = (root / (digest + ".metal")).read_bytes()
            self.assertTrue(row["shaders"])
            self.assertEqual(symbol.encode(), metalsub.entry_name(payload, manifest[digest] == "vertex"))
            self.assertRegex(symbol, r"^[vf][0-9a-f]{10}$")

    def test_apple7_slots(self):
        # Apple's Metal Feature Set Tables, Apple7 function argument limits.
        limits = {b"buffer": 31, b"attribute": 31, b"texture": 128, b"sampler": 16}
        slot = re.compile(rb"\[\[\s*(buffer|attribute|texture|sampler)\s*\(\s*(\d+)")
        root = BUILD / "msl"
        high = {}
        for digest in json.loads((root / "sources.json").read_text()):
            for kind, index in slot.findall((root / (digest + ".metal")).read_bytes()):
                high[kind] = max(high.get(kind, 0), int(index) + 1)
                self.assertLess(int(index), limits[kind], f"{digest} exceeds Apple7 {kind!r} limit")
        self.assertEqual(high.keys(), limits.keys())

    def test_shader_platforms(self):
        manifest = json.loads((BUILD / "staging.json").read_text())
        stripped = set()
        for path in manifest:
            for pid, obj in objects(BUILD / "staged", path).items():
                if obj.type.name == "ComputeShader":
                    with self.subTest(path=path, pid=pid):
                        tree = obj.read_typetree()
                        for *_, kernel in compute_support.descriptors(tree, compute_support.C.METAL_RENDERER):
                            self.assertLessEqual(math.prod(kernel["threadGroupSize"]), 1024)
                            for binding in kernel["outBuffers"]:
                                counter = binding["bindPoint"] >> 16
                                if counter:
                                    name = re.escape(binding["name"])
                                    self.assertRegex(bytes(kernel["code"])[20:].decode(),
                                                     rf"\b{name}_counter\s*\[\[\s*buffer\({counter - 1}\)")
                if obj.type.name != "Shader":
                    continue
                with self.subTest(path=path, pid=pid):
                    tree = obj.read_typetree()
                    self.assertEqual(tree["platforms"], [4, 14])
                    self.assertTrue(all(len(tree[field]) == 2 for field in
                                        ("stageCounts", "offsets", "compressedLengths", "decompressedLengths")))
                    if tree["stageCounts"][1] == 1:
                        stripped.add((path, pid))
                        self.assertEqual(programs(tree, 4), [])
                        self.assertEqual(programs(tree, 14), [])
                        old = objects(DATA, path)[pid].read_typetree()
                        self.assertEqual(tree["m_ParsedForm"], old["m_ParsedForm"])
        self.assertEqual(len(stripped), 3)

    def test_geometry_alternatives(self):
        found = 0
        for path, rows in json.loads((BUILD / "index.json").read_text()).items():
            for record in rows:
                if not record.get("alternatives"):
                    continue
                pid = record["path_id"]
                original = objects(DATA, path)[pid].read_typetree()
                converted = objects(BUILD / "staged", path)[pid].read_typetree()
                selected = capabilities.select(converted)
                self.assertEqual(record["alternatives"], selected.alternatives)
                original_programs = programs(original, 4)
                self.assertEqual(programs(converted, 4)[:len(original_programs)], original_programs)
                metal = programs(converted, 14)
                for alternative in selected.alternatives:
                    si, pi = alternative["geometry"]
                    self.assertEqual(converted["m_ParsedForm"]["m_SubShaders"][si]["m_Passes"][pi],
                                     original["m_ParsedForm"]["m_SubShaders"][si]["m_Passes"][pi])
                    found += 1
                for render_pass, stage in bindings.pass_stages(converted):
                    for src, _, dst, _ in bindings.pairs(render_pass, stage, selected.omit):
                        code = metal[dst["m_BlobIndex"]]
                        if src["m_BlobIndex"] in selected.layer_programs:
                            self.assertIn(b"render_target_array_index", code)
                        self.assertNotIn(b"DXBC", code)
        self.assertGreater(found, 0)

    def test_rgb_camera_targets(self):
        found = 0
        for path in json.loads((BUILD / "staging.json").read_text()):
            for obj in objects(BUILD / "staged", path).values():
                if obj.type.name != "Shader":
                    continue
                tree = obj.read_typetree()
                old, new = programs(tree, 4), programs(tree, 14)
                selected = capabilities.select(tree, old)
                for render_pass, stage in bindings.pass_stages(tree):
                    if stage is not render_pass["progFragment"]:
                        continue
                    for src, _, dst, _ in bindings.pairs(render_pass, stage, selected.omit):
                        for target in capabilities.rgb_targets(old[src["m_BlobIndex"]]):
                            code = new[dst["m_BlobIndex"]]
                            self.assertIn(f"float4 SV_Target{target} [[ color(".encode(), code)
                            self.assertIn(f"output.SV_Target{target}.w = 1;".encode(), code)
                            found += 1
        self.assertGreater(found, 0)

    def test_vertex_point_sizes_and_unity_flags(self):
        defaults = 0
        for path in json.loads((BUILD / "staging.json").read_text()):
            for obj in objects(BUILD / "staged", path).values():
                if obj.type.name != "Shader":
                    continue
                tree = obj.read_typetree()
                old, new = programs(tree, 4), programs(tree, 14)
                selected = capabilities.select(tree, old)
                for render_pass, stage in bindings.pass_stages(tree):
                    if stage is not render_pass["progVertex"]:
                        continue
                    for src, _, dst, _ in bindings.pairs(render_pass, stage, selected.omit):
                        original = old[src["m_BlobIndex"]]
                        outputs = capabilities.signature(original, b"OSGN")
                        explicit = any(field[:3] == (b"PSIZE", 0, 0) for field in outputs)
                        implicit = (len(outputs) == 1 and next(iter(outputs))[2] == 1
                                    and not capabilities.signature(original, b"ISGN"))
                        code = parse_program(new[dst["m_BlobIndex"]])["code"]
                        self.assertEqual(links.writes_point_size(code), explicit or implicit)
                        self.assertEqual(code.count(b"[[ point_size ]]"), int(explicit or implicit))
                        if implicit:
                            self.assertIn(b"output.mtl_PointSize = 1.0;", code)
                            defaults += 1
        self.assertGreater(defaults, 0)

    def test_inline_samplers_are_compiled_and_dynamic_slots_follow_reflection(self):
        found = Counter()
        for path, meta in json.loads((BUILD / "staging.json").read_text()).items():
            assets = objects(BUILD / "staged", path)
            for pid in meta["modified"]:
                obj = assets[int(pid)]
                if obj.type.name != "Shader":
                    continue
                tree = obj.read_typetree()
                old, new = programs(tree, 4), programs(tree, 14)
                selected = capabilities.select(tree, old)
                for render_pass, stage in bindings.pass_stages(tree):
                    names = {i: n for n, i in render_pass["m_NameIndices"]}
                    common = params_from_common(stage["m_CommonParameters"], names)
                    for _, a, dst, b in bindings.pairs(render_pass, stage, selected.omit):
                        before = merge(common, parse_params(old[a]))["bindings"]
                        after = merge(common, parse_params(new[b]))["bindings"]
                        self.assertFalse(any(t["kind"] == 4 for t in after))
                        inline = [(t["index"], t["extra"]) for t in before if t["kind"] == 4]
                        if not inline:
                            continue
                        code = parse_program(new[dst["m_BlobIndex"]])["code"]
                        slots = {int(reg): int(slot) for kind, reg, _, slot in inject.METAL_SLOT.findall(code)
                                 if kind == b"sampler_s"}
                        for reg, state in inline:
                            name = sampler_name(reg, state)
                            self.assertEqual(code.count(f"constexpr sampler {name}(".encode()), 1)
                            self.assertNotIn(reg, slots)
                            found[state] += 1
                        active = {t["name"]: t["extra"] for t in after if t["kind"] == 0}
                        for t in before:
                            if t["kind"] == 0:
                                self.assertEqual(active[t["name"]], slots.get(t["extra"], t["extra"]))
        self.assertTrue(found)

    def test_named_constants(self):
        moved = Counter()
        transfers = 0
        for path in json.loads((BUILD / "staging.json").read_text()):
            for obj in objects(BUILD / "staged", path).values():
                if obj.type.name != "Shader":
                    continue
                tree = obj.read_typetree()
                old, new = programs(tree, 4), programs(tree, 14)
                selected = capabilities.select(tree, old)
                for render_pass, stage in bindings.pass_stages(tree):
                    names = {i: n for n, i in render_pass["m_NameIndices"]}
                    common = params_from_common(stage["m_CommonParameters"], names)
                    vertices = render_pass["progVertex"]
                    producers = {i: (src, a, dst) for i, (src, a, dst, _) in
                                 enumerate(bindings.pairs(render_pass, vertices, selected.omit))
                                 if stage is render_pass["progFragment"]
                                 and point_storage.has_vertex_storage(old[src["m_BlobIndex"]])}
                    for i, (src, a, dst, b) in enumerate(bindings.pairs(render_pass, stage, selected.omit)):
                        before = merge(common, parse_params(old[a]))
                        after = merge(common, parse_params(new[b]))
                        if i in producers:
                            # The Metal fragment now consumes the original vertex
                            # constants. Check both the transfer and its ordering.
                            old_vertex, param, new_vertex = producers[i]
                            self.assertEqual(before["bindings"], [])
                            self.assertEqual(old_vertex["m_KeywordIndices"], src["m_KeywordIndices"])
                            vert = parse_program(new[new_vertex["m_BlobIndex"]])["code"]
                            frag = parse_program(new[dst["m_BlobIndex"]])["code"]
                            self.assertNotIn(b"device ", vert)
                            self.assertIn(b"device ", frag)
                            self.assertTrue(links.writes_point_size(vert))
                            before = merge(params_from_common(vertices["m_CommonParameters"], names),
                                           parse_params(old[param]))
                            self.assertEqual(before["bindings"], after["bindings"])
                            transfers += 1
                        for orig, group in zip(before["groups"], after["groups"], strict=True):
                            name = group["name"]
                            if name.startswith("Unity"):
                                self.assertEqual(orig, group)
                            if orig == group:
                                continue
                            code = parse_program(new[dst["m_BlobIndex"]])["code"]
                            for p, q in zip(orig["params"], group["params"], strict=True):
                                if p == q:
                                    continue
                                self.assertEqual(dict(p, index=q["index"]), q)
                                self.assertEqual(q["index"] % 16, 0)
                                self.assertLess(q["index"], group["size"])
                                slot, = (r["index"] for r in before["bindings"]
                                         if r["kind"] == 1 and r["name"] == name)
                                read = f"cb{slot}.cb{slot}_data[{q['index'] // 16}].x".encode()
                                self.assertIn(read, code)
                                moved["global" if name == "$Globals" else "named"] += 1
        self.assertEqual(moved, {"global": 1621, "named": 40})
        self.assertGreater(transfers, 0)


if __name__ == "__main__":
    unittest.main()
