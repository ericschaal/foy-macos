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
            public static readonly string[] Cases = { "reference", "scattering", "lighting", "ambient",
                                                       "shadow", "filter", "shadowless", "volume-off",
                                                       "ambient-off", "repeat" };
            readonly Volume volume = Preferences.VolumetricLighting;
            readonly HBAO_Core.Quality ambient = Preferences.HBAO;
            readonly ShadowResolution shadow = QualitySettings.shadowResolution;
            readonly ShadowQuality shadows = QualitySettings.shadows;
            readonly AnisotropicFiltering filtering = QualitySettings.anisotropicFiltering;
            readonly VolumetricLighting fog;
            readonly HBAO_Core occlusion;
            readonly bool fogEnabled, occlusionEnabled;

            public LightingCapture(Camera camera)
            {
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
                }
            }

            public string State(int pass)
            {
                return $"\"case\":\"{Cases[pass]}\",\"volume\":{(int)Preferences.VolumetricLighting}," +
                    $"\"fog_active\":{Bool(fog && fog.isActiveAndEnabled)}," +
                    $"\"blur_light\":{Bool(fog && fog.BlurVolumetricLighting)}," +
                    $"\"blur_scattering\":{Bool(fog && fog.BlurVolumetricScattering)}," +
                    $"\"occlusion_active\":{Bool(occlusion && occlusion.isActiveAndEnabled)}," +
                    $"\"occlusion\":{(occlusion ? (int)occlusion.generalSettings.quality : -1)}," +
                    $"\"resolution\":{(occlusion ? (int)occlusion.generalSettings.resolution : -1)}," +
                    $"\"shadow\":{(int)QualitySettings.shadowResolution}," +
                    $"\"shadows\":{(int)QualitySettings.shadows}," +
                    $"\"filter\":{(int)QualitySettings.anisotropicFiltering},";
            }
        }
    }
}
