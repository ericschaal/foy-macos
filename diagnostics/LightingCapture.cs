// One public rendering option per pass. The player profile is never saved here.
using UnityEngine;
using Preferences = Game.GraphicsSettings;
using Volume = Game.VolumetricLightingQuality;

namespace FoyDiagnostics
{
    public sealed partial class StartupProbe
    {
        sealed class LightingCapture
        {
            static readonly string[] Lighting = { "reference", "scattering", "lighting", "ambient",
                                                  "shadow", "filter", "shadowless", "volume-off",
                                                  "ambient-off", "repeat" };
            static readonly string[] Shadows = { "reference", "hard", "near", "near-fixed", "projection",
                                                 "two-cascades", "probes-off", "clouds-off",
                                                 "shadowless", "repeat" };
            static readonly string[] Distribution = { "reference", "geometric", "balanced", "projection", "repeat" };
            public readonly string[] Cases;
            readonly Volume volume = Preferences.VolumetricLighting;
            readonly HBAO_Core.Quality ambient = Preferences.HBAO;
            readonly ShadowResolution shadow = QualitySettings.shadowResolution;
            readonly ShadowQuality shadows = QualitySettings.shadows;
            readonly ShadowProjection projection = QualitySettings.shadowProjection;
            readonly int cascades = QualitySettings.shadowCascades;
            readonly float distance = QualitySettings.shadowDistance;
            readonly Vector3 splits = QualitySettings.shadowCascade4Split;
            readonly bool reflection = QualitySettings.realtimeReflectionProbes;
            readonly float clouds = CloudsSettings.IsLoaded ? CloudsSettings.ShadowDensityMultiplier : -1f;
            bool changedClouds;
            readonly AnisotropicFiltering filtering = QualitySettings.anisotropicFiltering;
            readonly VolumetricLighting fog;
            readonly HBAO_Core occlusion;
            readonly bool fogEnabled, occlusionEnabled;

            public LightingCapture(Camera camera, bool studyShadows, bool trace)
            {
                Cases = trace ? Distribution : studyShadows ? Shadows : Lighting;
                fog = camera.GetComponent<VolumetricLighting>();
                occlusion = camera.GetComponent<HBAO_Core>();
                fogEnabled = fog && fog.enabled;
                occlusionEnabled = occlusion && occlusion.enabled;
            }

            public void Restore()
            {
                Preferences.VolumetricLighting = volume;
                Preferences.HBAO = ambient;
                QualitySettings.shadowResolution = shadow;
                QualitySettings.shadows = shadows;
                if (Cases != Lighting)
                {
                    QualitySettings.shadowProjection = projection;
                    QualitySettings.shadowDistance = distance;
                    QualitySettings.shadowCascades = cascades;
                    QualitySettings.shadowCascade4Split = splits;
                    QualitySettings.realtimeReflectionProbes = reflection;
                    if (changedClouds && CloudsSettings.IsLoaded)
                        CloudsSettings.ShadowDensityMultiplier = clouds;
                    changedClouds = false;
                }
                QualitySettings.anisotropicFiltering = filtering;
                if (fog && fog.enabled != fogEnabled) fog.enabled = fogEnabled;
                if (occlusion && occlusion.enabled != occlusionEnabled) occlusion.enabled = occlusionEnabled;
            }

            public void Apply(int pass)
            {
                Restore();
                switch (Cases[pass])
                {
                    case "scattering": Preferences.VolumetricLighting = Volume.Low; break;
                    case "lighting": Preferences.VolumetricLighting = Volume.High; break;
                    case "ambient": Preferences.HBAO = HBAO_Core.Quality.High; break;
                    case "shadow": QualitySettings.shadowResolution = ShadowResolution.VeryHigh; break;
                    case "filter": QualitySettings.anisotropicFiltering = AnisotropicFiltering.ForceEnable; break;
                    case "shadowless": QualitySettings.shadows = ShadowQuality.Disable; break;
                    case "volume-off": if (fog) fog.enabled = false; break;
                    case "ambient-off": if (occlusion) occlusion.enabled = false; break;
                    case "hard": QualitySettings.shadows = ShadowQuality.HardOnly; break;
                    case "near": QualitySettings.shadowDistance = 200f; break;
                    case "near-fixed":
                        // Keep the near cascade boundaries at their original world distances.
                        QualitySettings.shadowDistance = 200f;
                        QualitySettings.shadowCascade4Split = splits * (distance / 200f);
                        break;
                    case "projection": QualitySettings.shadowProjection = ShadowProjection.CloseFit; break;
                    case "geometric":
                        // Equal scale ratios from the second split to the far plane.
                        QualitySettings.shadowCascade4Split = new Vector3(splits.x, splits.y, Mathf.Sqrt(splits.y));
                        break;
                    case "balanced":
                        // Preserve the first split and space all remaining splits geometrically.
                        float scale = Mathf.Pow(splits.x, 1f/3);
                        QualitySettings.shadowCascade4Split = new Vector3(splits.x, scale * scale, scale);
                        break;
                    case "two-cascades": QualitySettings.shadowCascades = 2; break;
                    case "probes-off": QualitySettings.realtimeReflectionProbes = false; break;
                    case "clouds-off":
                        if (clouds > 0 && CloudsSettings.IsLoaded)
                        {
                            CloudsSettings.ShadowDensityMultiplier = 0;
                            changedClouds = true;
                        }
                        break;
                }
            }

            public string State(int pass)
            {
                var split = QualitySettings.shadowCascade4Split * QualitySettings.shadowDistance;
                return $"\"case\":\"{Cases[pass]}\",\"volume\":{(int)Preferences.VolumetricLighting}," +
                    $"\"fog_active\":{Bool(fog && fog.isActiveAndEnabled)}," +
                    $"\"blur_light\":{Bool(fog && fog.BlurVolumetricLighting)}," +
                    $"\"blur_scattering\":{Bool(fog && fog.BlurVolumetricScattering)}," +
                    $"\"occlusion_active\":{Bool(occlusion && occlusion.isActiveAndEnabled)}," +
                    $"\"occlusion\":{(occlusion ? (int)occlusion.generalSettings.quality : -1)}," +
                    $"\"resolution\":{(occlusion ? (int)occlusion.generalSettings.resolution : -1)}," +
                    $"\"shadow\":{(int)QualitySettings.shadowResolution}," +
                    $"\"shadows\":{(int)QualitySettings.shadows}," +
                    $"\"projection\":{(int)QualitySettings.shadowProjection},\"cascades\":{QualitySettings.shadowCascades}," +
                    $"\"distance\":{Number(QualitySettings.shadowDistance)},\"probes\":{Bool(QualitySettings.realtimeReflectionProbes)}," +
                    $"\"split_m\":[{Number(split.x)},{Number(split.y)},{Number(split.z)}]," +
                    $"\"cloud_shadows\":{Bool(CloudsSettings.IsLoaded && CloudsSettings.ShadowDensityMultiplier > 0)}," +
                    $"\"filter\":{(int)QualitySettings.anisotropicFiltering},";
            }
        }
    }
}
