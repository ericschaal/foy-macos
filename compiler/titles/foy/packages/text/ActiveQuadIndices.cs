// Additional source for com.unity.textmeshpro 3.0.6. Use with the matching source patch.
using System;
using UnityEngine;

namespace TMPro
{
    public partial struct TMP_MeshInfo
    {
        // Each glyph quad occupies four vertices and six triangle indices.
        // Decorations are appended after the reserved glyph range and may use
        // a fallback material. Never mutate the reusable capacity index array.
        internal void UploadActiveTriangles(Mesh target, int material, int decorationMaterial,
                                            int decorationStart, int decorationEnd)
        {
            int glyphIndices = vertexCount / 4 * 6;
            int[] active = triangles;
            int count = glyphIndices;
            if (material == decorationMaterial && decorationEnd > decorationStart)
            {
                if (decorationStart > vertexCount)
                {
                    // A non-rendering character can reserve space before the
                    // first underline, strike or highlight. Skip that gap.
                    int decorationIndices = (decorationEnd - decorationStart) / 4 * 6;
                    count += decorationIndices;
                    active = new int[count];
                    Array.Copy(triangles, active, glyphIndices);
                    Array.Copy(triangles, decorationStart / 4 * 6, active, glyphIndices, decorationIndices);
                    Array.Clear(vertices, vertexCount, decorationStart - vertexCount);
                }
                else
                    count = Math.Max(vertexCount, decorationEnd) / 4 * 6;

                // Later UpdateVertexData calls must retain the decoration data.
                vertexCount = Math.Max(vertexCount, decorationEnd);
            }
            if (material != 0)
                ClearUnusedVertices();
            target.SetTriangles(active, 0, count, 0, false, 0);
        }
    }
}
