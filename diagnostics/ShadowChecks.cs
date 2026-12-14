// Read the buffers actually consumed by the volumetric lighting compute pass.
// No writes or replacement render commands are involved.
using System;
using System.Runtime.InteropServices;
using UnityEngine;

namespace FoyDiagnostics
{
    public sealed partial class StartupProbe
    {
        [StructLayout(LayoutKind.Sequential)]
        struct ShadowRecord
        {
            public Matrix4x4 first, second, third, fourth;
            public Vector4 splitA, splitB, splitC, splitD, squaredRadii;
        }

        static bool ValidMatrix(Matrix4x4 matrix)
        {
            for (int i = 0; i < 16; ++i)
                if (float.IsNaN(matrix[i]) || float.IsInfinity(matrix[i])) return false;
            // Orthographic shadow transforms must have three nonempty axes.
            for (int i = 0; i < 3; ++i)
                if (((Vector3)matrix.GetRow(i)).sqrMagnitude <= 0) return false;
            return true;
        }

        void ReadDirectionalShadows()
        {
            if (Environment.GetEnvironmentVariable("FOY_PROBE_SHADOWS") != "1") return;
            var lights = LightsStorage.Instance;
            int cascades = Math.Max(1, QualitySettings.shadowCascades);
            int active = 0, valid = 0;
            if (lights && lights.DirectionalLightsLength > 0)
            {
                var input = new DirectionalLightGPU[lights.DirectionalLightsLength];
                lights.DirectionalLightsBuffer.GetData(input, 0, 0, input.Length);
                var shadows = lights.DirectionalShadowData;
                var data = new ShadowRecord[1];
                if (shadows.stride != Marshal.SizeOf<ShadowRecord>() || cascades > 4)
                    throw new InvalidOperationException("Unexpected shadow layout");
                foreach (var light in input)
                {
                    if (light.ShadowIndex < 0) continue;
                    ++active;
                    if (light.ShadowIndex >= shadows.count) continue;
                    shadows.GetData(data, 0, light.ShadowIndex, 1);
                    var record = data[0];
                    var matrices = new[] {record.first, record.second, record.third, record.fourth};
                    for (int i = 0; i < cascades; ++i)
                    {
                        float radius = record.squaredRadii[i];
                        if (ValidMatrix(matrices[i]) && (cascades == 1 || radius > 0 && !float.IsInfinity(radius)))
                            ++valid;
                    }
                }
            }
            Emit("shadows", $"\"lights\":{active},\"cascades\":{cascades},\"valid\":{valid}");
        }
    }
}
