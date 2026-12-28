// Graphics-only fixture. The camera advances by sample index, independent of input and physics.
using System;
using System.Collections;
using System.IO;
using System.Runtime.InteropServices;
using Unity.Profiling;
using UnityEngine;
using UnityEngine.Rendering;
using UnityEngine.Rendering.PostProcessing;

namespace Renderer
{
    [DefaultExecutionOrder(500)]
    public sealed class PacingLab : MonoBehaviour
    {
        [DllImport("PacingWindow")] static extern void BeginPacingWindow(string path, int capture);
        [DllImport("PacingWindow")] static extern IntPtr PacingQueueEvent();
        [DllImport("PacingWindow")] static extern int PacingWindowState();
        [DllImport("PacingWindow")] static extern int PacingWindowVisible();
        [DllImport("PacingWindow")] static extern void EndPacingWindow();

        const int Warm = 90;
        const int Cells = 32;
        struct Sample
        {
            public int frame, input, output;
            public double time;
            public float z;
            public long draws, passes;
        }

        Sample[] samples;
        int index = -Warm, pending, marker = -1;
        Texture2D strip;
        readonly Color32[] pixels = new Color32[Cells];
        ProfilerRecorder draws, passes;

        public static void Boot()
        {
            try
            {
                if (Application.identifier != "local.foy.render-pacing" ||
                    Application.productName != "PacingLab" || Application.isBatchMode ||
                    SystemInfo.graphicsDeviceType != GraphicsDeviceType.Metal || !SystemInfo.supportsAsyncGPUReadback)
                    throw new InvalidOperationException("Expected the standalone Metal pacing lab");
                var go = new GameObject("Pacing camera");
                go.SetActive(false);
                go.tag = "MainCamera";
                DontDestroyOnLoad(go);
                var eye = go.AddComponent<Camera>();
                eye.fieldOfView = 90;
                eye.allowHDR = true;
                eye.allowMSAA = false;
                eye.renderingPath = RenderingPath.Forward;
                eye.clearFlags = CameraClearFlags.SolidColor;
                eye.backgroundColor = new Color(.32f,.58f,.78f);
                var layer = go.AddComponent<PostProcessLayer>();
                layer.Init(Load<PostProcessResources>("post"));
                layer.volumeTrigger = go.transform;
                layer.volumeLayer = 0;
                layer.finalBlitToCameraTarget = false;
                layer.antialiasingMode = PostProcessLayer.Antialiasing.SubpixelMorphologicalAntialiasing;
                go.AddComponent<PacingLab>();
                go.SetActive(true);
            }
            catch (Exception ex) { Debug.LogException(ex); Application.Quit(2); }
        }

        static T Load<T>(string key) where T : UnityEngine.Object =>
            Resources.Load<T>("pacing/" + key) ?? throw new InvalidDataException("Missing " + key);

        static void Build(bool uniform, int floors)
        {
            var sun = new GameObject("Sun").AddComponent<Light>();
            sun.type = LightType.Directional;
            sun.shadows = LightShadows.Soft;
            sun.transform.rotation = Quaternion.Euler(53, 26, 0);
            RenderSettings.sun = sun;
            RenderSettings.ambientMode = AmbientMode.Flat;
            RenderSettings.ambientLight = Color.gray;
            var wood = Load<Material>("wall/2");
            int pieces = 0, slots = 0, storey = 0;
            void Place(string name, float x, float y, float z, float yaw = 0)
            {
                var obj = new GameObject(name);
                obj.transform.SetPositionAndRotation(new Vector3(x,y+4*storey,z), Quaternion.Euler(-90, yaw, 0));
                var mesh = Load<Mesh>(name);
                obj.AddComponent<MeshFilter>().sharedMesh = mesh;
                var mats = new Material[mesh.subMeshCount];
                for (int i = 0; i < mats.Length; i++)
                {
                    mats[i] = uniform ? wood : Load<Material>(name + "/" + i);
                    if (!mats[i].shader.isSupported || mats[i].shader.name.Contains("ErrorShader"))
                        throw new InvalidDataException("Unsupported " + mats[i].name);
                }
                obj.AddComponent<MeshRenderer>().sharedMaterials = mats;
                pieces++;
                slots += mats.Length;
            }
            for (; storey < floors; ++storey)
            for (int row = 0; row < 7; ++row)
            {
                float z = 4 * row;
                for (int column = -2; column <= 2; column++)
                {
                    float x = 4 * column;
                    Place("floor", x, 0, z);
                    if (storey == floors - 1) Place("roof_horizontal", x, 4, z);
                    Place("wall_window", x - 2, 0, z);
                    if (column == 2) Place("wall_window", x + 2, 0, z);
                    if (row == 0 || column != 0) Place("wall_door", x, 0, z - 2, 90);
                    if (row == 6) Place("wall_door", x, 0, z + 2, 90);
                }
                if (row % 2 == 0)
                {
                    var light = new GameObject("Lamp").AddComponent<Light>();
                    light.type = LightType.Point;
                    light.color = new Color(1,.58f,.23f);
                    light.intensity = 2;
                    light.range = 7;
                    light.transform.position = new Vector3(1.6f,2.4f+4*storey,z);
                }
            }
            Debug.Log($"PacingLab geometry pieces={pieces} slots={slots} uniform={uniform}");
        }

        void Start()
        {
            QualitySettings.vSyncCount = 1;
            Application.targetFrameRate = -1;
            Build(Environment.GetEnvironmentVariable("PACING_UNIFORM") == "1",
                int.Parse(Environment.GetEnvironmentVariable("PACING_FLOORS") ?? "1"));
            samples = new Sample[int.Parse(Environment.GetEnvironmentVariable("PACING_FRAMES"))];
            strip = new Texture2D(Cells, 1, TextureFormat.RGBA32, false, true);
            strip.filterMode = FilterMode.Point;
            strip.wrapMode = TextureWrapMode.Clamp;
            draws = ProfilerRecorder.StartNew(ProfilerCategory.Render, "Draw Calls Count");
            passes = ProfilerRecorder.StartNew(ProfilerCategory.Render, "SetPass Calls Count");
            StartCoroutine(Record());
        }

        void LateUpdate()
        {
            if (index >= samples.Length) return;
            float t = Mathf.Max(0,index) / (float)(samples.Length - 1);
            float z = -10 + 44 * (1 - Mathf.Abs(2 * t - 1));
            transform.position = new Vector3(0,1.68f,z);
            if (index < 0) return;
            samples[index] = new Sample { frame=Time.frameCount, z=z, time=Time.realtimeSinceStartupAsDouble,
                draws=draws.Valid ? draws.LastValue : -1, passes=passes.Valid ? passes.LastValue : -1,
                input=-1, output=-1 };
        }

        // Stamp a self-checking binary strip after scene effects and before the spatial resolve.
        void OnRenderImage(RenderTexture source, RenderTexture destination)
        {
            Graphics.Blit(source, destination);
            if (!strip || index < 0 || index >= samples.Length) return;
            int word = (index + 1) | 0x8000;
            for (int i = 0; i < Cells; i++)
                pixels[i] = ((i < 16 ? word : ~word) & (1 << (i % 16))) != 0 ? Color.white : Color.black;
            strip.SetPixels32(pixels);
            strip.Apply(false);
            RenderTexture.active = destination;
            GL.PushMatrix();
            GL.LoadPixelMatrix(0, 1, 0, 1);
            Graphics.DrawTexture(new Rect(0,.485f,.25f,.03f), strip);
            GL.PopMatrix();
            marker = index;
            if (destination) Read(destination, index, true);
        }

        void Read(RenderTexture target, int sample, bool input)
        {
            int w = target.width / 4;
            pending++;
            AsyncGPUReadback.Request(target, 0, 0, w, target.height / 2, 1, 0, 1, TextureFormat.RGBA32, request =>
            {
                pending--;
                if (request.hasError) return;
                var data = request.GetData<Color32>();
                int bits = 0;
                for (int cell = 0; cell < Cells; cell++)
                {
                    var value = data[(2 * cell + 1) * w / (2 * Cells)].r;
                    if (value > 172) bits |= 1 << cell;
                    else if (value > 84) return;
                }
                if ((bits & 0x8000) == 0 || ((bits ^ (bits >> 16)) & 0xffff) != 0xffff) return;
                int id = bits & 0x7fff;
                if (input) samples[sample].input = id;
                else samples[sample].output = id;
            });
        }

        IEnumerator Record()
        {
            var end = new WaitForEndOfFrame();
            string path = Environment.GetEnvironmentVariable("PACING_CSV");
            string mode = Environment.GetEnvironmentVariable("PACING_WINDOW");
            bool window = mode != "0";
            if (window)
            {
                yield return end;
                GL.IssuePluginEvent(PacingQueueEvent(), 0);
                BeginPacingWindow(path + ".window", mode == "metal" ? 0 : 1);
                double deadline = Time.realtimeSinceStartupAsDouble + 8;
                while (PacingWindowState() == 0 && Time.realtimeSinceStartupAsDouble < deadline)
                    yield return null;
                if (PacingWindowState() != 1) { Application.Quit(5); yield break; }
            }
            int width = Screen.width, height = Screen.height;
            Debug.Log($"PacingLab start {width}x{height} vsync={QualitySettings.vSyncCount}");
            var copy = new RenderTexture(width, height, 0, RenderTextureFormat.ARGB32);
            if (!copy.Create()) { Application.Quit(3); yield break; }
            while (index < 0)
            {
                yield return end;
                ScreenCapture.CaptureScreenshotIntoRenderTexture(copy);
                index++;
            }
            for (; index < samples.Length; ++index)
            {
                yield return end;
                if (window && PacingWindowVisible() == 0)
                { Debug.LogError("PacingLab test window hidden"); Application.Quit(7); yield break; }
                if (width != Screen.width || height != Screen.height || marker != index ||
                    QualitySettings.vSyncCount != 1)
                { Debug.LogError("PacingLab unstable frame"); Application.Quit(4); yield break; }
                ScreenCapture.CaptureScreenshotIntoRenderTexture(copy);
                Read(copy, index, false);
            }
            while (pending != 0) yield return null;
            if (window)
            {
                for (int i = 0; i < 10; ++i) yield return end;
                EndPacingWindow();
                while (PacingWindowState() == 1) yield return null;
                if (PacingWindowState() != 2) { Application.Quit(6); yield break; }
            }
            copy.Release();
            draws.Dispose();
            passes.Dispose();
            using (var file = new StreamWriter(path))
            {
                file.WriteLine("frame,time,z,draws,passes,input,output");
                foreach (var s in samples)
                    file.WriteLine(FormattableString.Invariant($"{s.frame},{s.time:R},{s.z:R},{s.draws},{s.passes},{s.input},{s.output}"));
            }
            Debug.Log("PacingLab complete");
            Application.Quit(0);
        }
    }
}
