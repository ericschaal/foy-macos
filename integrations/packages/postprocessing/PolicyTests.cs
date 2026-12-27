// Stand-ins for the exact public Unity inputs consumed by LayerPolicy.cs.
// Built separately for CPU tests. This source is never in the player DLL.
using System;
using System.IO;
using System.Text;

namespace UnityEngine.Rendering.PostProcessing
{
    enum RuntimePlatform { OSXPlayer, Other }
    enum CameraType { Game, Reflection, Preview }

    static class Application
    {
        public static RuntimePlatform platform;
        public static string dataPath;
        public static bool isBatchMode;
    }

    class Resource
    {
        public static implicit operator bool(Resource o) => o != null;
        public bool isSupported = true;
        public int passCount = 7;
        public bool IsSupported() => isSupported;
    }

    class Resources : Resource
    {
        public Resources shaders, smaaLuts;
        public Resource finalPass, subpixelMorphologicalAntialiasing;
        public Resource area, search;
    }

    struct Rect
    {
        readonly float x, y, w, h;
        public Rect(float x, float y, float w, float h) { this.x=x; this.y=y; this.w=w; this.h=h; }
        public static bool operator ==(Rect a, Rect b) => a.x == b.x && a.y == b.y && a.w == b.w && a.h == b.h;
        public static bool operator !=(Rect a, Rect b) => !(a == b);
        public override bool Equals(object o) => o is Rect r && this == r;
        public override int GetHashCode() => w.GetHashCode();
    }

    class Camera : Resource
    {
        public bool isActiveAndEnabled = true, orthographic, stereoEnabled;
        public CameraType cameraType;
        public int targetDisplay;
        public string tag = "MainCamera";
        public bool CompareTag(string other) => tag == other;
        public Rect rect = new Rect(0, 0, 1, 1);
        public Resource targetTexture;
    }

    class PostProcessRenderContext
    {
        public Camera camera;
        public PostProcessLayer.Antialiasing antialiasing;
    }

    public static partial class RuntimeUtilities
    {
        public static bool scriptableRenderPipelineActive;

        internal static void Restart()
        {
            s_LocalAA = null;
            s_Prewarm = false;
            s_WarmFull = s_WarmAutomatic = false;
            s_WarmRows = null;
            s_WarmGroups = null;
            s_WarmVariants = 0;
            s_WarmMasks = null;
            s_WarmLayouts = null;
            s_WarmIds = null;
            s_WarmCalls = s_WarmStartup = s_WarmFailed = s_WarmLimited = 0;
            s_WarmTime = s_WarmMax = 0;
            SceneManagement.SceneManager.Reset();
        }
    }

    public sealed partial class PostProcessLayer
    {
        public enum Antialiasing { None, FastApproximateAntialiasing, SubpixelMorphologicalAntialiasing, TemporalAntialiasing }
        public Antialiasing antialiasingMode;
        bool isActiveAndEnabled = true, finalBlitToCameraTarget;
        Camera m_Camera = new Camera();
        Resources m_Resources = new Resources {
            shaders = new Resources {
                finalPass = new Resource(),
                subpixelMorphologicalAntialiasing = new Resource()
            },
            smaaLuts = new Resources { area = new Resource(), search = new Resource() }
        };
        Resource fastApproximateAntialiasing = new Resource();
        Resource subpixelMorphologicalAntialiasing = new Resource();

        bool m_Spatial;
        void SetSpatial(bool active) => m_Spatial = active;

        static int passed;
        static void Check(bool success, string label)
        {
            if (!success) throw new Exception(label);
            ++passed;
        }

        static string Config(string choice) => "{\"version\":1,\"aa\":\"" + choice + "\"}";

        static void Main(string[] args)
        {
            var directory = args[0];
            var file = Path.Combine(directory, "unity-port-fixes.json");
            var app = Path.Combine(directory, "Test Player.app", "Contents");
            Application.dataPath = Path.Combine(app, "Resources", "Data");
            Directory.CreateDirectory(Application.dataPath);
            Application.platform = RuntimePlatform.OSXPlayer;
            var layer = new PostProcessLayer();
            var camera = layer.m_Camera;
            var shaders = layer.m_Resources.shaders;
            var context = new PostProcessRenderContext { camera = camera };
            const Antialiasing fx = Antialiasing.FastApproximateAntialiasing;
            const Antialiasing sm = Antialiasing.SubpixelMorphologicalAntialiasing;
            const Antialiasing none = Antialiasing.None;
            layer.antialiasingMode = fx;

            void Restart(string json, Encoding encoding = null)
            {
                File.WriteAllText(file, json, encoding ?? new UTF8Encoding(false));
                RuntimeUtilities.Restart();
            }
            void Expect(Antialiasing expected)
            {
                var original = layer.antialiasingMode;
                layer.SetAntialiasing(context);
                Check(context.antialiasing == expected, "effective mode");
                Check(layer.antialiasingMode == original, "game preference was overwritten");
            }

            bool Spatial()
            {
                layer.SetAntialiasing(context);
                return layer.m_Spatial;
            }

            Expect(fx); // No file.
            foreach (string value in new[] {
                "", "{}", "[]", "not JSON", Config("other"), Config("game"), Config("METALFX"),
                Config("metalfx") + "garbage", Config("metalfx") + Config("off"), "{\"aa\":\"metalfx\"}",
                "{\"version\":1}", "{\"aa\":\"metalfx\",\"aa\":\"off\"}", "{\"version\":1,\"version\":1}",
                "{\"version\":2,\"aa\":\"metalfx\"}", "{\"version\":\"1\",\"aa\":\"metalfx\"}",
                "{\"version\":1.0,\"aa\":\"metalfx\"}", "{\"version\":1,\"aa\":3}",
                "{\"version\":1e0,\"aa\":\"metalfx\"}", "{\"version\":true,\"aa\":\"metalfx\"}",
                "{\"version\":01,\"aa\":\"metalfx\"}", "{\"version\":1,\"aa\":null}",
                "{\"version\":1,\"aa\":[\"metalfx\"]}", "{\"version\":1,\"aa\":\"t\\x61a\"}",
                "{\"version\":1,\"aa\":\"t\\u61a\"}", "{\"version\":1,\"aa\":\"t a a\"}",
                "{\"version\":1,\"aa\":\"metalfx\",\"aa\":\"off\"}", "{\"version\":1,\"aa\":\"metalfx\",}",
                "{\"version\":1,\"aa\":\"metalfx\",\"version\":1}",
                "{\"version\":1,\"aa\":\"metalfx\",\"a\\u0061\":\"off\"}",
                "{\"version\":1,\"aa\":\"metalfx\",\"window\":\"game\"}",
                "{\"resolution\":\"game\",\"version\":1,\"aa\":\"metalfx\",\"window\":\"game\"}",
                "{\"version\":1,\"aa\":\"metalfx\",\"future\":true}",
                "{\"version\":1,\"aa\":\"metalfx\",\"future\":[1,]}", "{\"version\":1,\"aa\":\"metalfx\",\"a\":{bad}}",
                "\u00a0" + Config("metalfx"), Config("metalfx") + "\u0000", Config("metalfx").PadRight(4097)
            })
            {
                Restart(value);
                Expect(fx);
            }
            File.WriteAllBytes(file, new byte[] { 0xff, 0x80 });
            RuntimeUtilities.Restart();
            Expect(fx);
            foreach (var encoding in new Encoding[] { new UTF8Encoding(true), Encoding.Unicode,
                                                      Encoding.BigEndianUnicode, Encoding.UTF32 })
            {
                Restart(Config("metalfx"), encoding);
                Expect(fx);
            }
            Restart(Config("metalfx"));
            Application.platform = RuntimePlatform.Other;
            Expect(fx);
            Application.platform = RuntimePlatform.OSXPlayer;
            Application.dataPath = directory;
            RuntimeUtilities.Restart();
            Expect(fx);
            Application.dataPath = app;
            Restart(" \t{\r\n \"aa\" : \"metalfx\", \"version\": 1 \n} \t\n");
            Expect(sm);
            Restart("{\"a\\u0061\":\"\\u006detalfx\",\"\\u0076ersion\":1}");
            Expect(sm);
            foreach (var old in new[] { "taa", "taa-shared" })
            {
                Restart(Config(old));
                Expect(sm);
                Check(RuntimeUtilities.LocalAntialiasing() == "smaa", "upgrade to unscaled SMAA");
            }
            Restart(Config("metalfx").PadRight(4096));
            Expect(sm);
            File.WriteAllText(file, Config("off")); // No re-read during this process.
            layer.antialiasingMode = fx;
            Expect(sm);
            Check(File.ReadAllText(file) == Config("off"), "sidecar modified");
            RuntimeUtilities.Restart();
            Expect(none);
            Restart(Config("game"));
            Expect(fx);
            foreach (var preset in new[] { fx, sm, none })
            {
                layer.antialiasingMode = preset;
                Expect(preset);
            }
            Restart(Config("fxaa"));
            Expect(fx);
            shaders.finalPass.isSupported = false;
            Expect(none);
            shaders.finalPass.isSupported = true;
            Restart(Config("smaa"));
            Expect(sm);
            Check(!Spatial(), "plain SMAA stays at native scale");
            layer.m_Resources.smaaLuts.area = null;
            Expect(none);
            layer.m_Resources.smaaLuts.area = new Resource();
            layer.subpixelMorphologicalAntialiasing.isSupported = false;
            Expect(none);
            layer.subpixelMorphologicalAntialiasing.isSupported = true;
            Application.dataPath = Path.Combine(app, "Resources", "Data");
            Restart(Config("metalfx"));
            Expect(sm);
            Check(Spatial(), "scale the main gameplay camera");
            layer.finalBlitToCameraTarget = true;
            Check(!Spatial(), "leave the menu at native scale");
            layer.finalBlitToCameraTarget = false;
            camera.tag = "Untagged";
            Check(!Spatial(), "leave secondary cameras at native scale");
            camera.tag = "MainCamera";
            camera.targetDisplay = 1;
            Check(!Spatial(), "leave other displays at native scale");
            camera.targetDisplay = 0;
            Application.isBatchMode = true;
            Check(!Spatial(), "batch mode");
            Application.isBatchMode = false;
            RuntimeUtilities.scriptableRenderPipelineActive = true;
            Check(!Spatial(), "scriptable pipeline");
            RuntimeUtilities.scriptableRenderPipelineActive = false;
            layer.isActiveAndEnabled = false; Expect(none); layer.isActiveAndEnabled = true;
            camera.isActiveAndEnabled = false; Expect(none); camera.isActiveAndEnabled = true;
            camera.orthographic = true; Expect(none); camera.orthographic = false;
            camera.stereoEnabled = true; Expect(none); camera.stereoEnabled = false;
            camera.targetTexture = new Resource(); Expect(none);
            Check(!Spatial(), "offscreen camera");
            camera.targetTexture = null;
            camera.cameraType = CameraType.Reflection; Expect(none);
            camera.cameraType = CameraType.Preview; Expect(none); camera.cameraType = CameraType.Game;
            camera.rect = new Rect(0, 0, 1, .5f); Expect(none); camera.rect = new Rect(0, 0, 1, 1);
            context.camera = new Camera(); Expect(none); context.camera = camera;
            shaders.subpixelMorphologicalAntialiasing.passCount = 6; Expect(none);
            Check(!Spatial(), "no upscaling without SMAA");
            shaders.subpixelMorphologicalAntialiasing.passCount = 7; Expect(sm);
            layer.m_Resources.smaaLuts.search = null; Expect(none);
            layer.m_Resources.smaaLuts.search = new Resource(); Expect(sm);
            layer.antialiasingMode = Antialiasing.TemporalAntialiasing;
            Restart(Config("game"));
            Expect(none);
            WarmupChecks(file, app);
            Console.WriteLine(passed);
        }
    }
}
