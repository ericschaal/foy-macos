"""Translate synthetic SM4 color outputs with the project HLSLcc binary."""
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'vendor/metalport/tools'))
from dxbc_rdef import add_rdef

H2M = Path(os.environ.get('H2M', ROOT / '.build/graphics/bin/h2m'))


def pixel_shader(*masks, split_rgba=False):
    """Emit one SV_Target per signature mask, with immediate values in each lane."""
    signatures = bytearray(struct.pack('<2I', len(masks), 8))
    declarations, writes = [], []
    name = 8 + len(masks) * 24
    for slot, mask in enumerate(masks):
        signatures += struct.pack('<5I2B2x', name, slot, 0, 3, slot, mask, 15 ^ mask)
        output = 0x00102002 | mask << 4
        declarations.extend((0x03000065, output, slot))  # dcl_output
        for write in (7, 8) if mask == 15 and split_rgba else (mask,):
            # mov oN.mask, l(1, 2, 3, 0.5)
            writes.extend((0x08000036, 0x00102002 | write << 4, slot, 0x4002,
                           0x3f800000, 0x40000000, 0x40400000, 0x3f000000))
    signatures += b'SV_Target\0\0\0'
    instructions = declarations + writes + [0x0100003e]  # ret
    code = struct.pack(f'<{len(instructions) + 2}I', 0x40, len(instructions) + 2, *instructions)
    osgn = b'OSGN' + struct.pack('<I', len(signatures)) + signatures
    shdr = b'SHDR' + struct.pack('<I', len(code)) + code
    header = struct.pack('<5I', 1, 40 + len(osgn) + len(shdr), 2, 40, 40 + len(osgn))
    return add_rdef(b'DXBC' + bytes(16) + header + osgn + shdr)


@unittest.skipUnless(H2M.is_file() or 'H2M' in os.environ, 'Build h2m or set H2M to the translator')
class MetalColorTests(unittest.TestCase):
    def translate(self, *masks, **options):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'colors.dxbc'
            path.write_bytes(pixel_shader(*masks, **options))
            result = subprocess.run([H2M, path, '0x1020081'], capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout

    def test_rgb_writes_only_xyz_and_gets_opaque_alpha_at_entry(self):
        source = self.translate(7)
        self.assertIn('float4 SV_Target0 [[ color(xlt_remap_o[0]) ]]', source)
        alpha = 'output.SV_Target0.w = 1;'
        rgb = 'output.SV_Target0.xyz = float3(1.0, 2.0, 3.0);'
        self.assertEqual(source.count(alpha), 1)
        self.assertIn(rgb, source)
        self.assertLess(source.index(alpha), source.index(rgb))

    def test_only_rgb_targets_are_widened_in_mixed_outputs(self):
        source = self.translate(15, 7, 3, 1)
        for slot, kind in enumerate(('float4', 'float4', 'float2', 'float')):
            self.assertIn(f'{kind} SV_Target{slot} [[ color(xlt_remap_o[{slot}]) ]]', source)
        self.assertIn('output.SV_Target0 = float4(1.0, 2.0, 3.0, 0.5);', source)
        self.assertIn('output.SV_Target1.w = 1;', source)
        self.assertEqual(source.count('.w = 1;'), 1)

    def test_split_rgba_writes_keep_explicit_alpha(self):
        source = self.translate(15, split_rgba=True)
        self.assertIn('output.SV_Target0.xyz = float3(1.0, 2.0, 3.0);', source)
        self.assertIn('output.SV_Target0.w = float(0.5);', source)
        self.assertEqual(source.count('output.SV_Target0.w ='), 1)


if __name__ == '__main__':
    unittest.main()
