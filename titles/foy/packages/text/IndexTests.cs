// Compile with the actual TMP_MeshInfo.cs and the source extension.
// The stand-ins record Mesh.SetTriangles arguments without starting Unity.
using System;
using System.Linq;
using UnityEngine;
using TMPro;

namespace UnityEngine.Rendering {}

namespace UnityEngine
{
    public struct Vector2 { public static Vector2 zero => default; }
    public struct Vector3
    {
        public float x;
        public Vector3(float x, float y, float z) { this.x = x; }
        public static Vector3 zero => default;
    }
    public struct Vector4 { public Vector4(float x, float y, float z, float w) {} }
    public struct Color32 { public Color32(byte r, byte g, byte b, byte a) {} }
    public struct Bounds {}
    public class Material {}
    public static class Mathf { public static int Min(int a, int b) => Math.Min(a, b); }

    public class Mesh
    {
        public Vector3[] normals, vertices;
        public Vector4[] tangents;
        public int[] triangles;
        public Bounds bounds;
        public void Clear() {}

        public void SetTriangles(int[] values, int start, int count, int submesh, bool bounds, int vertexBase)
        {
            if (start != 0 || count < 0 || count > values.Length || submesh != 0 || bounds || vertexBase != 0)
                throw new Exception("Invalid index range");
            triangles = values.Take(count).ToArray();
            if (triangles.Any(i => i < 0 || i >= vertices.Length))
                throw new Exception("Out of range vertex");
        }
    }
}

public class IndexTests
{
    public static void Main()
    {
        int checks = 0;
        var target = new Mesh();
        var info = new TMP_MeshInfo(target, 1);
        // Grow, shrink and grow the mesh again. A highlight adds one quad,
        // an underline or strikethrough adds three.
        foreach (int capacity in new[] {2, 8, 4, 16, 2, 12})
        {
            info.ResizeMeshInfo(capacity);
            var original = info.triangles.ToArray();
            for (int glyphs = 0; glyphs <= capacity; glyphs++)
            for (int reserved = glyphs; reserved <= capacity; reserved++)
            foreach (int extra in new[] {0, 1, 3, 4, 6, 7})
            foreach (int material in new[] {0, 1, 2})
            foreach (int decoration in new[] {0, 1, 2})
            {
                if (reserved + extra > capacity) continue;
                info.vertexCount = glyphs * 4;
                for (int i = 0; i < info.vertices.Length; i++)
                    info.vertices[i] = new Vector3(i + 1, 0, 0);
                info.UploadActiveTriangles(target, material, decoration, 4 * reserved, 4 * (reserved + extra));

                var expected = original.Take(6 * glyphs);
                if (material == decoration)
                    expected = expected.Concat(original.Skip(6 * reserved).Take(6 * extra));
                if (!target.triangles.SequenceEqual(expected))
                    throw new Exception("Incorrect glyph or decoration range");
                if (!info.triangles.SequenceEqual(original))
                    throw new Exception("Changed capacity array");
                info.ClearUnusedVertices();
                foreach (int i in target.triangles)
                    if (info.vertices[i].x != i + 1) throw new Exception("Active vertices cleared");
                checks++;
            }
        }
        Console.WriteLine(checks);
    }
}
