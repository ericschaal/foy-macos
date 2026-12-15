// Inspect live geometry and lighting on validation tours after the timed draw.
using System;
using UnityEngine;
using UnityEngine.Rendering;

namespace Renderer
{
    public sealed partial class IslandView
    {
        static bool Finite(float value) => !float.IsNaN(value) && !float.IsInfinity(value);

        static bool ValidProbe(SphericalHarmonicsL2 probe)
        {
            for (int channel = 0; channel < 3; ++channel)
                for (int i = 0; i < 9; ++i)
                    if (!Finite(probe[channel, i])) return false;
            return true;
        }

        void CheckGeometry(string view)
        {
            if (Environment.GetEnvironmentVariable("FOY_GEOMETRY_CHECKS") != "1") return;
            int count = 0, visible = 0, singular = 0, invalidProbes = 0;
            int particles = 0, zero = 0, tiny = 0, invalid = 0;
            foreach (var cloth in FindObjectsByType<Cloth>(FindObjectsSortMode.None))
            {
                if (!cloth.enabled) continue;
                var skin = cloth.GetComponent<SkinnedMeshRenderer>();
                if (!skin || !skin.enabled) continue;
                ++count;
                if (skin.isVisible) ++visible;
                float determinant = skin.worldToLocalMatrix.determinant;
                if (!Finite(determinant) || determinant == 0) ++singular;
                if (skin.lightProbeUsage != LightProbeUsage.Off)
                {
                    LightProbes.GetInterpolatedProbe(skin.bounds.center, skin, out var probe);
                    if (!ValidProbe(probe)) ++invalidProbes;
                }
                var normals = cloth.normals;
                particles += normals.Length;
                int zeros = 0, bad = 0, small = 0;
                foreach (var normal in normals)
                {
                    float n = normal.sqrMagnitude;
                    if (!Finite(n)) ++bad;
                    else if (n == 0) ++zeros;
                    else if (n < 1e-10f) ++small;
                }
                if (zeros + bad + small > 0)
                    Debug.Log($"Geometry anomaly particles={normals.Length} visible={skin.isVisible} " +
                              $"zero={zeros} tiny={small} invalid={bad} material={skin.sharedMaterial?.shader?.name}");
                zero += zeros;
                tiny += small;
                invalid += bad;
            }
            Debug.Log($"Geometry audit view={view} active={count} visible={visible} singular={singular} " +
                      $"ambient={ValidProbe(RenderSettings.ambientProbe)} invalidProbes={invalidProbes} " +
                      $"particles={particles} zero={zero} tiny={tiny} invalid={invalid}");
        }
    }
}
