// Only the signed private reload diagnostic may exercise the game's graphics settings.
using System;
using System.Reflection;
using Newtonsoft.Json.Linq;
using UnityEngine;
using UnityEngine.Rendering.PostProcessing;
using AA = UnityEngine.Rendering.PostProcessing.PostProcessLayer.Antialiasing;
using Preferences = Game.GraphicsSettings;
using Saves = CommonGameSpecific.Serialization.GlobalSerializationManager;

namespace FoyDiagnostics
{
    public sealed partial class StartupProbe
    {
        readonly string overrideMode = Environment.GetEnvironmentVariable("FOY_PROBE_CHECK_TAA");
        bool PresetTest => overrideMode is "presets" or "menu";
        bool OverrideRequested => PresetTest || overrideMode is "apply" or "restart";
        string overridePhase;
        bool overrideResize;
        Camera overrideCamera;
        PostProcessLayer overrideLayer;
        Vector3 overridePosition;
        Quaternion overrideRotation;
        AA overrideChoice;
        int overrideIndex, overrideFrame, overrideIntervals;
        double overrideDeadline;
        Game.GraphicsPreset overridePreset;
        HBAO_Core overrideOcclusion;
        FieldInfo renderContext;
        bool restoreLow;

        bool CheckOverride()
        {
            if (!OverrideRequested) return true;
            if (overridePhase != null) return overridePhase == "done";
            if (Now - readySince < 5) return false;
            overrideCamera = Game.PlayerController.Instance.MainCamera;
            overrideLayer = overrideCamera.GetComponent<PostProcessLayer>();
            var shader = Shader.Find("Hidden/PostProcessing/TemporalAntialiasing");
            if (!reload || !restored || !overrideLayer || !shader || !shader.isSupported ||
                shader.passCount < 2 || !SystemInfo.supportsMotionVectors ||
                !overrideLayer.temporalAntialiasing.IsSupported() ||
                Screen.fullScreenMode != FullScreenMode.Windowed || Screen.width != 1280 || Screen.height != 720)
            {
                StopHost("override_setup");
                return false;
            }
            overridePosition = overrideCamera.transform.position;
            overrideRotation = overrideCamera.transform.rotation;
            if (PresetTest)
            {
                // The public AA field is the game's choice. Inspect the render context
                // read-only to also observe what the camera actually selected.
                renderContext = typeof(PostProcessLayer).GetField("m_CurrentContext",
                    BindingFlags.Instance | BindingFlags.NonPublic);
                overrideOcclusion = overrideCamera.GetComponent<HBAO_Core>();
                if (renderContext?.FieldType != typeof(PostProcessRenderContext) || !overrideOcclusion ||
                    Preferences.CurrentPresetIndex != 1 || Preferences.VSyncCount != 0 || Preferences.FPSLimit != 30)
                {
                    StopHost("preset_setup");
                    return false;
                }
                ApplyPreset(1);
                BeginOverridePhase("low");
                return false;
            }
            overrideChoice = overrideMode == "restart" ? AA.None : Preferences.Antialiasing;
            BeginOverridePhase(overrideMode == "restart" ? "restart" : "initial");
            return false;
        }

        void BeginOverridePhase(string phase)
        {
            overridePhase = phase;
            overrideDeadline = Now + (PresetTest ? 20 : 6);
            overrideIndex = -1;
            overrideIntervals = 0;
        }

        // GraphicsSettingsWindow.QualityPresetChanged fills eight controls.
        // OnSubmit copies them to these public fields before applying. Keep the
        // unrelated FOV, frame pacing and display settings as the menu would.
        void ApplyPreset(int index)
        {
            var p = Preferences.GetPresetByIndex(index);
            if (p.Index != index) throw new InvalidOperationException();
            if (index != 1) restoreLow = true;
            overridePreset = p;
            overrideChoice = p.AntiAliasing;
            Preferences.Antialiasing = overrideChoice;
            Preferences.ShadowDistance = p.ShadowDistance;
            Preferences.ShadowResoultion = p.ShadowResolution;
            Preferences.TextureQuality = p.TextureQuality;
            Preferences.AnisotropicFiltering = p.AnisotropicFiltering;
            Preferences.VolumetricLighting = p.VolumetricLighting;
            Preferences.FoliageQuality = p.FoliageQuality;
            Preferences.HBAO = p.HBAO;
            Preferences.CurrentPresetIndex = index;
            Preferences.ApplySettings();
            restoreLow = index != 1;
        }

        void RestoreOverride()
        {
            RestoreOverrideSize();
            if (!restoreLow) return;
            try { ApplyPreset(1); }
            catch (Exception) { Emit("probe_error", "\"stage\":\"preset_restore\""); }
            finally { restoreLow = false; }
        }

        bool SavedPreset()
        {
            var saved = JObject.Parse(Saves.ReadConfig("GraphicsSettings.json"));
            var p = overridePreset;
            return (int?)saved["CurrentPresetIndex"] == p.Index &&
                (int?)saved["Antialiasing"] == (int)overrideChoice &&
                (int?)saved["TextureQuality"] == p.TextureQuality &&
                (float?)saved["ShadowDistance"] == p.ShadowDistance &&
                (int?)saved["ShadowResolution"] == (int)p.ShadowResolution &&
                (int?)saved["AnisotropicFiltering"] == (int)p.AnisotropicFiltering &&
                (int?)saved["VolumetricLighting"] == (int)p.VolumetricLighting &&
                (int?)saved["FoliageQuality"] == (int)p.FoliageQuality &&
                (int?)saved["HBAO"] == (int)p.HBAO &&
                (int?)saved["VSyncCount"] == 0 && (int?)saved["FPSLimit"] == 30;
        }

        bool PresetApplied(PostProcessRenderContext context, AA expected)
        {
            if (context == null || context.camera != overrideCamera || context.antialiasing != expected ||
                overrideLayer.breakBeforeColorGrading || !context.resources) return false;
            if (expected == AA.SubpixelMorphologicalAntialiasing)
            {
                var smaa = context.resources.shaders.subpixelMorphologicalAntialiasing;
                var luts = context.resources.smaaLuts;
                if (!smaa || !smaa.isSupported || smaa.passCount < 7 || luts == null || !luts.area || !luts.search ||
                    !overrideLayer.subpixelMorphologicalAntialiasing.IsSupported()) return false;
            }
            var final = context.resources.shaders.finalPass;
            if (expected != AA.None && expected != AA.TemporalAntialiasing && (!final || !final.isSupported))
                return false;
            // The Windows build ships one Unity quality level. Compare the
            // independently applied settings and the live camera effect.
            var p = overridePreset;
            return Preferences.CurrentPresetIndex == p.Index &&
                QualitySettings.globalTextureMipmapLimit == p.TextureQuality &&
                QualitySettings.shadowDistance == p.ShadowDistance &&
                QualitySettings.shadowResolution == p.ShadowResolution &&
                QualitySettings.anisotropicFiltering == p.AnisotropicFiltering &&
                QualitySettings.vSyncCount == 0 && Application.targetFrameRate == 30 &&
                overrideOcclusion && overrideOcclusion.isActiveAndEnabled &&
                overrideOcclusion.generalSettings.quality == p.HBAO;
        }

        void NextPreset()
        {
            switch (overridePhase)
            {
                case "low": ApplyPreset(3); BeginOverridePhase("high"); break;
                case "high": ApplyPreset(4); BeginOverridePhase("ultra"); break;
                case "ultra":
                    overrideChoice = AA.FastApproximateAntialiasing;
                    Preferences.Antialiasing = overrideChoice;
                    Preferences.ApplySettings();
                    BeginOverridePhase("fxaa");
                    break;
                case "fxaa": ApplyPreset(1); BeginOverridePhase("low_return"); break;
                case "low_return": overridePhase = "done"; break;
            }
        }

        void RestoreOverrideSize()
        {
            if (!overrideResize) return;
            overrideResize = false;
            Screen.SetResolution(1280, 720, FullScreenMode.Windowed);
        }

        void TickOverride()
        {
            if (hostStep != "world" || readySince == 0 || !ReadyForPlay() || !overrideCamera ||
                Game.PlayerController.Instance.MainCamera != overrideCamera || !overrideCamera.isActiveAndEnabled ||
                !overrideLayer || !overrideLayer.isActiveAndEnabled || Preferences.Antialiasing != overrideChoice ||
                Vector3.Distance(overridePosition, overrideCamera.transform.position) >= .05f ||
                Quaternion.Angle(overrideRotation, overrideCamera.transform.rotation) >= .1f)
            {
                StopHost("override_changed");
                return;
            }
            int width = overridePhase == "resized" ? 1600 : 1280;
            int height = overridePhase == "resized" ? 900 : 720;
            bool window = Screen.fullScreenMode == FullScreenMode.Windowed &&
                Screen.width == width && Screen.height == height &&
                overrideCamera.pixelWidth == width && overrideCamera.pixelHeight == height;
            bool unchanged = overrideLayer.antialiasingMode == overrideChoice;
            var flags = DepthTextureMode.Depth | DepthTextureMode.MotionVectors;
            bool motion = (overrideLayer.cameraDepthFlags & overrideCamera.depthTextureMode & flags) == flags;
            var taa = overrideLayer.temporalAntialiasing;
            bool temporal = overrideMode != "menu";
            bool active = RuntimeUtilities.IsTemporalAntialiasingActive(overrideLayer);
            bool sampling = temporal ? active && motion && taa.jitter.sqrMagnitude > 0 : !active;
            var context = renderContext?.GetValue(overrideLayer) as PostProcessRenderContext;
            bool applied = !PresetTest || PresetApplied(context, temporal ? AA.TemporalAntialiasing : overrideChoice);
            // LateUpdate observes the preceding render. Allow the asynchronous resize
            // to settle before requiring two uninterrupted eight-sample cycles.
            if (Now > overrideDeadline || !(window && unchanged && applied && sampling))
            {
                if (overrideIndex >= 0 || Now > overrideDeadline) StopHost("override_inactive");
                return;
            }
            if (overrideIndex >= 0)
            {
                if (Time.frameCount != overrideFrame + 1 ||
                    taa.sampleIndex != (temporal ? (overrideIndex + 1) % 8 : overrideIndex))
                {
                    StopHost("override_jitter");
                    return;
                }
                ++overrideIntervals;
            }
            overrideIndex = taa.sampleIndex;
            overrideFrame = Time.frameCount;
            if (overrideIntervals < 16) return;
            bool saved = !PresetTest || SavedPreset();
            string quality = !PresetTest ? "" :
                $",\"preset\":{Preferences.CurrentPresetIndex},\"unity_level\":{QualitySettings.GetQualityLevel()}," +
                $"\"mip_limit\":{QualitySettings.globalTextureMipmapLimit},\"shadows_m\":{Number(QualitySettings.shadowDistance)}," +
                $"\"anisotropy\":{(int)QualitySettings.anisotropicFiltering},\"occlusion\":{(int)overrideOcclusion.generalSettings.quality}," +
                $"\"effective_aa\":{(int)context.antialiasing},\"saved\":{Bool(saved)}";
            Emit("taa_override", $"\"phase\":\"{overridePhase}\",\"width\":{width},\"height\":{height}," +
                $"\"game_aa\":{(int)Preferences.Antialiasing},\"unchanged\":{Bool(unchanged)}," +
                $"\"active\":{Bool(active)},\"motion_depth\":{Bool(motion)},\"intervals\":{overrideIntervals}," +
                $"\"advances\":{(temporal ? overrideIntervals : 0)}" + quality);
            if (!saved) StopHost("preset_save");
            else if (PresetTest) NextPreset();
            else if (overridePhase == "initial")
            {
                // Match GraphicsSettingsWindow.OnSubmit, leaving Off in the disposable profile.
                overrideResize = true;
                Screen.SetResolution(1600, 900, FullScreenMode.Windowed);
                overrideChoice = AA.None;
                Preferences.Antialiasing = AA.None;
                Preferences.ApplySettings();
                BeginOverridePhase("resized");
            }
            else if (overridePhase == "resized")
            {
                RestoreOverrideSize();
                BeginOverridePhase("restored");
            }
            else overridePhase = "done";
        }
    }
}
