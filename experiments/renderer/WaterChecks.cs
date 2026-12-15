// Sample transparent ocean geometry against a known background in the lab.
using System;
using System.Collections;
using System.Collections.Generic;
using System.IO;
using Crest;
using UnityEngine;
using UnityEngine.Rendering;
using UnityEngine.Rendering.PostProcessing;

namespace Renderer
{
    public sealed partial class IslandView
    {
        int furthestGap;
        Texture2D coastPreview;
        RenderTexture waterTarget;

        // Keep the diagnostic clear color and the artificial wave patterns
        // off the interactive display. A fixed target also makes the number of
        // samples comparable when the Mac changes window or backing scale.
        void BeginWaterReadback()
        {
            coastPreview = ScreenCapture.CaptureScreenshotAsTexture();
            waterTarget = new RenderTexture(1280, 720, 24, RenderTextureFormat.ARGB32);
            if (!waterTarget.Create()) throw new InvalidOperationException("No ocean readback target");
            eye.targetTexture = waterTarget;
            eye.aspect = (float)waterTarget.width / waterTarget.height;
            Emit($"coverageWidth={waterTarget.width} coverageHeight={waterTarget.height} gapMask=top-left-msb");
        }

        void EndWaterReadback()
        {
            eye.targetTexture = null;
            waterTarget.Release();
            Destroy(waterTarget);
            Destroy(coastPreview);
        }

        void CheckCoverage(string key, int sample, OceanRenderer ocean)
        {
            int width = waterTarget.width, height = waterTarget.height;
            var frame = new Texture2D(width, height, TextureFormat.RGBA32, false);
            var previous = RenderTexture.active;
            try
            {
                RenderTexture.active = waterTarget;
                frame.ReadPixels(new Rect(0, 0, width, height), 0, 0, false);
            }
            finally { RenderTexture.active = previous; }
            var pixels = frame.GetPixels32();
            // Sky lies above the measured region. A fully uncovered pixel
            // retains the camera's distinctive clear color.
            int gaps = 0, outside = 0;
            int[] lod = new int[5];
            byte[] mask = null;
            int first = width, last = -1, water = 0;
            for (int y = height / 20; y < height * 89 / 100; ++y)
            for (int x = 1; x < width - 1; ++x)
            {
                var p = pixels[y * width + x];
                if (p.b > 48 && p.g > 48 && p.g > p.r) ++water;
                if (p.r < 247 || p.b < 247 || p.g > 5) continue;
                var ray = eye.ScreenPointToRay(new Vector3(x + .5f, y + .5f, 0));
                if (ray.direction.y >= 0) continue;
                var surface = ray.GetPoint((ocean.SeaLevel - ray.origin.y) / ray.direction.y);
                var distance = surface - ocean.Root.position;
                float radius = Mathf.Max(Mathf.Abs(distance.x), Mathf.Abs(distance.z)) / ocean.Scale;
                if (radius > 48) continue;
                ++gaps;
                first = Math.Min(x, first);
                last = Math.Max(x, last);
                // Include every tile boundary within the radius limit.
                if (Mathf.Abs(radius - 2) < .18f) ++lod[0];
                else if (Mathf.Abs(radius - 4) < .35f) ++lod[1];
                else if (Mathf.Abs(radius - 8) < .65f) ++lod[2];
                else if (Mathf.Abs(radius - 16) < 1.3f) ++lod[3];
                else if (Mathf.Abs(radius - 32) < 2.6f) ++lod[4];
                else ++outside;
                // Save only the post-ray-test coverage bits. GetPixels32 uses
                // a bottom-left origin. Match the PNG's top-left row order.
                if (mask == null) mask = new byte[(width * height + 7) / 8];
                int bit = (height - 1 - y) * width + x;
                mask[bit >> 3] |= (byte)(0x80 >> (bit & 7));
            }
            if (mask != null) File.WriteAllBytes(Path.Combine(directory, $"gaps-{key}-{sample}.bin"), mask);
            Emit($"case={key} sample={sample} gaps={gaps} extent={Math.Max(0, last-first+1)} lod0={lod[0]} lod1={lod[1]} lod2={lod[2]} lod3={lod[3]} lod4={lod[4]} other={outside} water={water} scale={ocean.Scale} alpha={ocean.ViewerAltitudeLevelAlpha:F3}");
            if (water < width * height / 10) Debug.LogError("Insufficient ocean coverage in readback");
            if (sample == 0 || gaps > furthestGap)
            {
                var file = Path.Combine(directory, $"ocean-{key}-{(sample == 0 ? "first" : "worst")}.png");
                File.WriteAllBytes(file, ImageConversion.EncodeToPNG(frame));
            }
            furthestGap = Math.Max(furthestGap, gaps);
            Destroy(frame);
        }

        IEnumerator TestDisplacement(OceanRenderer ocean, string label,
                                     Func<int, int, int, float> height, FilterMode mode = FilterMode.Bilinear)
        {
            // Isolate geometry, LOD selection and interpolation with known
            // shader inputs for the camera's transparent pass only.
            int size = ocean._lodDataAnimWaves.DataTexture.width;
            var array = new Texture2DArray(size,size,ocean.CurrentLodCount,TextureFormat.RGBAHalf,false,true);
            array.wrapMode = TextureWrapMode.Clamp;
            array.filterMode = mode;
            var pixels = new Color[size*size];
            for (int i = 0; i < ocean.CurrentLodCount; ++i)
            {
                for (int k = 0; k < pixels.Length; ++k)
                    pixels[k] = new Color(0, height(i, k % size, k / size), 0, 0);
                array.SetPixels(pixels, i, 0);
            }
            array.Apply(false,true);
            int waves = Shader.PropertyToID("_LD_TexArray_AnimatedWaves");
            var before = new CommandBuffer { name = "Ocean validation input" };
            var after = new CommandBuffer { name = "Restore simulated data" };
            before.SetGlobalTexture(waves, array);
            after.SetGlobalTexture(waves, ocean._lodDataAnimWaves.DataTexture);
            eye.AddCommandBuffer(CameraEvent.BeforeForwardAlpha, before);
            eye.AddCommandBuffer(CameraEvent.AfterForwardAlpha, after);
            try
            {
                yield return null;
                yield return new WaitForEndOfFrame();
                CheckCoverage(label, 0, ocean);
            }
            finally
            {
                eye.RemoveCommandBuffer(CameraEvent.BeforeForwardAlpha, before);
                eye.RemoveCommandBuffer(CameraEvent.AfterForwardAlpha, after);
                before.Release();
                after.Release();
                Destroy(array);
            }
        }

        IEnumerator CheckFiltering(OceanRenderer ocean, string label)
        {
            // Adjacent tiles slightly overlap to avoid raster precision cracks.
            // Their edge vertices straddle texel boundaries in the displacement map.
            // The shader's own sampler must interpolate regardless of the texture
            // object's default filter. Alternate signs to exercise both edges.
            foreach (var mode in new[] { FilterMode.Point, FilterMode.Bilinear })
            foreach (int sign in new[] { -1, 1 })
            {
                string key = label + "-" + mode + "-" + (sign < 0 ? "neg" : "pos");
                yield return TestDisplacement(ocean, key + "-x",
                    (i, x, z) => (x % 2 == 0 ? .25f : -.25f) * sign, mode);
                yield return TestDisplacement(ocean, key + "-z",
                    (i, x, z) => (z % 2 == 0 ? .25f : -.25f) * sign, mode);
            }
        }

        IEnumerator CheckWater()
        {
            var ocean = OceanRenderer.Instance;
            var camera = eye.transform;
            var location = new Vector3(-187.38f, 82.4f, -1547.28f);
            camera.SetPositionAndRotation(location, Quaternion.Euler(27, 85.5f, 0));
            yield return new WaitForSecondsRealtime(4);
            var properties = new MaterialPropertyBlock();
            var slices = new SortedDictionary<int, int>();
            int layers = 0;
            foreach (var tile in ocean.Tiles)
            {
                tile.Rend.GetPropertyBlock(properties);
                int slice = properties.GetInt("_LD_SliceIndex");
                layers |= 1 << tile.gameObject.layer;
                slices.TryGetValue(slice, out var n);
                slices[slice] = n + 1;
            }
            Emit($"oceanScale={ocean.Scale} lod={ocean.CurrentLodCount} altitude={ocean.ViewerAltitudeLevelAlpha} layers={layers} queue={ocean.OceanMaterial.renderQueue} mask={eye.cullingMask}");
            if (layers == 0 || slices.Count != ocean.CurrentLodCount)
            {
                Debug.LogError("Incomplete ocean geometry. Run with a graphics window.");
                yield break;
            }
            foreach (var slice in slices) Emit($"slice={slice.Key} tiles={slice.Value}");
            Vector3[] angles = { new Vector3(27,85.5f,0), new Vector3(33,90f,0), new Vector3(52,180f,0) };
            foreach (var angle in angles)
            {
                camera.rotation = Quaternion.Euler(angle);
                yield return new WaitForSecondsRealtime(.8f);
                yield return new WaitForEndOfFrame();
                Capture($"shore-{(int)angle.y}");
            }
            camera.rotation = Quaternion.Euler(angles[0]);
            yield return new WaitForSecondsRealtime(.5f);
            yield return new WaitForEndOfFrame();
            BeginWaterReadback();
            eye.GetComponent<PostProcessLayer>().enabled = false;
            // A clear-color pixel in a fully ocean-covered region is an
            // uncovered fragment. The gameplay and viewer cameras never use
            // this mode. The water material and mesh are unchanged.
            eye.cullingMask = layers;
            eye.useOcclusionCulling = false;
            eye.clearFlags = CameraClearFlags.SolidColor;
            eye.backgroundColor = Color.magenta;
            yield return new WaitForSecondsRealtime(.5f);
            Emit($"fadeStart={Shader.GetGlobalFloat("_CrestLodAlphaBlackPointFade")} fadeWidth={Shader.GetGlobalFloat("_CrestLodAlphaBlackPointWhitePointFade")} center={ocean.Root.position.x},{ocean.Root.position.z}");
            Emit($"waveResolution={ocean._lodDataAnimWaves.DataTexture.width}");
            yield return TestDisplacement(ocean, "flat", (i, x, z) => 0);
            yield return TestDisplacement(ocean, "ramp", (i, x, z) => i*2);
            for (int j = 0; j < ocean.CurrentLodCount; ++j)
                yield return TestDisplacement(ocean, $"pulse-{j}", (i, x, z) => i == j ? 4 : 0);
            yield return CheckFiltering(ocean, "aligned");
            var tests = new[] {
                location, new Vector3(-190.25f,88.9f,-1532.9f), new Vector3(-208.8f,86.2f,-1516.75f),
                new Vector3(-206.125f,99.36f,-1542.79f), new Vector3(-191.92f,73.64f,-1512.06f),
                new Vector3(-50.87f,75.99f,-1513.14f), new Vector3(-391.225f,57.23f,-1602.94f),
                new Vector3(-751.63f,64.68f,-1554.63f), new Vector3(-174.47f,121.6f,-1539.47f),
            };
            for (int j = 0; j < tests.Length; ++j)
            {
                camera.position = tests[j];
                camera.rotation = Quaternion.Euler(28,78.5f,0);
                yield return new WaitForSecondsRealtime(.55f);
                if (j == 5) yield return CheckFiltering(ocean, "offset");
                furthestGap = 0;
                for (int i = 0; i < 12; ++i)
                {
                    yield return new WaitForSecondsRealtime(.15f);
                    yield return new WaitForEndOfFrame();
                    CheckCoverage($"position-{j}", i, ocean);
                }
            }
            EndWaterReadback();
            Emit($"finished=true errors={errors} warnings={warnings}");
        }
    }
}
