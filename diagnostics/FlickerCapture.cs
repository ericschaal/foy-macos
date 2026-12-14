// Capture the same camera at each of the game's three menu AA choices.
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
        const int SeriesFrames = 90;
        readonly bool flickerTest = Environment.GetEnvironmentVariable("FOY_PROBE_FLICKER") == "1";
        bool seriesStarted, seriesFinished, seriesFailed;
        AA? savedAA;

        void RestoreAntialiasing()
        {
            if (savedAA.HasValue)
            {
                Preferences.Antialiasing = savedAA.Value;
                savedAA = null;
            }
        }

        bool CheckFlicker()
        {
            if (!flickerTest || !reload) return true;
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
                foreach (var mode in new[] { AA.None, AA.FastApproximateAntialiasing,
                                             AA.SubpixelMorphologicalAntialiasing })
                {
                    if (stopping || hostStep != "world" || readySince == 0) yield break;
                    // The game's PostEffectsQualityController applies the normal public setting.
                    // No ApplySettings call, so the preference file stays unchanged.
                    Preferences.Antialiasing = mode;
                    yield return new WaitForSecondsRealtime(2);
                    if (stopping || !layer || !layer.isActiveAndEnabled || layer.antialiasingMode != mode)
                        yield break;
                    int w = Screen.width, h = Screen.height;
                    if (w != 1280 || h != 720) yield break;
                    string folder = Path.Combine(directory, "aa-" + (int)mode);
                    Directory.CreateDirectory(folder);
                    var target = new RenderTexture(w, h, 0, RenderTextureFormat.ARGB32);
                    int completed = 0;
                    float travel = 0, turn = 0;
                    double began = Now;
                    try
                    {
                        if (!target.Create()) yield break;
                        var bytes = new byte[checked(w * h * 4)];
                        using (var stream = new FileStream(Path.Combine(folder, "flicker.rgba"),
                                                           FileMode.CreateNew, FileAccess.Write, FileShare.None))
                        using (var records = new StreamWriter(Path.Combine(folder, "events.jsonl")))
                        {
                            var end = new WaitForEndOfFrame();
                            for (int i = 0; i < SeriesFrames; ++i)
                            {
                                yield return end;
                                if (seriesFailed || stopping || hostStep != "world" || readySince == 0 ||
                                    Screen.width != w || Screen.height != h || !camera || !layer ||
                                    layer.antialiasingMode != mode) yield break;
                                travel = Mathf.Max(travel, Vector3.Distance(start, camera.transform.position));
                                turn = Mathf.Max(turn, Quaternion.Angle(angle, camera.transform.rotation));
                                int index = i;
                                records.WriteLine($"{{\"event\":\"flicker_frame\",\"t\":{Number(Now)}," +
                                                  $"\"i\":{i},\"frame\":{Time.frameCount},\"width\":{w},\"height\":{h}}}");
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
                            }
                            double deadline = Now + 10;
                            while (completed < SeriesFrames && !seriesFailed && !stopping && Now < deadline)
                                yield return null;
                            if (seriesFailed || completed != SeriesFrames) yield break;
                        }
                    }
                    finally
                    {
                        target.Release();
                        Destroy(target);
                    }
                    Emit("flicker", $"\"aa\":{(int)mode},\"count\":{completed},\"seconds\":{Number(Now - began)}," +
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
