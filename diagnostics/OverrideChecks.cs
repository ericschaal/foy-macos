// Only the signed private reload diagnostic may exercise the game's graphics settings.
using System;
using UnityEngine;
using UnityEngine.Rendering.PostProcessing;
using AA = UnityEngine.Rendering.PostProcessing.PostProcessLayer.Antialiasing;
using Preferences = Game.GraphicsSettings;

namespace FoyDiagnostics
{
    public sealed partial class StartupProbe
    {
        readonly string overrideMode = Environment.GetEnvironmentVariable("FOY_PROBE_CHECK_TAA");
        bool OverrideRequested => overrideMode == "apply" || overrideMode == "restart";
        string overridePhase;
        bool overrideResize;
        Camera overrideCamera;
        PostProcessLayer overrideLayer;
        Vector3 overridePosition;
        Quaternion overrideRotation;
        AA overrideChoice;
        int overrideIndex, overrideFrame, advances;
        double overrideDeadline;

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
            overrideChoice = overrideMode == "restart" ? AA.None : Preferences.Antialiasing;
            BeginOverridePhase(overrideMode == "restart" ? "restart" : "initial");
            return false;
        }

        void BeginOverridePhase(string phase)
        {
            overridePhase = phase;
            overrideDeadline = Now + 6;
            overrideIndex = -1;
            advances = 0;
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
            bool active = RuntimeUtilities.IsTemporalAntialiasingActive(overrideLayer) && taa.jitter.sqrMagnitude > 0;
            // LateUpdate observes the preceding render. Allow the asynchronous resize
            // to settle before requiring two uninterrupted eight-sample cycles.
            if (Now > overrideDeadline || !(window && unchanged && motion && active))
            {
                if (overrideIndex >= 0 || Now > overrideDeadline) StopHost("override_inactive");
                return;
            }
            if (overrideIndex >= 0)
            {
                if (Time.frameCount != overrideFrame + 1 || taa.sampleIndex != (overrideIndex + 1) % 8)
                {
                    StopHost("override_jitter");
                    return;
                }
                ++advances;
            }
            overrideIndex = taa.sampleIndex;
            overrideFrame = Time.frameCount;
            if (advances < 16) return;
            Emit("taa_override", $"\"phase\":\"{overridePhase}\",\"width\":{width},\"height\":{height}," +
                $"\"game_aa\":{(int)Preferences.Antialiasing},\"unchanged\":{Bool(unchanged)}," +
                $"\"active\":{Bool(active)},\"motion_depth\":{Bool(motion)},\"advances\":{advances}");
            if (overridePhase == "initial")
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
