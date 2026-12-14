"""Integration tests for the island cloth asset on the user's local build."""
from hashlib import sha256
import tempfile
import unittest
from pathlib import Path

from compatibility import cloth
from runtime import ROOT


class ClothMesh(unittest.TestCase):
    def test_only_sail_storage_changes(self):
        overlay = ROOT / ".build/graphics/overlay" / cloth.FILE
        data = ROOT / "game/Survival Fountain of Youth_Data"
        stream = data / (cloth.FILE + ".resS")
        with tempfile.TemporaryDirectory(dir=ROOT / ".build") as directory:
            output = Path(directory) / cloth.FILE
            cloth.convert(overlay, stream, output)
            before, original = cloth.read_mesh(overlay)
            after, updated = cloth.read_mesh(output)
            x, y = original.read_typetree(), updated.read_typetree()
            self.assertTrue(y["m_IsReadable"])
            self.assertEqual(y["m_StreamData"], dict(offset=0, size=0, path=""))
            self.assertEqual(sha256(bytes(y["m_VertexData"]["m_DataSize"])).hexdigest(), cloth.VERTICES)
            for name in ("m_IsReadable", "m_StreamData"):
                y[name] = x[name]
            y["m_VertexData"]["m_DataSize"] = x["m_VertexData"]["m_DataSize"]
            self.assertEqual(x, y)
            for pid, obj in before.objects.items():
                if pid != cloth.MESH:
                    self.assertEqual(after.objects[pid].get_raw_data(), obj.get_raw_data())
            with self.assertRaises(FileExistsError):
                cloth.convert(overlay, stream, output)


if __name__ == "__main__":
    unittest.main()
