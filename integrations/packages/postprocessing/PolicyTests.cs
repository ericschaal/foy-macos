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
        public Behaviour selection;
        public Behaviour GetComponent(string name) => name == "SelectionOutlineRendererV2" ? selection : null;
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
            s_MetalFX = null;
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
        bool m_Spatial;
        void SetSpatial(bool active) => m_Spatial = active;

        static int passed;
        static void Check(bool success, string label)
        {
            if (!success) throw new Exception(label);
            ++passed;
        }

        const string Scaled = "{\"version\":2,\"metalfx\":true}";
        const string Defaults = "{\"version\":2}";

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
            void Expect(bool spatial, Antialiasing expected = fx)
            {
                var original = layer.antialiasingMode;
                layer.ConfigureRendering(context);
                Check(context.antialiasing == expected, "effective mode");
                Check(layer.antialiasingMode == original, "game preference was overwritten");
                Check(layer.m_Spatial == spatial, "unexpected MetalFX state");
            }

            Expect(false); // No file.
            foreach (string value in new[] {
                "", "{}", "[]", "not JSON", Scaled + "garbage", Scaled + Defaults,
                "{\"metalfx\":true}", "{\"version\":1,\"aa\":\"metalfx\"}",
                "{\"version\":2,\"aa\":\"fxaa\",\"metalfx\":true}", "{\"version\":\"2\",\"metalfx\":true}",
                "{\"version\":2.0,\"metalfx\":true}", "{\"version\":2,\"metalfx\":2}",
                "{\"version\":2e0,\"metalfx\":true}", "{\"version\":true,\"metalfx\":true}",
                "{\"version\":02,\"metalfx\":true}", "{\"version\":2,\"metalfx\":null}",
                "{\"version\":2,\"metalfx\":[true]}", "{\"version\":2,\"metalfx\":\"true\"}",
                "{\"version\":2,\"met\\x61lfx\":true}", "{\"version\":2,\"met\\u61lfx\":true}",
                "{\"version\":2,\"metalfx\":true,\"metalfx\":false}", "{\"version\":2,\"metalfx\":true,}",
                "{\"version\":2,\"metalfx\":true,\"version\":2}",
                "{\"version\":2,\"metalfx\":true,\"met\\u0061lfx\":false}",
                "{\"version\":2,\"metalfx\":true,\"unknown\":true}",
                "{\"version\":2,\"metalfx\":true,\"hang_reports\":2}",
                "{\"version\":2,\"metalfx\":true,\"prewarm\":2}",
                "\u00a0" + Scaled, Scaled + "\u0000", Scaled.PadRight(4097)
            })
            {
                Restart(value);
                Expect(false);
            }
            File.WriteAllBytes(file, new byte[] { 0xff, 0x80 });
            RuntimeUtilities.Restart();
            Expect(false);
            foreach (var encoding in new Encoding[] { new UTF8Encoding(true), Encoding.Unicode,
                                                      Encoding.BigEndianUnicode, Encoding.UTF32 })
            {
                Restart(Scaled, encoding);
                Expect(false);
            }
            Restart(Scaled);
            Application.platform = RuntimePlatform.Other;
            Expect(false);
            Application.platform = RuntimePlatform.OSXPlayer;
            Application.dataPath = directory;
            RuntimeUtilities.Restart();
            Expect(false);
            Application.dataPath = app;
            Restart(" \t{\r\n \"metalfx\" : true, \"version\": 2 \n} \t\n");
            Expect(true);
            Restart("{\"met\\u0061lfx\":true,\"\\u0076ersion\":2}");
            Expect(true);
            Restart(Scaled.PadRight(4096));
            Expect(true);
            File.WriteAllText(file, Defaults);
            Expect(true); // Only read the file once per launch.
            Check(File.ReadAllText(file) == Defaults, "sidecar modified");
            RuntimeUtilities.Restart();
            Expect(false);

            Application.dataPath = Path.Combine(app, "Resources", "Data");
            foreach (bool spatial in new[] { false, true })
            {
                Restart(spatial ? Scaled : "{\"version\":2,\"metalfx\":false}");
                foreach (var preset in new[] { none, fx, sm, none })
                {
                    layer.antialiasingMode = preset;
                    Expect(spatial, preset);
                }
                layer.antialiasingMode = Antialiasing.TemporalAntialiasing;
                Expect(spatial, none);
            }
            layer.antialiasingMode = fx;
            Expect(true);
            layer.finalBlitToCameraTarget = true; Expect(false); layer.finalBlitToCameraTarget = false;
            camera.tag = "Untagged"; Expect(false); camera.tag = "MainCamera";
            camera.targetDisplay = 1; Expect(false); camera.targetDisplay = 0;
            Application.isBatchMode = true; Expect(false); Application.isBatchMode = false;
            RuntimeUtilities.scriptableRenderPipelineActive = true;
            Expect(false);
            RuntimeUtilities.scriptableRenderPipelineActive = false;
            layer.isActiveAndEnabled = false; Expect(false); layer.isActiveAndEnabled = true;
            camera.isActiveAndEnabled = false; Expect(false); camera.isActiveAndEnabled = true;
            camera.orthographic = true; Expect(false); camera.orthographic = false;
            camera.stereoEnabled = true; Expect(false); camera.stereoEnabled = false;
            camera.targetTexture = new Resource(); Expect(false); camera.targetTexture = null;
            camera.cameraType = CameraType.Reflection; Expect(false);
            camera.cameraType = CameraType.Preview; Expect(false); camera.cameraType = CameraType.Game;
            camera.rect = new Rect(0, 0, 1, .5f); Expect(false); camera.rect = new Rect(0, 0, 1, 1);
            context.camera = null; Expect(false);
            context.camera = new Camera(); Expect(false);
            context.camera = camera; Expect(true);
            SelectionChecks();
            WarmupChecks(file, app);
            Console.WriteLine(passed);
        }
    }
}
