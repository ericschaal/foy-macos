// Opt-in timing of an already playable, isolated diagnostic world.
using System;
using System.Collections.Generic;
using System.IO;
using System.Text;
using UnityEngine;
using UnityEngine.Rendering.PostProcessing;
using AA = UnityEngine.Rendering.PostProcessing.PostProcessLayer.Antialiasing;
using Preferences = Game.GraphicsSettings;

namespace FoyDiagnostics
{
    public sealed partial class StartupProbe
    {
        enum PerfPhase { Idle, Warming, Sampling, Draining, Restoring, Complete, Cancelled }

        readonly string performanceMode = Environment.GetEnvironmentVariable("FOY_PROBE_PERFORMANCE");
        PerfPhase perf;
        int originalWidth, originalHeight, originalVsync, originalCap, originalQuality, originalMip;
        FullScreenMode originalMode;
        bool resized, timingEnabled;
        int sampleIndex, wantedWidth, wantedHeight, sampleFrame, focusedFrames, restoredFrames;
        double requestedAt, stableSince, sampleStart, sampleEnd;
        ulong latestStamp;
        FrameTiming[] latest;
        List<double> observed;
        List<FrameTiming> timings;
        Camera perfCamera;
        PostProcessLayer perfLayer;
        AA originalAA, wantedAA;
        DepthTextureMode originalDepth;
        int originalMask, originalPixelsWide, originalPixelsHigh, previousJitterIndex, jitteredFrames;
        bool TemporalPerformance => performanceMode == "temporal";
        Vector3 referencePosition;
        Quaternion referenceRotation;
        float referenceFov, maxTravel, maxAngle, maxFov;
        bool referenceReady;
        readonly bool captureMetal = Environment.GetEnvironmentVariable("FOY_PROBE_METAL_FRAME") == "1";
        int captureFrame = -1;
        string captureDisplay;
        bool capturingMetal, metalCancelled;

        void EndMetalFrame()
        {
            if (!capturingMetal) return;
            capturingMetal = false;
            UnityEngine.Apple.FrameCapture.EndCapture();
        }

        // Called only after ReadyForPlay verifies a private, single-player host.
        // The built-in renderer submits multiple buffers per displayed frame.
        // Bracket two Updates so the trace includes a complete post stack.
        bool CheckMetalFrame()
        {
            string path = Path.Combine(directory, "frame.gputrace");
            if (metalCancelled) { StopHost("metal_capture_interrupted"); return false; }
            if (captureFrame >= 0)
            {
                if (capturingMetal || Time.frameCount - captureFrame < 4) return false;
                if (!Directory.Exists(path))
                {
                    if (Now - requestedAt > 20) StopHost("metal_capture_missing");
                    return false;
                }
                Emit("metal_frame", captureDisplay);
                return true;
            }
            if (!reload || !Application.isFocused || screenshots ||
                SystemInfo.graphicsDeviceType != UnityEngine.Rendering.GraphicsDeviceType.Metal ||
                File.Exists(path) || Directory.Exists(path))
            {
                StopHost("metal_capture_context");
                return false;
            }
            try
            {
                if (!UnityEngine.Apple.FrameCapture.IsDestinationSupported(
                    UnityEngine.Apple.FrameCaptureDestination.GPUTraceDocument))
                {
                    StopHost("metal_capture_unsupported");
                    return false;
                }
                requestedAt = Now;
                captureFrame = Time.frameCount;
                captureDisplay = PerformanceDisplay();
                UnityEngine.Apple.FrameCapture.BeginCaptureToFile(path);
                capturingMetal = true;
            }
            catch (Exception) { StopHost("metal_capture_failed"); }
            return false;
        }

        static string PerformanceDisplay() =>
            $"\"width\":{Screen.width},\"height\":{Screen.height},\"mode\":{(int)Screen.fullScreenMode}," +
            $"\"quality\":{QualitySettings.GetQualityLevel()},\"mip_limit\":{QualitySettings.globalTextureMipmapLimit}," +
            $"\"vsync\":{QualitySettings.vSyncCount},\"target_fps\":{Application.targetFrameRate}";

        string PerformanceCamera() => !TemporalPerformance ? "" :
            $",\"camera_mask\":{perfCamera.cullingMask},\"depth_mask\":{(int)perfCamera.depthTextureMode}," +
            $"\"camera_width\":{perfCamera.pixelWidth},\"camera_height\":{perfCamera.pixelHeight}";

        bool CheckPerformance()
        {
            if (captureMetal) return CheckMetalFrame();
            if (performanceMode != "1" && performanceMode != "compare" &&
                performanceMode != "matrix" && !TemporalPerformance) return true;
            if (perf != PerfPhase.Idle) return perf == PerfPhase.Complete;
            originalWidth = Screen.width;
            originalHeight = Screen.height;
            originalMode = Screen.fullScreenMode;
            originalVsync = QualitySettings.vSyncCount;
            originalCap = Application.targetFrameRate;
            originalQuality = QualitySettings.GetQualityLevel();
            originalMip = QualitySettings.globalTextureMipmapLimit;
            perfCamera = Game.PlayerController.Instance.MainCamera;
            perfLayer = perfCamera.GetComponent<PostProcessLayer>();
            originalAA = Preferences.Antialiasing;
            if (!perfLayer || !perfLayer.isActiveAndEnabled || perfLayer.antialiasingMode != originalAA)
            {
                StopHost("performance_camera");
                return false;
            }
            if (TemporalPerformance)
            {
                var shader = Shader.Find("Hidden/PostProcessing/TemporalAntialiasing");
                if (!shader || !shader.isSupported || shader.passCount < 2 ||
                    !perfLayer.temporalAntialiasing.IsSupported())
                {
                    StopHost("performance_taa_unsupported");
                    return false;
                }
                originalDepth = perfCamera.depthTextureMode;
                originalMask = perfCamera.cullingMask;
                originalPixelsWide = perfCamera.pixelWidth;
                originalPixelsHigh = perfCamera.pixelHeight;
            }
            observed = new List<double>(8192);
            timings = new List<FrameTiming>(8192);
            latest = new FrameTiming[1];
            Emit("performance_begin", PerformanceDisplay() + $",\"aa\":{(int)originalAA}" + PerformanceCamera());
            WarmPerformance(originalWidth, originalHeight);
            return false;
        }

        // A Retina window can round an odd pixel dimension to a whole point.
        // Request the nearest even size up front. Still reject other resizes.
        static int ScaledDimension(int value, int divisor) =>
            Math.Max(2, 2 * ((value * 3 + divisor) / (divisor * 2)));

        void WarmScaled(int divisor) =>
            WarmPerformance(ScaledDimension(originalWidth, divisor), ScaledDimension(originalHeight, divisor));

        void WarmPerformance(int width, int height)
        {
            perf = PerfPhase.Warming;
            requestedAt = Now;
            stableSince = -1;
            wantedWidth = width;
            wantedHeight = height;
            observed.Clear();
            timings.Clear();
            focusedFrames = 0;
            // A matrix changes only one setting at each transition.
            wantedAA = performanceMode == "matrix"
                ? (sampleIndex == 1 || sampleIndex == 2 ? AA.FastApproximateAntialiasing : AA.None)
                : originalAA;
            if (TemporalPerformance)
            {
                wantedAA = sampleIndex == 0 ? AA.FastApproximateAntialiasing : AA.TemporalAntialiasing;
                jitteredFrames = 0;
                if (wantedAA == AA.TemporalAntialiasing) perfLayer.ResetHistory();
            }
            if (performanceMode == "matrix" || TemporalPerformance) Preferences.Antialiasing = wantedAA;
            if (width != Screen.width || height != Screen.height)
            {
                resized = true;
                Screen.SetResolution(width, height, originalMode);
            }
            QualitySettings.vSyncCount = 0;
            Application.targetFrameRate = -1;
            timingEnabled = FrameTimingManager.IsFeatureEnabled();
        }

        void RestorePerformance()
        {
            QualitySettings.vSyncCount = originalVsync;
            Application.targetFrameRate = originalCap;
            if (performanceMode == "matrix" || TemporalPerformance) Preferences.Antialiasing = originalAA;
            // PostProcessLayer adds Depth and MotionVectors without clearing them on mode changes.
            if (TemporalPerformance && perfCamera) perfCamera.depthTextureMode = originalDepth;
            // Supersede even a pending resize that has yet to reach the end of the frame.
            if (resized || Screen.width != originalWidth || Screen.height != originalHeight ||
                Screen.fullScreenMode != originalMode)
                Screen.SetResolution(originalWidth, originalHeight, originalMode);
        }

        void CancelPerformance()
        {
            if (capturingMetal)
            {
                metalCancelled = true;
                try { EndMetalFrame(); }
                catch (Exception) { }
            }
            if (perf == PerfPhase.Idle || perf == PerfPhase.Complete || perf == PerfPhase.Cancelled) return;
            perf = PerfPhase.Cancelled;
            RestorePerformance();
            Emit("performance_cancelled", $"\"index\":{sampleIndex}");
        }

        void TickPerformance()
        {
            if (capturingMetal)
            {
                if (!Application.isFocused || PerformanceDisplay() != captureDisplay)
                {
                    CancelPerformance();
                    StopHost("metal_capture_interrupted");
                    return;
                }
                if (Time.frameCount - captureFrame >= 2) EndMetalFrame();
            }
            if (perf == PerfPhase.Idle || perf == PerfPhase.Complete) return;
            if (perf == PerfPhase.Cancelled)
            {
                StopHost("performance_interrupted");
                return;
            }
            double now = Now;
            if (!perfCamera || !perfLayer || !perfLayer.isActiveAndEnabled ||
                TemporalPerformance && (!perfCamera.isActiveAndEnabled || perfCamera.cullingMask != originalMask ||
                    perfCamera.pixelWidth != originalPixelsWide || perfCamera.pixelHeight != originalPixelsHigh))
            {
                StopHost("performance_camera");
                return;
            }
            bool quality = originalQuality == QualitySettings.GetQualityLevel() &&
                           originalMip == QualitySettings.globalTextureMipmapLimit;
            if (perf == PerfPhase.Restoring)
            {
                // A final render can happen before the game's controller consumes the restored preference.
                if (TemporalPerformance && restoredFrames == 0 && perfLayer.antialiasingMode == originalAA)
                    perfCamera.depthTextureMode = originalDepth;
                bool restored = quality && perfLayer.antialiasingMode == originalAA &&
                    (!TemporalPerformance || perfCamera.depthTextureMode == originalDepth) &&
                    Screen.width == originalWidth && Screen.height == originalHeight &&
                    Screen.fullScreenMode == originalMode && QualitySettings.vSyncCount == originalVsync &&
                    Application.targetFrameRate == originalCap;
                restoredFrames = restored ? restoredFrames + 1 : 0;
                if (restoredFrames >= 2)
                {
                    perf = PerfPhase.Complete;
                    Emit("performance_restored", PerformanceDisplay() +
                         $",\"aa\":{(int)perfLayer.antialiasingMode}" + PerformanceCamera());
                }
                else if (now - requestedAt > 5) StopHost("performance_restore");
                return;
            }
            if (referenceReady)
            {
                var lens = perfCamera.transform;
                maxTravel = Mathf.Max(maxTravel, Vector3.Distance(referencePosition, lens.position));
                maxAngle = Mathf.Max(maxAngle, Quaternion.Angle(referenceRotation, lens.rotation));
                maxFov = Mathf.Max(maxFov, Mathf.Abs(referenceFov - perfCamera.fieldOfView));
            }
            bool settled = quality && perfLayer.antialiasingMode == wantedAA &&
                Screen.width == wantedWidth && Screen.height == wantedHeight &&
                Screen.fullScreenMode == originalMode && QualitySettings.vSyncCount == 0 &&
                Application.targetFrameRate == -1;
            if (!settled)
            {
                if (perf != PerfPhase.Warming) { StopHost("performance_changed"); return; }
                stableSince = -1;
                if (now - requestedAt > 3)
                {
                    if (sampleIndex > 0 && wantedWidth > originalWidth)
                        WarmScaled(4);
                    else StopHost("performance_display");
                }
                return;
            }
            if (timingEnabled) FrameTimingManager.CaptureFrameTimings();
            if (perf == PerfPhase.Warming)
            {
                if (stableSince < 0) stableSince = now;
                if (now - stableSince < 5) return;
                if (!referenceReady)
                {
                    referencePosition = perfCamera.transform.position;
                    referenceRotation = perfCamera.transform.rotation;
                    referenceFov = perfCamera.fieldOfView;
                    referenceReady = true;
                }
                sampleStart = sampleEnd = now;
                sampleFrame = Time.frameCount;
                if (TemporalPerformance) previousJitterIndex = perfLayer.temporalAntialiasing.sampleIndex;
                perf = PerfPhase.Sampling;
                return;
            }
            int elapsedFrames = Time.frameCount - sampleFrame;
            if (perf == PerfPhase.Sampling)
            {
                if (elapsedFrames != observed.Count + 1 || now <= sampleEnd)
                {
                    StopHost("performance_gap");
                    return;
                }
                observed.Add((now - sampleEnd) * 1000);
                if (TemporalPerformance)
                {
                    // This Update sees the projection used by the preceding rendered frame.
                    var taa = perfLayer.temporalAntialiasing;
                    var flags = DepthTextureMode.Depth | DepthTextureMode.MotionVectors;
                    if (wantedAA == AA.TemporalAntialiasing)
                    {
                        if (RuntimeUtilities.IsTemporalAntialiasingActive(perfLayer) &&
                            (perfLayer.cameraDepthFlags & perfCamera.depthTextureMode & flags) == flags &&
                            taa.jitter.sqrMagnitude > 0 && taa.sampleIndex == (previousJitterIndex + 1) % 8)
                            ++jitteredFrames;
                    }
                    else if (taa.sampleIndex != previousJitterIndex) ++jitteredFrames;
                    previousJitterIndex = taa.sampleIndex;
                }
                if (Application.isFocused) ++focusedFrames;
                sampleEnd = now;
                if (sampleEnd - sampleStart >= 30) perf = PerfPhase.Draining;
            }
            // Unity 2022.3 returns a frame four frames later. Keep the display
            // fixed until the last measured frame's result could have arrived.
            const int delay = 4;
            int measured = elapsedFrames - delay;
            if (timingEnabled && measured >= 0 && measured < observed.Count &&
                FrameTimingManager.GetLatestTimings(1, latest) == 1 && latest[0].frameStartTimestamp > latestStamp)
            {
                latestStamp = latest[0].frameStartTimestamp;
                timings.Add(latest[0]);
            }
            if (perf != PerfPhase.Draining || timingEnabled && measured < observed.Count - 1) return;
            EmitPerformance();
            if ((performanceMode == "matrix" && (sampleIndex == 0 || sampleIndex == 2)) ||
                (TemporalPerformance && sampleIndex == 0))
            {
                ++sampleIndex;
                WarmPerformance(wantedWidth, wantedHeight);
                return;
            }
            if ((sampleIndex == 0 && performanceMode == "compare") ||
                (sampleIndex == 1 && performanceMode == "matrix"))
            {
                ++sampleIndex;
                bool larger = originalWidth <= 1280 && originalHeight <= 720;
                WarmScaled(larger ? 2 : 4);
                return;
            }
            perf = PerfPhase.Restoring;
            requestedAt = Now;
            RestorePerformance();
        }

        static string TimingNumber(double n) => double.IsNaN(n) || double.IsInfinity(n) ? "null" : Number(n);

        void EmitPerformance()
        {
            // Format only after the timed interval. No per-frame log writes,
            // process timestamps, camera transforms, user names or identifiers.
            var data = new StringBuilder(PerformanceDisplay());
            if (TemporalPerformance) data.Append(PerformanceCamera()).Append($",\"jittered\":{jitteredFrames}");
            data.Append($",\"index\":{sampleIndex},\"timing_enabled\":{Bool(timingEnabled)}," +
                        $"\"aa\":{(int)perfLayer.antialiasingMode},\"travel\":{TimingNumber(maxTravel)}," +
                        $"\"turn\":{TimingNumber(maxAngle)},\"fov_delta\":{TimingNumber(maxFov)}," +
                        $"\"warmup_seconds\":{Number(sampleStart - stableSince)},\"start\":{Number(sampleStart)}," +
                        $"\"end\":{Number(sampleEnd)},\"focused_frames\":{focusedFrames},\"observed_ms\":[");
            for (int i = 0; i < observed.Count; ++i)
            {
                if (i != 0) data.Append(',');
                data.Append(Number(observed[i]));
            }
            data.Append("],\"timings_ms\":[");
            int synced = 0;
            for (int i = 0; i < timings.Count; ++i)
            {
                FrameTiming t = timings[i];
                if (t.syncInterval > 0) ++synced;
                if (i != 0) data.Append(',');
                data.Append($"[{TimingNumber(t.cpuFrameTime)},{TimingNumber(t.cpuMainThreadFrameTime)}," +
                            $"{TimingNumber(t.cpuMainThreadPresentWaitTime)},{TimingNumber(t.cpuRenderThreadFrameTime)}," +
                            $"{TimingNumber(t.gpuFrameTime)}]");
            }
            data.Append($"],\"sync_frames\":{synced}");
            Emit("performance_window", data.ToString());
        }
    }
}
