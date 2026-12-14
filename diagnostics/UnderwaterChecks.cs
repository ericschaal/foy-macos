// Private diagnostic world only. Inspect the game's own camera and Crest
// renderer in air, below the surface and again after returning to shore.
using System;
using System.Collections;
using System.IO;
using UnityEngine;
using UnityEngine.Rendering;
using Crest;

namespace FoyDiagnostics
{
    public sealed partial class StartupProbe
    {
        readonly bool waterTest = Environment.GetEnvironmentVariable("FOY_PROBE_UNDERWATER") == "1";
        bool waterStarted, waterFinished, waterFailed;
        bool CheckDive()
        {
            if (!waterTest || !hostTest || !reload) return true;
            if (waterFailed) { StopHost("water_capture"); return false; }
            if (!waterStarted && Now - readySince >= 5)
            {
                waterStarted = true;
                StartCoroutine(ObserveDive());
            }
            return waterFinished;
        }

        static bool SelectWater(Vector3 shore, float sea, out Vector3 water, out float bottom)
        {
            // Search rings for nearby water with room to look at the seabed.
            water = Vector3.zero;
            bottom = 0f;
            float best = float.MaxValue;
            for (float r = 18; r <= 140; r += 6)
            {
                for (int i = 0; i < 32; ++i)
                {
                    Vector3 p = shore + Quaternion.Euler(0, i * 11.25f, 0) * Vector3.forward * r;
                    p.y = sea;
                    if (!Physics.Raycast(p + Vector3.up * 18, Vector3.down, out var hit, 70,
                                         Physics.DefaultRaycastLayers, QueryTriggerInteraction.Ignore)) continue;
                    float depth = sea - hit.point.y;
                    if (depth < 12f || depth > 42f ||
                        Physics.CheckCapsule(p - Vector3.up * 10, p - Vector3.up, 1.5f,
                                             Physics.DefaultRaycastLayers, QueryTriggerInteraction.Ignore)) continue;
                    float score = Mathf.Abs(depth - 17f) + r * .05f;
                    if (score < best) { best = score; water = p; bottom = depth; }
                }
            }
            return best < float.MaxValue;
        }

        static string Density(Vector3 value) =>
            $"[{Stamp(value.x)},{Stamp(value.y)},{Stamp(value.z)}]";

        void ObserveUnderwater(string phase, Camera camera, OceanRenderer ocean)
        {
            var u = camera.GetComponent<UnderwaterRenderer>();
            var effect = Shader.Find("Hidden/Crest/Underwater/Underwater Effect");
            var mask = Shader.Find("Hidden/Crest/Underwater/Ocean Mask");
            var surface = ocean.OceanMaterial;
            var raw = surface ? (Vector3)surface.GetVector("_DepthFogDensity") : Vector3.zero;
            var fog = ocean.UnderwaterDepthFogDensity;
            var view = camera.transform;
            Material material = null;
            if (u && u.IsActive && u == UnderwaterRenderer.Instance)
            {
                var wrapper = typeof(UnderwaterRenderer).GetField("_underwaterEffectMaterial", CrestFlags)?.GetValue(u);
                if (wrapper != null)
                    material = (wrapper.GetType().GetField("material", CrestFlags)?.GetValue(wrapper) ??
                                wrapper.GetType().GetProperty("material", CrestFlags)?.GetValue(wrapper)) as Material;
            }
            int masks = 0, passes = 0;
            foreach (var b in camera.GetCommandBuffers(CameraEvent.BeforeImageEffectsOpaque))
                if (b.name.Contains("Ocean Mask") && b.sizeInBytes > 0) ++masks;
            foreach (var b in camera.GetCommandBuffers(CameraEvent.AfterForwardAlpha))
                if (b.name.Contains("Underwater") && b.sizeInBytes > 0) ++passes;
            var mt = Shader.GetGlobalTexture("_CrestOceanMaskTexture");
            var dt = Shader.GetGlobalTexture("_CrestOceanMaskDepthTexture");
            var player = Game.PlayerController.Instance;
            var lighting = camera.GetComponent<VolumetricLighting>();
            Emit("dive", $"\"phase\":\"{phase}\",\"underwater\":{Bool(player.IsUnderWater)}," +
                $"\"camera\":{Bool(ocean.ViewCamera == camera)},\"y\":{Stamp(view.position.y - ocean.SeaLevel)}," +
                $"\"height\":{Stamp(ocean.ViewerHeightAboveWater)},\"attached\":{Bool(u && u.isActiveAndEnabled)}," +
                $"\"active\":{Bool(u && u.IsActive && u == UnderwaterRenderer.Instance)}," +
                $"\"factor\":{Stamp(u ? u.DepthFogDensityFactor : -1f)},\"density\":{Density(fog)},\"source\":{Density(raw)}," +
                $"\"effect_shader\":{Bool(effect && effect.isSupported)},\"mask_shader\":{Bool(mask && mask.isSupported)}," +
                $"\"material\":{Bool(material && material.shader == effect)}," +
                $"\"full_screen\":{Bool(material && material.IsKeywordEnabled("_FULL_SCREEN_EFFECT"))}," +
                $"\"effect_density\":{Density(material && material.HasVector("_DepthFogDensity") ? (Vector3)material.GetVector("_DepthFogDensity") : Vector3.zero)}," +
                $"\"passes\":{passes},\"masks\":{masks},\"mask_width\":{(mt ? mt.width : 0)}," +
                $"\"volume\":{Bool(lighting && lighting.isActiveAndEnabled)}," +
                $"\"hdr\":{Bool(camera.allowHDR)},\"msaa\":{Bool(camera.allowMSAA)},\"samples\":{QualitySettings.antiAliasing}," +
                $"\"depth_width\":{(dt ? dt.width : 0)},\"width\":{camera.pixelWidth},\"height_px\":{camera.pixelHeight}");
        }

        sealed class DiveFrame : IDisposable
        {
            readonly Camera camera;
            readonly RenderTexture before, after, opaque, filtered;
            readonly CommandBuffer readBefore, readOpaque, readFiltered;
            CommandBuffer readAfter;

            public DiveFrame(Camera eye)
            {
                camera = eye;
                before = new RenderTexture(eye.pixelWidth, eye.pixelHeight, 0, RenderTextureFormat.ARGBHalf, RenderTextureReadWrite.Linear);
                after = new RenderTexture(before.descriptor);
                opaque = new RenderTexture(before.descriptor);
                filtered = new RenderTexture(before.descriptor);
                try
                {
                    if (!before.Create() || !after.Create() || !opaque.Create() || !filtered.Create()) throw new InvalidOperationException();
                    // Attach while the eye is above Crest's activation threshold.
                    // On crossing it, Crest appends the underwater pass.
                    readOpaque = Observe(CameraEvent.BeforeImageEffectsOpaque, opaque, "Opaque");
                    readFiltered = Observe(CameraEvent.AfterImageEffectsOpaque, filtered, "Filtered");
                    readBefore = Observe(CameraEvent.AfterForwardAlpha, before, "Before");
                }
                catch { Dispose(); throw; }
            }

            CommandBuffer Observe(CameraEvent step, RenderTexture target, string label)
            {
                var b = new CommandBuffer { name = "Water readback " + label };
                b.Blit(BuiltinRenderTextureType.CameraTarget, target);
                b.SetRenderTarget(BuiltinRenderTextureType.CameraTarget);
                camera.AddCommandBuffer(step, b);
                return b;
            }

            public void BeginReadback() => readAfter = Observe(CameraEvent.AfterForwardAlpha, after, "After");

            public void EndReadback()
            {
                if (camera && readAfter != null) camera.RemoveCommandBuffer(CameraEvent.AfterForwardAlpha, readAfter);
                readAfter?.Release();
                readAfter = null;
            }

            public bool SpansPass()
            {
                var order = camera.GetCommandBuffers(CameraEvent.AfterForwardAlpha);
                int start = Array.FindIndex(order, b => b.name == readBefore.name);
                int effect = Array.FindIndex(order, b => b.name == "Underwater Pass");
                return start >= 0 && start < effect && effect < Array.FindIndex(order, b => b.name == readAfter.name);
            }

            public void Dispose()
            {
                EndReadback();
                if (camera && readBefore != null) camera.RemoveCommandBuffer(CameraEvent.AfterForwardAlpha, readBefore);
                if (camera && readOpaque != null) camera.RemoveCommandBuffer(CameraEvent.BeforeImageEffectsOpaque, readOpaque);
                if (camera && readFiltered != null) camera.RemoveCommandBuffer(CameraEvent.AfterImageEffectsOpaque, readFiltered);
                readBefore?.Release();
                readOpaque?.Release();
                readFiltered?.Release();
                if (opaque) { opaque.Release(); Destroy(opaque); }
                if (filtered) { filtered.Release(); Destroy(filtered); }
                if (before) { before.Release(); Destroy(before); }
                if (after) { after.Release(); Destroy(after); }
            }

            static void SaveColor(string name, RenderTexture target)
            {
                var prior = RenderTexture.active;
                Texture2D copy = null;
                try
                {
                    RenderTexture.active = target;
                    copy = new Texture2D(target.width, target.height, TextureFormat.RGBAHalf, false, true);
                    copy.ReadPixels(new Rect(0, 0, target.width, target.height), 0, 0, false);
                    File.WriteAllBytes(Path.Combine(directory, name + ".rgba16f"), copy.GetRawTextureData());
                }
                finally
                {
                    RenderTexture.active = prior;
                    if (copy) Destroy(copy);
                }
            }

            public void Record(string phase)
            {
                SaveColor(phase + "-opaque", opaque);
                SaveColor(phase + "-filtered", filtered);
                SaveColor(phase + "-before", before);
                SaveColor(phase + "-after", after);
            }
        }

        static void SaveDiveView(string phase)
        {
            var image = ScreenCapture.CaptureScreenshotAsTexture();
            try { File.WriteAllBytes(Path.Combine(directory, phase + ".png"), ImageConversion.EncodeToPNG(image)); }
            finally { if (image) Destroy(image); }
        }

        IEnumerator ObserveDive()
        {
            var player = Game.PlayerController.Instance;
            var camera = player.MainCamera;
            var ocean = OceanRenderer.Instance;
            if (!ocean || !camera || camera.transform == player.transform ||
                !SelectWater(player.Position, ocean.SeaLevel, out var site, out float bottom))
            {
                Emit("probe_error", "\"stage\":\"water_site\"");
                waterFailed = true;
                yield break;
            }

            // Only move the test camera. Leave the character on shore so that
            // tutorial, swimming and oxygen state do not interrupt the capture.
            var home = camera.transform.localPosition;
            var angle = camera.transform.localRotation;
            var toward = player.Position - site;
            toward.y = 0;
            float yaw = Quaternion.LookRotation(toward).eulerAngles.y;
            var end = new WaitForEndOfFrame();
            bool dive = false;
            Vector3 position = default;
            Quaternion look = default;
            void Place(Camera eye)
            {
                if (dive && eye && eye == camera)
                    eye.transform.SetPositionAndRotation(position, look);
            }
            void Return()
            {
                dive = false;
                if (!camera) return;
                camera.transform.localPosition = home;
                camera.transform.localRotation = angle;
            }
            var lighting = camera.GetComponent<VolumetricLighting>();
            bool useLighting = lighting && lighting.enabled;
            Camera.onPreCull += Place;
            try
            {
                DiveFrame frame = null;
                try
                {
                    foreach (string phase in new[] { "untouched", "air", "shallow", "deep", "seabed", "volume-off", "repeat", "up", "return" })
                    {
                        if (lighting) lighting.enabled = useLighting && phase != "volume-off";
                        if (phase == "return" || phase == "air") Return();
                        else
                        {
                            dive = true;
                            // Keep the paired views close enough to resolve the
                            // bottom even on a cloudy day with strong natural fog.
                            bool floor = phase is "seabed" or "untouched" or "volume-off" or "repeat";
                            float depth = floor ? bottom - 3f : phase == "shallow" ? .75f : 5f;
                            position = site - Vector3.up * depth;
                            look = Quaternion.Euler(floor ? 43 : phase == "up" ? -32 : 0, yaw, 0);
                        }
                        double until = Now + 1.4;
                        do
                        {
                            if (stopping || hostStep != "world" || readySince == 0 || !player || !camera || !ocean)
                                yield break;
                            Place(camera);
                            yield return null;
                        } while (Now < until);
                        Place(camera);
                        yield return end;
                        SaveDiveView(phase);
                        if (phase == "untouched") continue;
                        if (phase == "air") frame = new DiveFrame(camera);
                        frame.BeginReadback();
                        yield return null;
                        Place(camera);
                        yield return end;
                        if (stopping || hostStep != "world" || readySince == 0 || !player || !camera || !ocean) yield break;
                        ObserveUnderwater(phase, camera, ocean);
                        Emit("water_pass", $"\"phase\":\"{phase}\",\"spans\":{Bool(frame.SpansPass())}");
                        frame.Record(phase);
                        frame.EndReadback();
                    }
                }
                finally { frame?.Dispose(); }
                waterFinished = true;
            }
            finally
            {
                Camera.onPreCull -= Place;
                if (lighting) lighting.enabled = useLighting;
                Return();
                if (!waterFinished) waterFailed = true;
            }
        }
    }
}
