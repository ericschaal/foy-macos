// Compare the game menu's AA choices, or compare FXAA with Unity temporal AA.
// Only the isolated reload test can start this sequence.
using System;
using System.Collections;
using System.IO;
using UnityEngine;
using UnityEngine.Rendering;
using UnityEngine.Rendering.PostProcessing;
using AA = UnityEngine.Rendering.PostProcessing.PostProcessLayer.Antialiasing;
using Preferences = Game.GraphicsSettings;

namespace FoyDiagnostics
{
    public sealed partial class StartupProbe
    {
        readonly bool flickerTest = Environment.GetEnvironmentVariable("FOY_PROBE_FLICKER") == "1";
        readonly bool temporalTest = Environment.GetEnvironmentVariable("FOY_PROBE_TEMPORAL") == "1";
        readonly bool lightingTest = Environment.GetEnvironmentVariable("FOY_PROBE_LIGHTING") == "1";
        readonly bool shadowTest = Environment.GetEnvironmentVariable("FOY_PROBE_LIGHTING") is "shadows" or "trace";
        readonly bool traceShadows = Environment.GetEnvironmentVariable("FOY_PROBE_LIGHTING") == "trace";
        bool seriesStarted, seriesFinished, seriesFailed;
        AA? savedAA;
        LightingCapture lighting;

        void RestoreAntialiasing()
        {
            if (lighting != null)
            {
                lighting.Restore();
                lighting = null;
            }
            if (savedAA.HasValue)
            {
                Preferences.Antialiasing = savedAA.Value;
                savedAA = null;
            }
        }

        bool CheckFlicker()
        {
            if ((!flickerTest && !temporalTest && !lightingTest && !shadowTest) || !reload) return true;
            if (seriesFailed) { StopHost("flicker_capture"); return false; }
            if (!seriesStarted && Now - readySince >= 5)
            {
                seriesStarted = true;
                savedAA = Preferences.Antialiasing;
                StartCoroutine(CaptureModes());
            }
            return seriesFinished;
        }

        IEnumerator CaptureModes()
        {
            var camera = Game.PlayerController.Instance.MainCamera;
            var layer = camera.GetComponent<PostProcessLayer>();
            try
            {
                if (!layer || !layer.isActiveAndEnabled || !SystemInfo.supportsAsyncGPUReadback)
                    yield break;
                var start = camera.transform.position;
                var angle = camera.transform.rotation;
                if (lightingTest || shadowTest) lighting = new LightingCapture(camera, shadowTest, traceShadows);
                AA[] modes;
                if (lighting != null)
                    modes = new[] { temporalTest ? AA.TemporalAntialiasing : AA.FastApproximateAntialiasing };
                else if (temporalTest)
                    modes = new[] { AA.FastApproximateAntialiasing, AA.TemporalAntialiasing };
                else
                    modes = new[] { AA.None, AA.FastApproximateAntialiasing, AA.SubpixelMorphologicalAntialiasing };
                if (temporalTest)
                {
                    var shader = Shader.Find("Hidden/PostProcessing/TemporalAntialiasing");
                    bool supported = layer.temporalAntialiasing.IsSupported();
                    Emit("temporal", $"\"supported\":{Bool(supported)},\"motion_vectors\":{Bool(SystemInfo.supportsMotionVectors)}," +
                         $"\"targets\":{SystemInfo.supportedRenderTargetCount},\"passes\":{(shader ? shader.passCount : 0)}," +
                         $"\"shader\":{Bool(shader && shader.isSupported)}");
                    if (!supported) yield break;
                }
                foreach (var mode in modes)
                for (int pass = 0; pass < (lighting?.Cases.Length ?? (temporalTest ? 2 : 1)); ++pass)
                {
                    bool pan = lighting == null && temporalTest && pass == 1;
                    int frameCount = lighting == null && temporalTest && !pan ? 120 : 90;
                    if (stopping || hostStep != "world" || readySince == 0) yield break;
                    // The game's PostEffectsQualityController applies the normal public setting.
                    // No ApplySettings call, so the preference file stays unchanged.
                    Preferences.Antialiasing = mode;
                    if (mode == AA.TemporalAntialiasing) layer.ResetHistory();
                    lighting?.Apply(pass);
                    yield return new WaitForSecondsRealtime(2);
                    if (stopping || !layer || !layer.isActiveAndEnabled || layer.antialiasingMode != mode)
                        yield break;
                    int w = Screen.width, h = Screen.height;
                    if (!(w == 1280 && h == 720) && !(temporalTest && w == 1920 && h == 1080)) yield break;
                    string folder = Path.Combine(directory, lighting != null ? lighting.Cases[pass]
                        : (pan ? "pan-" : "aa-") + (int)mode);
                    string settings = lighting?.State(pass) ?? "";
                    Directory.CreateDirectory(folder);
                    var target = new RenderTexture(w, h, 0, RenderTextureFormat.ARGB32);
                    int completed = 0, jittered = 0, previousIndex = -1;
                    float travel = 0, turn = 0;
                    double began = Now;
                    try
                    {
                        if (!target.Create()) yield break;
                        var bytes = new byte[checked(w * h * 4)];
                        using (var trace = traceShadows ? new ShadowTrace(camera, folder, w, h, frameCount) : null)
                        using (var stream = new FileStream(Path.Combine(folder, "flicker.rgba"),
                                                           FileMode.CreateNew, FileAccess.Write, FileShare.None))
                        using (var records = new StreamWriter(Path.Combine(folder, "events.jsonl")))
                        {
                            var end = new WaitForEndOfFrame();
                            for (int i = 0; i < frameCount; ++i)
                            {
                                yield return end;
                                if (seriesFailed || stopping || hostStep != "world" || readySince == 0 ||
                                    Screen.width != w || Screen.height != h || !camera || !layer ||
                                    layer.antialiasingMode != mode) yield break;
                                travel = Mathf.Max(travel, Vector3.Distance(start, camera.transform.position));
                                turn = Mathf.Max(turn, Quaternion.Angle(angle, camera.transform.rotation));
                                if (mode == AA.TemporalAntialiasing)
                                {
                                    var taa = layer.temporalAntialiasing;
                                    var flags = DepthTextureMode.Depth | DepthTextureMode.MotionVectors;
                                    if (RuntimeUtilities.IsTemporalAntialiasingActive(layer) &&
                                        (layer.cameraDepthFlags & flags) == flags && taa.jitter.sqrMagnitude > 0 &&
                                        (previousIndex < 0 || taa.sampleIndex == (previousIndex + 1) % 8)) ++jittered;
                                    previousIndex = taa.sampleIndex;
                                }
                                float yaw = Mathf.DeltaAngle(angle.eulerAngles.y, camera.transform.eulerAngles.y);
                                string sun = "";
                                if (shadowTest && CloudsSettings.IsLoaded && CloudsSettings.Sun)
                                {
                                    var direction = CloudsSettings.Sun.transform.forward;
                                    sun = FormattableString.Invariant($"\"sun\":[{direction.x:R},{direction.y:R},{direction.z:R}],");
                                }
                                int index = i;
                                trace?.Request(i);
                                records.WriteLine($"{{\"event\":\"flicker_frame\",\"t\":{Number(Now)}," +
                                                  $"\"i\":{i},\"frame\":{Time.frameCount},\"yaw\":{Number(yaw)}," +
                                                  $"{sun}\"width\":{w},\"height\":{h}}}");
                                ScreenCapture.CaptureScreenshotIntoRenderTexture(target);
                                AsyncGPUReadback.Request(target, 0, TextureFormat.RGBA32, request =>
                                {
                                    if (stopping || seriesFailed) return;
                                    if (request.hasError) { seriesFailed = true; return; }
                                    try
                                    {
                                        request.GetData<byte>().CopyTo(bytes);
                                        stream.Position = (long)index * bytes.Length;
                                        stream.Write(bytes, 0, bytes.Length);
                                        ++completed;
                                    }
                                    catch (Exception) { seriesFailed = true; }
                                });
                                // Smooth pan, hold, then apply one return input to measure history trails.
                                if (pan && i >= 12 && i < 30 && !SendLook(.4f)) yield break;
                                if (pan && i == 54 && !SendLook(-7.2f)) yield break;
                            }
                            double deadline = Now + 10;
                            while ((completed < frameCount || trace?.Done == false) && !seriesFailed && !stopping && Now < deadline)
                                yield return null;
                            if (seriesFailed || completed != frameCount || trace?.Done == false || trace?.Failed == true)
                                yield break;
                            trace?.Finish();
                        }
                    }
                    finally
                    {
                        target.Release();
                        Destroy(target);
                    }
                    if (lighting != null && settings != lighting.State(pass)) yield break;
                    if (shadowTest) ObserveCascades(lighting.Cases[pass], camera);
                    Emit(traceShadows ? "shadow_trace" : shadowTest ? "shadow_study" : lightingTest ? "lighting" :
                         pan ? "pan" : "flicker", settings +
                         $"\"aa\":{(int)mode},\"count\":{completed},\"seconds\":{Number(Now - began)}," +
                         $"\"jittered\":{jittered},\"return_angle\":{Number(Quaternion.Angle(angle, camera.transform.rotation))}," +
                         $"\"travel\":{Number(travel)},\"turn\":{Number(turn)}," +
                         $"\"mip_limit\":{QualitySettings.globalTextureMipmapLimit},\"width\":{w},\"height\":{h}");
                }
                seriesFinished = true;
            }
            finally
            {
                seriesFailed |= !seriesFinished;
                RestoreAntialiasing();
            }
        }
    }
}
