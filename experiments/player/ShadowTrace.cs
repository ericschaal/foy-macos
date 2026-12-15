// Optional readback of shadow selection data. Only runs in the isolated
// diagnostic, never attaches to the playable app or to another player.
using System;
using System.IO;
using System.Runtime.InteropServices;
using UnityEngine;
using UnityEngine.Rendering;

namespace FoyDiagnostics
{
    public sealed partial class StartupProbe
    {
        sealed class ShadowTrace : IDisposable
        {
            readonly Camera camera;
            readonly Light sun;
            readonly ComputeBuffer records;
            readonly int offset;
            readonly RenderTexture depth, mask;
            readonly CommandBuffer readDepth, readMask;
            readonly Material depthMaterial;
            readonly string[] matrices;
            readonly string folder;
            readonly FileStream masks;
            readonly byte[] pixels;
            bool disposed;
            int pending;
            public bool Done => pending == 0;
            public bool Failed { get; private set; }

            public ShadowTrace(Camera eye, string directory, int width, int height, int count)
            {
                camera = eye;
                folder = directory;
                sun = CloudsSettings.IsLoaded ? CloudsSettings.Sun : RenderSettings.sun;
                var lights = LightsStorage.Instance;
                if (!sun || !lights || lights.DirectionalLightsLength == 0 ||
                    !SystemInfo.SupportsRenderTextureFormat(RenderTextureFormat.R8) ||
                    !SystemInfo.SupportsRenderTextureFormat(RenderTextureFormat.RFloat))
                    throw new InvalidOperationException("No directional shadow trace support");
                var inputs = new DirectionalLightGPU[lights.DirectionalLightsLength];
                lights.DirectionalLightsBuffer.GetData(inputs, 0, 0, inputs.Length);
                records = lights.DirectionalShadowData;
                var index = Array.FindIndex(inputs, light => light.ShadowIndex >= 0);
                if (index < 0 || inputs[index].ShadowIndex >= records.count ||
                    records.stride != Marshal.SizeOf<ShadowRecord>())
                    throw new InvalidOperationException("No shadow record for the sun");
                offset = inputs[index].ShadowIndex * records.stride;
                matrices = new string[count];
                pixels = new byte[width * height];
                mask = new RenderTexture(width, height, 0, RenderTextureFormat.R8, RenderTextureReadWrite.Linear);
                readMask = new CommandBuffer { name = "Shadow mask readback" };
                try
                {
                    if (!mask.Create()) throw new InvalidOperationException("Mask allocation");
                    masks = new FileStream(Path.Combine(folder, "mask.r8"), FileMode.CreateNew);
                    // The game already exposes the raw depth copy for some cameras.
                    // A global texture name is not a command buffer temporary RT ID.
                    var copy = camera.GetComponent<CopyDepth>();
                    var existing = copy && copy.isActiveAndEnabled ? copy.GetDepth() : null;
                    if (existing && existing.IsCreated() && existing.width == width && existing.height == height &&
                        existing.format == RenderTextureFormat.RFloat)
                        depth = existing;
                    else
                    {
                        var shader = Shader.Find("Hidden/Islander/BlitDepth");
                        if (!shader || !shader.isSupported || (camera.depthTextureMode & DepthTextureMode.Depth) == 0)
                            throw new InvalidOperationException("No raw camera depth source");
                        depthMaterial = new Material(shader);
                        depth = new RenderTexture(width, height, 0, RenderTextureFormat.RFloat, RenderTextureReadWrite.Linear);
                        if (!depth.Create()) throw new InvalidOperationException("Depth allocation");
                        readDepth = new CommandBuffer { name = "Depth readback" };
                        readDepth.Blit((Texture)null, depth, depthMaterial, 0);
                        camera.AddCommandBuffer(CameraEvent.AfterForwardAlpha, readDepth);
                    }
                    // Unity takes a snapshot of the light's event list during culling.
                    // Attach beforehand and fill the same buffer for the main camera only.
                    sun.AddCommandBuffer(LightEvent.AfterScreenspaceMask, readMask);
                    Camera.onPreRender += BeforeCamera;
                }
                catch { Dispose(); throw; }
            }

            void BeforeCamera(Camera current)
            {
                readMask.Clear();
                if (current == camera) readMask.Blit(BuiltinRenderTextureType.CurrentActive, mask);
            }

            public void Request(int i)
            {
                var relative = Matrix4x4.TRS(camera.transform.position, camera.transform.rotation, Vector3.one);
                ++pending;
                AsyncGPUReadback.Request(records, records.stride, offset, result =>
                {
                    --pending;
                    if (disposed || result.hasError) { Failed = true; return; }
                    try
                    {
                        var data = result.GetData<ShadowRecord>()[0];
                        string Rows(Matrix4x4 src)
                        {
                            var m = src * relative;
                            if (!ValidMatrix(m)) throw new InvalidDataException();
                            return $"[{Components(m.GetRow(0))},{Components(m.GetRow(1))},{Components(m.GetRow(2))}]";
                        }
                        matrices[i] = $"[{Rows(data.first)},{Rows(data.second)},{Rows(data.third)},{Rows(data.fourth)}]";
                    }
                    catch (Exception) { Failed = true; }
                });
                ++pending;
                AsyncGPUReadback.Request(mask, 0, result =>
                {
                    --pending;
                    if (disposed || result.hasError) { Failed = true; return; }
                    try
                    {
                        result.GetData<byte>().CopyTo(pixels);
                        masks.Position = (long)i * pixels.Length;
                        masks.Write(pixels, 0, pixels.Length);
                    }
                    catch (Exception) { Failed = true; }
                });
                if (i != matrices.Length / 2) return;
                ++pending;
                AsyncGPUReadback.Request(depth, 0, result =>
                {
                    --pending;
                    if (disposed || result.hasError) { Failed = true; return; }
                    try
                    {
                        byte[] bytes = new byte[pixels.Length * 4];
                        result.GetData<byte>().CopyTo(bytes);
                        File.WriteAllBytes(Path.Combine(folder, "depth.f32"), bytes);
                    }
                    catch (Exception) { Failed = true; }
                });
            }

            public void Finish()
            {
                if (Failed || !Done || Array.Exists(matrices, row => row == null))
                    throw new InvalidDataException("Incomplete shadow geometry");
                string cameraInfo = FormattableString.Invariant(
                    $"\"near\":{camera.nearClipPlane:R},\"far\":{camera.farClipPlane:R},\"fov\":{camera.fieldOfView:R},\"aspect\":{camera.aspect:R}");
                File.WriteAllText(Path.Combine(folder, "shadow.json"), "{" + cameraInfo +
                    $",\"reversed\":{Bool(SystemInfo.usesReversedZBuffer)},\"depth_index\":{matrices.Length/2}," +
                    "\"matrices\":[" + string.Join(",\n", matrices) + "]}");
            }

            public void Dispose()
            {
                if (disposed) return;
                disposed = true;
                Camera.onPreRender -= BeforeCamera;
                if (sun) sun.RemoveCommandBuffer(LightEvent.AfterScreenspaceMask, readMask);
                if (camera && readDepth != null) camera.RemoveCommandBuffer(CameraEvent.AfterForwardAlpha, readDepth);
                masks?.Dispose();
                readDepth?.Release();
                readMask.Release();
                if (depthMaterial)
                {
                    if (depth) { depth.Release(); Destroy(depth); }
                    Destroy(depthMaterial);
                }
                mask.Release();
                Destroy(mask);
            }
        }
    }
}
