// Scene-only test player. No references to the game's login, networking or save code.
using System;
using System.Collections;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using Crest;
using GPUInstancer;
using UnityEngine;
using UnityEngine.Rendering;
using UnityEngine.SceneManagement;

namespace Renderer
{
    public sealed partial class IslandView : MonoBehaviour
    {
        static readonly CultureInfo Inv = CultureInfo.InvariantCulture;
        string directory;
        Camera eye;
        Material daylight;
        Texture3D clear;
        bool automated, loading, lowMemory;
        // Match the island's 512-probe batch and request all three results.
        readonly Vector3[] grid = new Vector3[512], normals = new Vector3[512], speeds = new Vector3[512];
        readonly float[] heights = new float[512];
        int samples, failed, invalid, errors, warnings;
        float low, high, maxSpeed;

        [RuntimeInitializeOnLoadMethod(RuntimeInitializeLoadType.BeforeSceneLoad)]
        public static void Boot()
        {
            var go = new GameObject("Render test");
            DontDestroyOnLoad(go);
            go.AddComponent<IslandView>();
        }

        void Awake()
        {
            directory = Environment.GetEnvironmentVariable("FOY_RENDER_DIR");
            automated = !string.IsNullOrEmpty(directory) && Path.IsPathRooted(directory);
            if (automated)
            {
                Directory.CreateDirectory(directory);
                Application.SetStackTraceLogType(LogType.Error, StackTraceLogType.Full);
            }
            Application.logMessageReceived += Count;
            Application.runInBackground = automated;
            Physics.simulationMode = SimulationMode.Script;
            lowMemory = SystemInfo.systemMemorySize < 15 * 1024 ||
                        Environment.GetEnvironmentVariable("FOY_LOW_MEMORY") == "1";
            if (lowMemory && !automated && Screen.width > 1280)
                Screen.SetResolution(1280, 720, FullScreenMode.Windowed);
            QualitySettings.vSyncCount = 0;
            Application.targetFrameRate = lowMemory ? 30 : 60;
            var lens = new GameObject("Island test camera");
            lens.SetActive(false);
            lens.tag = "MainCamera";
            lens.transform.SetParent(transform);
            eye = lens.AddComponent<Camera>();
            ConfigureCamera();
            eye.clearFlags = CameraClearFlags.SolidColor;
            eye.backgroundColor = new Color(.42f, .72f, .92f);
            lens.SetActive(true);
            SceneManager.sceneLoaded += Loaded;
            SelectIsland(0);
            Emit($"device={SystemInfo.graphicsDeviceType} size={Screen.width}x{Screen.height} ram_mb={SystemInfo.systemMemorySize} graphics_mb={SystemInfo.graphicsMemorySize} probes={grid.Length} low_memory={lowMemory} mip_limit={QualitySettings.globalTextureMipmapLimit} shadows={QualitySettings.shadowDistance}");
        }

        void Loaded(Scene scene, LoadSceneMode mode)
        {
            if (scene.buildIndex < 0) return;
            SelectIsland(scene.buildIndex);
            ApplyViewerFoliage();
            // The removed weather controller and Crest reference the same
            // authored sun, even where RenderSettings has no explicit sun.
            var ocean = OceanRenderer.Instance;
            var sun = ocean && ocean._primaryLight ? ocean._primaryLight : RenderSettings.sun;
            int directional = 0;
            foreach (var light in FindObjectsByType<Light>(FindObjectsSortMode.None))
            {
                if (!light.isActiveAndEnabled || light.type != LightType.Directional ||
                    light.gameObject.scene != scene) continue;
                ++directional;
                if (!sun) sun = light;
            }
            if (!sun || sun.gameObject.scene != scene || sun.type != LightType.Directional)
                throw new InvalidDataException("Missing island directional light");
            RenderSettings.sun = sun;
            RenderSettings.fog = false;
            NeutralVolume();
            // Scene numbering can change which materials are resident.
            // Resolve the validated resource explicitly on every first load.
            if (!daylight) daylight = Resources.Load<Material>("rendererchecks/daylight");
            if (daylight && daylight.GetTexture("_Tex") is Cubemap sky)
            {
                RenderSettings.skybox = daylight;
                eye.clearFlags = CameraClearFlags.Skybox;
                ConfigureDaylight(sun, sky);
                Debug.Log($"Viewer sun lights={directional} ocean={(ocean && ocean._primaryLight == sun)} " +
                          $"bias={sun.shadowNormalBias} forward={sun.transform.forward:F5}");
            }
            else Debug.LogError("Missing cubemap environment");
            Emit($"scene={scene.name} sky={eye.clearFlags} index={scene.buildIndex}");
        }

        void OnDestroy()
        {
            SceneManager.sceneLoaded -= Loaded;
            if (clear) Destroy(clear);
            Application.logMessageReceived -= Count;
        }

        void SetView(int index)
        {
            viewIndex = index;
            var v = views[index];
            pitch = v.rot.x;
            yaw = v.rot.y;
            eye.transform.SetPositionAndRotation(v.pos, Quaternion.Euler(v.rot));
            if (Temporal) ChooseTemporal(true);
            samples = failed = invalid = 0;
            for (int k = 0; k < grid.Length; k++)
                grid[k] = v.pos + new Vector3((k % 32 - 16) * 2f, 0, (k / 32 - 8) * 2f);
            low = float.MaxValue;
            high = float.MinValue;
            maxSpeed = 0;
        }

        void LateUpdate()
        {
            if (automated) ObserveAA();
        }

        void Count(string message, string stack, LogType type)
        {
            if (type == LogType.Warning) ++warnings;
            else if (type != LogType.Log) ++errors;
        }

        void NeutralVolume()
        {
            if (!clear)
            {
                clear = new Texture3D(2, 2, 2, TextureFormat.RGBAHalf, false);
                var pixels = new Color[8];
                for (int i = 0; i < pixels.Length; ++i) pixels[i] = new Color(0,0,0,1);
                clear.SetPixels(pixels);
                clear.Apply(false, true);
            }
            Shader.SetGlobalTexture("_VolumetricScatteringTex", clear);
            float near = eye.nearClipPlane, far = 500f;
            Shader.SetGlobalVector("_ZPlanes", new Vector4(near, far, 1/far, 1/(far-near)));
        }

        void Capture(string name)
        {
            var frame = ScreenCapture.CaptureScreenshotAsTexture();
            File.WriteAllBytes(Path.Combine(directory, name + ".png"), ImageConversion.EncodeToPNG(frame));
            Destroy(frame);
        }

        void Emit(FormattableString line)
        {
            if (automated) File.AppendAllText(Path.Combine(directory, "measurements.txt"), line.ToString(Inv) + "\n");
        }

        void Update()
        {
            if (!eye || loading) return;
            if (!automated)
            {
                Navigate();
                return;
            }
            if (!OceanRenderer.Instance) return;
            var provider = OceanRenderer.Instance.CollisionProvider;
            if (provider == null || !provider.RetrieveSucceeded(
                provider.Query(GetInstanceID(), 8f, grid, heights, normals, speeds)))
            {
                ++failed;
                return;
            }
            ++samples;
            // The first frames after a camera cut can return the preceding view.
            if (samples < 6) return;
            for (int i = 0; i < heights.Length; ++i)
            {
                float y = heights[i], speed = speeds[i].magnitude;
                if (!(Mathf.Abs(y - OceanRenderer.Instance.SeaLevel) < 100f) ||
                    !(Mathf.Abs(normals[i].magnitude - 1f) < .05f) || !(speed < 1000f))
                {
                    ++invalid;
                    continue;
                }
                low = Mathf.Min(low, y);
                high = Mathf.Max(high, y);
                maxSpeed = Mathf.Max(maxSpeed, speed);
            }
        }

        IEnumerator Start()
        {
            if (!automated) yield break;
            if (Environment.GetEnvironmentVariable("FOY_WARMUP_TOUR") == "1")
            {
                yield return MeasureFirstFrames();
                Application.Quit(errors > 0 ? 1 : 0);
                yield break;
            }
            yield return null;
            if (Environment.GetEnvironmentVariable("FOY_WATER_TEST") == "1")
            {
                yield return CheckWater();
                Application.Quit(errors > 0 ? 1 : 0);
                yield break;
            }
            var p = GPUInstancerUtility.DeterminePlatform();
            var s = GPUInstancerConstants.gpuiSettings;
            Emit($"platform={p} custom={s.hasCustomRenderingSettings} mode={s.GetMatrixHandlingType(p)} threads={s.GetComputeThreadCount(p)} dispatch={GPUInstancerConstants.COMPUTE_SHADER_THREAD_COUNT} side={GPUInstancerConstants.COMPUTE_SHADER_THREAD_COUNT_2D}");
            if (automated && Environment.GetEnvironmentVariable("FOY_MESH_TEST") == "1") yield return CheckMeshes();
            int count = SceneManager.sceneCountInBuildSettings;
            if (!int.TryParse(Environment.GetEnvironmentVariable("FOY_TOUR_CYCLES"), out int cycles) || cycles < 1)
                cycles = 1;
            for (int cycle = 0; cycle < cycles; ++cycle)
            for (int i = 0; i < count; ++i)
            {
                if (cycle > 0 || i > 0) yield return LoadIsland(i);
                yield return MeasureIsland(cycle == 0 ? "" : $"cycle{cycle + 1}-");
            }
            Emit($"finished=true errors={errors} warnings={warnings}");
            Application.Quit(errors > 0 ? 1 : 0);
        }

        const System.Reflection.BindingFlags HiddenStatic = System.Reflection.BindingFlags.NonPublic |
                                                           System.Reflection.BindingFlags.Static;

        static object WarmCounter(string key) =>
            typeof(UnityEngine.Rendering.PostProcessing.RuntimeUtilities).GetField(key, HiddenStatic)?.GetValue(null);

        void WriteWarmIndices(string filename, IEnumerable<long> ids)
        {
            using var file = new StreamWriter(Path.Combine(directory, filename));
            foreach (long id in ids) file.WriteLine((id >> 32).ToString(Inv));
        }

        // The lab can repeat the production startup scan until it finishes
        // a pass over all resident shaders. No additional entry points,
        // overrides or diagnostic switches are built into the playable DLL.
        IEnumerator SweepResident()
        {
            var scan = typeof(UnityEngine.Rendering.PostProcessing.RuntimeUtilities)
                .GetMethod("WarmResident", HiddenStatic);
            while (Application.isBatchMode && scan != null && WarmCounter("s_WarmRows") is string[][])
            {
                int previous = (int)WarmCounter("s_WarmVariants");
                int limited = (int)WarmCounter("s_WarmLimited");
                try { scan.Invoke(null, new object[] { -1L, Time.realtimeSinceStartupAsDouble }); }
                catch (Exception) { break; }
                if ((int)WarmCounter("s_WarmFailed") != 0) break;
                if ((int)WarmCounter("s_WarmLimited") == limited) yield break;
                if ((int)WarmCounter("s_WarmVariants") <= previous) break;
                yield return null;
            }
            ++errors;
        }

        // A separate lab route records the first use of every viewpoint,
        // including the initial frame. PNG encoding and readbacks stay off.
        IEnumerator MeasureFirstFrames()
        {
            double entry = Time.realtimeSinceStartupAsDouble;
            int count = SceneManager.sceneCountInBuildSettings;
            bool sweep = Environment.GetEnvironmentVariable("FOY_WARMUP_SWEEP") == "1";
            long[] prepared = null;
            var output = new System.Text.StringBuilder();
            for (int island = 0; island < count; ++island)
            {
                double start = Time.realtimeSinceStartupAsDouble;
                if (island > 0) yield return LoadIsland(island);
                double transition = Time.realtimeSinceStartupAsDouble - start;
                for (int i = 0; i < views.Length; ++i)
                {
                    if (i > 0) SetView(i);
                    // Batch mode can initialize Metal without ever drawing a
                    // camera. Force one offscreen draw per view for smoke tests.
                    // These intervals must never enter interactive benchmarks.
                    var us = new int[Application.isBatchMode ? 1 : 60];
                    double before = Time.realtimeSinceStartupAsDouble;
                    for (int n = 0; n < us.Length; ++n)
                    {
                        if (Application.isBatchMode) RenderWarmupProbe();
                        yield return null;
                        double now = Time.realtimeSinceStartupAsDouble;
                        us[n] = (int)Math.Round((now - before) * 1000000);
                        before = now;
                    }
                    // Capture before the lab can retry any work or load a second
                    // island. Write the evidence only after the timed route.
                    if (i == 0 && island == 0 && WarmCounter("s_WarmFull") is bool full && full &&
                        WarmCounter("s_WarmIds") is HashSet<long> initial &&
                        (int)WarmCounter("s_WarmCalls") == (int)WarmCounter("s_WarmStartup"))
                    {
                        prepared = new long[initial.Count];
                        initial.CopyTo(prepared);
                    }
                    if (sweep && i == 0) yield return SweepResident();
                    output.AppendFormat(Inv, "{0} {1} {2:F3} {3:F3} {4} {5} {6} {7} {8:F3} {9} {10} {11}\n",
                        island, i, entry * 1000, i == 0 ? transition * 1000 : 0, WarmCounter("s_WarmStartup"),
                        WarmCounter("s_WarmCalls"), WarmCounter("s_WarmFailed"), WarmCounter("s_WarmLimited"),
                        (double)WarmCounter("s_WarmTime") * 1000, errors,
                        WarmCounter("s_WarmVariants") ?? WarmCounter("s_WarmCalls"), string.Join(",", us));
                }
            }
            if (prepared != null) WriteWarmIndices("startup.txt", prepared);
            if (Application.isBatchMode && WarmCounter("s_WarmIds") is HashSet<long> ids)
                WriteWarmIndices("sweep.txt", ids);
            File.WriteAllText(Path.Combine(directory, "first-frames.txt"), output.ToString());
        }

        void RenderWarmupProbe()
        {
            var old = eye.targetTexture;
            var active = RenderTexture.active;
            var target = RenderTexture.GetTemporary(320, 180, 24, RenderTextureFormat.DefaultHDR);
            try
            {
                eye.targetTexture = target;
                eye.Render();
            }
            finally
            {
                eye.targetTexture = old;
                RenderTexture.active = active;
                RenderTexture.ReleaseTemporary(target);
            }
        }

        IEnumerator MeasureIsland(string prefix)
        {
            var ocean = OceanRenderer.Instance;
            Emit($"terrain={Terrain.activeTerrains.Length} ocean={ocean != null} provider={ocean?.CollisionProvider?.GetType().Name}");
            if (ocean)
            {
                float initial = ocean._globalWindSpeed;
                if (float.TryParse(Environment.GetEnvironmentVariable("FOY_WIND"), NumberStyles.Float, Inv, out float wind)
                    && wind >= 0f && wind <= 60f) ocean._globalWindSpeed = wind;
                Emit($"initial_wind={initial} wind={ocean._globalWindSpeed} level={ocean.SeaLevel} time={ocean.CurrentTime:F3} material={ocean.OceanMaterial?.shader.name}");
                foreach (var fft in FindObjectsByType<ShapeFFT>(FindObjectsSortMode.None))
                    Emit($"fft_wind={fft.WindSpeedForFFT:F3} weight={fft._weight:F2} enabled={fft.enabled}");
            }
            foreach (var cloth in FindObjectsByType<Cloth>(FindObjectsInactive.Include, FindObjectsSortMode.None))
            {
                var mesh = cloth.GetComponent<SkinnedMeshRenderer>()?.sharedMesh;
                bool active = cloth.enabled && cloth.gameObject.activeInHierarchy;
                int particles = active ? cloth.vertices.Length : 0;
                Debug.Log($"Cloth audit mesh={mesh?.name} readable={mesh?.isReadable} active={active} particles={particles}");
            }
            for (int i = 0; i < views.Length; ++i)
            {
                if (i > 0) SetView(i);
                yield return new WaitForSecondsRealtime(i == 0 ? 5 : 2);
                int first = Time.frameCount;
                double start = Time.realtimeSinceStartupAsDouble;
                yield return new WaitForSecondsRealtime(3);
                yield return new WaitForEndOfFrame();
                double fps = (Time.frameCount - first) / (Time.realtimeSinceStartupAsDouble - start);
                int active = 0;
                var managers = FindObjectsByType<GPUInstancerManager>(FindObjectsSortMode.None);
                foreach (var m in managers) if (m.isInitialized) ++active;
                var name = prefix + views[i].name;
                if (Temporal && consecutiveJitters < 8) Debug.LogError("Inactive temporal AA on a settled view");
                Emit($"textures={Texture.currentTextureMemory} target={Texture.targetTextureMemory} fixed={Texture.nonStreamingTextureMemory} desired={Texture.desiredTextureMemory} budget_mb={QualitySettings.streamingMipmapsMemoryBudget}");
                Emit($"view={name} fps={fps:F1} aa={AAName} jittered={consecutiveJitters} managers={managers.Length} initialized={active} water={samples} missed={failed} invalid={invalid} min={(samples > 5 ? low : 0):F5} max={(samples > 5 ? high : 0):F5} speed={maxSpeed:F5} errors={errors} warnings={warnings}");
                Capture(name);
                CheckGeometry(name);
            }
        }
    }
}
