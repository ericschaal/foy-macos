// Scene-only test player. No references to the game's login, networking or save code.
using System;
using System.Collections;
using System.Globalization;
using System.IO;
using Crest;
using GPUInstancer;
using UnityEngine;
using UnityEngine.Rendering;

namespace Renderer
{
    public sealed class IslandView : MonoBehaviour
    {
        static readonly CultureInfo Inv = CultureInfo.InvariantCulture;
        static readonly (string name, Vector3 pos, Vector3 rot)[] Views = {
            ("beach", new Vector3(-932,62,-1595), new Vector3(12.6f,39.9f,0)),
            ("shore", new Vector3(-907.66f,46.8f,-1556.54f), new Vector3(3,21.5f,0)),
            ("water", new Vector3(-832,57,-1524), new Vector3(20.3f,299,0)),
            ("palms", new Vector3(76,52.64f,-692), new Vector3(7,90,0)),
            ("forest", new Vector3(-380,84.95f,-518), new Vector3(3,210,0)),
        };
        string directory;
        Camera eye;
        readonly SampleHeightHelper sampler = new SampleHeightHelper();
        int samples, failed, errors, warnings;
        float low, high;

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
            if (string.IsNullOrEmpty(directory) || !Path.IsPathRooted(directory))
            {
                Application.Quit(2);
                return;
            }
            Directory.CreateDirectory(directory);
            Application.logMessageReceived += Count;
            Application.runInBackground = true;
            Physics.simulationMode = SimulationMode.Script;
            QualitySettings.vSyncCount = 0;
            Application.targetFrameRate = 60;
            var lens = new GameObject("Island test camera");
            lens.tag = "MainCamera";
            eye = lens.AddComponent<Camera>();
            eye.nearClipPlane = 0.1f;
            eye.farClipPlane = 2500f;
            eye.fieldOfView = 60;
            eye.depthTextureMode = DepthTextureMode.Depth;
            eye.clearFlags = CameraClearFlags.SolidColor;
            eye.backgroundColor = new Color(.42f, .72f, .92f);
            eye.useOcclusionCulling = false;
            SetView(0);
            var sun = RenderSettings.sun;
            if (!sun) sun = new GameObject("Daylight").AddComponent<Light>();
            sun.type = LightType.Directional;
            sun.intensity = 1.15f;
            sun.color = new Color(1f, .96f, .9f);
            sun.transform.rotation = Quaternion.Euler(45,-25,0);
            sun.shadows = LightShadows.Soft;
            RenderSettings.sun = sun;
            RenderSettings.ambientMode = AmbientMode.Flat;
            RenderSettings.ambientLight = new Color(.62f, .67f, .73f);
            RenderSettings.fog = false;
            Emit($"device={SystemInfo.graphicsDeviceType} size={Screen.width}x{Screen.height}");
        }

        void SetView(int index)
        {
            var v = Views[index];
            eye.transform.SetPositionAndRotation(v.pos, Quaternion.Euler(v.rot));
            samples = failed = 0;
            low = float.MaxValue;
            high = float.MinValue;
        }

        void Count(string message, string stack, LogType type)
        {
            if (type == LogType.Warning) ++warnings;
            else if (type != LogType.Log) ++errors;
        }

        void Emit(FormattableString line) => File.AppendAllText(
            Path.Combine(directory, "measurements.txt"), line.ToString(Inv) + "\n");

        void Update()
        {
            if (!eye || !OceanRenderer.Instance) return;
            var p = eye.transform.position;
            sampler.Init(new Vector3(p.x, OceanRenderer.Instance.SeaLevel, p.z));
            if (!sampler.Sample(out float y, out Vector3 n) || float.IsNaN(y) || float.IsInfinity(y)
                || !(n.y > 0) || Mathf.Abs(n.magnitude - 1f) > .05f)
            {
                ++failed;
                return;
            }
            ++samples;
            low = Mathf.Min(low, y);
            high = Mathf.Max(high, y);
        }

        IEnumerator Start()
        {
            if (!eye) yield break;
            yield return null;
            var p = GPUInstancerUtility.DeterminePlatform();
            var s = GPUInstancerConstants.gpuiSettings;
            Emit($"platform={p} custom={s.hasCustomRenderingSettings} mode={s.GetMatrixHandlingType(p)} threads={s.GetComputeThreadCount(p)} dispatch={GPUInstancerConstants.COMPUTE_SHADER_THREAD_COUNT} side={GPUInstancerConstants.COMPUTE_SHADER_THREAD_COUNT_2D}");
            var ocean = OceanRenderer.Instance;
            Emit($"terrain={Terrain.activeTerrains.Length} ocean={ocean != null} provider={ocean?.CollisionProvider?.GetType().Name}");
            for (int i = 0; i < Views.Length; ++i)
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
                var name = Views[i].name;
                Emit($"view={name} fps={fps:F1} managers={managers.Length} initialized={active} water={samples} missed={failed} min={(samples > 0 ? low : 0):F5} max={(samples > 0 ? high : 0):F5} errors={errors} warnings={warnings}");
                var frame = ScreenCapture.CaptureScreenshotAsTexture();
                File.WriteAllBytes(Path.Combine(directory, name + ".png"), ImageConversion.EncodeToPNG(frame));
                Destroy(frame);
            }
            Emit($"finished=true errors={errors} warnings={warnings}");
            Application.Quit(errors > 0 ? 1 : 0);
        }
    }
}
