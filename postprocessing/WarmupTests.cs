// Stand-ins for exercising the actual startup and scene-load code without a GPU.
using System;
using System.IO;
using UnityEngine.SceneManagement;
using UnityEngine.Experimental.Rendering;

namespace UnityEngine
{
    class Object
    {
        public static implicit operator bool(Object o) => o != null;
        public static int destroyed;
        public static void Destroy(Object o) { ++destroyed; }
    }
    class Shader : Object
    {
        public string name;
        public int id;
        public bool isSupported = true;
        public int GetInstanceID() => id;
    }
    class ShaderVariantCollection : Object
    {
        public struct ShaderVariant
        {
            public Shader shader;
            public Rendering.PassType pass;
            public string[] keywords;
            public ShaderVariant(Shader s, Rendering.PassType p, string[] k) { shader = s; pass = p; keywords = k; }
        }
        public ShaderVariant current;
        public int variantCount;
        public void Clear() { current = default; variantCount = 0; }
        public bool Add(ShaderVariant entry)
        {
            if (Array.IndexOf(entry.keywords, "REJECT") >= 0) return false;
            if (Array.IndexOf(entry.keywords, "INVALID") >= 0) throw new ArgumentException();
            current = entry;
            ++variantCount;
            return true;
        }
    }
    static class SystemInfo
    {
        public static Rendering.GraphicsDeviceType graphicsDeviceType = Rendering.GraphicsDeviceType.Metal;
    }
    static class Time { public static double realtimeSinceStartupAsDouble; }
    static class Resources
    {
        public static Shader[] resident;
        public static int loads;
        public static T[] LoadAll<T>(string path)
        {
            if (typeof(T) != typeof(Shader) || path != "foyshaderwarmup") throw new Exception();
            ++loads;
            return (T[])(object)resident;
        }
        public static T[] FindObjectsOfTypeAll<T>() => (T[])(object)resident;
    }
}

namespace UnityEngine.Rendering
{
    enum PassType { Normal, ForwardBase = 4, ForwardAdd = 5, ShadowCaster = 8 }
    enum VertexAttribute { Position, Normal, Tangent }
    enum VertexAttributeFormat { Float32, Float16 }
    enum GraphicsDeviceType { Other, Metal }
    struct VertexAttributeDescriptor
    {
        public VertexAttribute attribute;
        public VertexAttributeFormat format;
        public int dimension, stream;
        public VertexAttributeDescriptor(VertexAttribute a, VertexAttributeFormat f, int d, int s)
        { attribute = a; format = f; dimension = d; stream = s; }
    }
}

namespace UnityEngine.SceneManagement
{
    struct Scene { public int buildIndex; }
    enum LoadSceneMode { Single, Additive }
    static class SceneManager
    {
        public static event Action<Scene, LoadSceneMode> sceneLoaded;
        public static void Reset() { sceneLoaded = null; }
        public static void Load(int index) => sceneLoaded?.Invoke(new Scene { buildIndex = index }, LoadSceneMode.Additive);
    }
}

namespace UnityEngine.Experimental.Rendering
{
    struct ShaderWarmupSetup { public UnityEngine.Rendering.VertexAttributeDescriptor[] vdecl; }
    static class ShaderWarmup
    {
        internal static int calls, entries;
        internal static double cost;
        internal static ShaderWarmupSetup last;
        internal static ShaderVariantCollection.ShaderVariant variant;
        public static void WarmupShaderFromCollection(ShaderVariantCollection collection, Shader shader,
                                                       ShaderWarmupSetup setup)
        {
            if (collection.current.shader != shader) throw new Exception();
            variant = collection.current;
            last = setup;
            entries += collection.variantCount;
            ++calls;
            Time.realtimeSinceStartupAsDouble += cost;
        }
    }
}

namespace UnityEngine.Rendering.PostProcessing
{
    static class Environment
    {
        internal static string[] command;
        public static string[] GetCommandLineArgs() => command ?? System.Environment.GetCommandLineArgs();
    }

    public sealed partial class PostProcessLayer
    {
        static void WarmupChecks(string file, string app)
        {
            const string jobs = "-max-async-pso-job-count";
            foreach (string[] args in new[] {
                new[] { "app" }, new[] { "app", jobs }, new[] { "app", jobs, "0" },
                new[] { "app", jobs, "-1" }, new[] { "app", jobs, "1x" },
                new[] { "app", jobs, "9999999999" }, new[] { "app", jobs + "=1" },
                new[] { "app", jobs, "0", jobs, "1" }, new[] { "app", jobs, "1", jobs, "2" }
            }) Check(!RuntimeUtilities.HasParallelWarmup(args), "never fall back to dummy draws");
            Check(RuntimeUtilities.HasParallelWarmup(new[] { "app", "-batchmode", jobs, "1" }), "one PSO worker");
            Check(RuntimeUtilities.HasParallelWarmup(new[] { "app", "-" + jobs.ToUpperInvariant(), "2" }),
                  "honor explicit parallel job settings");
            const string enabled = "{\"version\":1,\"aa\":\"taa\",\"prewarm\":true}";
            const string plan = "4\t4\tFirst\t0000030001010400\tLIGHT WIND\n" +
                                "16\t8\tSecond\t00000300\t\n";
            string path = Path.Combine(app, "Resources/FOYWarmup.tsv");
            var first = new Shader { name = "First", id = 14 };
            var second = new Shader { name = "Second", id = 73 };
            global::UnityEngine.Resources.resident = new[] { first };
            string Start(string value)
            {
                RuntimeUtilities.Restart();
                ShaderWarmup.calls = ShaderWarmup.entries = 0;
                Object.destroyed = 0;
                File.WriteAllText(file, value);
                return RuntimeUtilities.LocalAntialiasing();
            }
            Check(Start(enabled) == "taa" && ShaderWarmup.calls == 0, "missing plan does not affect AA");
            File.WriteAllText(path, plan);
            foreach (string value in new[] {
                "{\"version\":1,\"aa\":\"taa\",\"prewarm\":\"true\"}",
                "{\"version\":1,\"aa\":\"taa\",\"prewarm\":1}",
                "{\"version\":1,\"aa\":\"taa\",\"prewarm\":null}",
                "{\"version\":1,\"prewarm\":true,\"prew\\u0061rm\":true}",
                "{\"version\":1,\"aa\":\"off\",\"aa\":\"taa\"}",
                "{\"version\":1,\"aa\":\"x\",\"prewarm\":true}",
                "{\"version\":true,\"aa\":\"taa\",\"prewarm\":true}",
                "{\"version\":1,\"aa\":\"taa\",\"prewarm\":true,}"
            }) Check(Start(value) == "game" && ShaderWarmup.calls == 0, "reject malformed combined setting");
            Check(Start(Config("taa")) == "taa" && ShaderWarmup.calls == 0 &&
                  global::UnityEngine.Resources.loads == 0, "no shader load when disabled or invalid");
            Check(Start("{\"prewarm\":false,\"aa\":\"taa\",\"version\":1}") == "taa" &&
                  ShaderWarmup.calls == 0, "explicit off keeps AA");
            Check(Start("{\"prew\\u0061rm\":true,\"aa\":\"game\",\"version\":1}") == "game" &&
                  ShaderWarmup.calls == 1, "warmup independent of AA override");
            Check(Start(enabled) == "taa" && ShaderWarmup.calls == 1 && Object.destroyed == 1,
                  "one resident variant and temporary collection released");
            var decl = ShaderWarmup.last.vdecl;
            Check(decl.Length == 2 && decl[0].dimension == 3 && decl[1].attribute == VertexAttribute.Normal &&
                  decl[1].format == VertexAttributeFormat.Float16 && decl[1].stream == 0 &&
                  ShaderWarmup.variant.pass == PassType.ForwardBase && ShaderWarmup.variant.keywords.Length == 2,
                  "match layout, pass and keywords");
            RuntimeUtilities.LocalAntialiasing();
            global::UnityEngine.Resources.resident = new[] { first, second };
            SceneManager.Load(-1);
            SceneManager.Load(2);
            Check(ShaderWarmup.calls == 1, "no repeat or unrelated work");
            SceneManager.Load(4);
            Check(ShaderWarmup.calls == 2 && ShaderWarmup.variant.keywords.Length == 0 &&
                  ShaderWarmup.variant.pass == PassType.ShadowCaster, "late arrival with empty keywords");
            second.id = 75;
            SceneManager.Load(4);
            Check(ShaderWarmup.calls == 3, "new instance after unload");
            global::UnityEngine.Resources.resident = new[] { first, second, new Shader { name = "First", id = 81 } };
            SceneManager.Load(2);
            SceneManager.Load(2);
            Check(ShaderWarmup.calls == 4, "common variant on another live shader instance");
            global::UnityEngine.Resources.resident = new[] { first, second };
            ShaderWarmup.cost = 2.5;
            Check(Start(enabled) == "taa" && ShaderWarmup.calls == 1, "limit cold work");
            ShaderWarmup.cost = 0;
            SystemInfo.graphicsDeviceType = GraphicsDeviceType.Other;
            Check(Start(enabled) == "taa" && ShaderWarmup.calls == 0, "skip non-Metal player");
            SystemInfo.graphicsDeviceType = GraphicsDeviceType.Metal;
            first.isSupported = false;
            Check(Start(enabled) == "taa" && ShaderWarmup.calls == 1, "skip unsupported shader");
            first.isSupported = true;
            string shared = "";
            for (int i = 0; i < 10; ++i)
                shared += $"4\t4\tFirst\t00000300\tK{i}\n";
            File.WriteAllText(path, shared + plan);
            Check(Start(enabled) == "taa" && ShaderWarmup.calls == 4 && ShaderWarmup.entries == 12,
                  "batch only variants for the same shader and declaration");
            SceneManager.Load(2);
            Check(ShaderWarmup.entries == 12, "one submission per warmed row");
            global::UnityEngine.Resources.resident = new[] { second };
            shared += "16\t8\tFirst\t00000300\t\n";
            File.WriteAllText(path, shared + plan);
            Start(enabled);
            global::UnityEngine.Resources.resident = new[] { first, second };
            SceneManager.Load(2);
            Check(ShaderWarmup.entries == 12, "ignore unrelated scene members of a batch");
            Check(ShaderWarmup.calls == 7, "limit scene changes to two variants in flight");
            SceneManager.Load(4);
            Check(ShaderWarmup.entries == 13, "later scene still gets its own batch member");
            File.WriteAllText(path, "4\t4\tFirst\t00000300\tREJECT\n4\t4\tFirst\t00000300\tINVALID\n" + shared);
            Check(Start(enabled) == "taa" && ShaderWarmup.entries == 11, "rejected variant cannot block its batch");
            SceneManager.Load(2);
            Check(ShaderWarmup.entries == 11, "rejected variant cannot force repeat submissions");
            string ranked = "4\t4\tFirst\t00000300\tCOMMON\n";
            for (int i = 0; i < 127; ++i)
                ranked += $"4\t4\tUnloaded\t00000300\tK{i}\n";
            File.WriteAllText(path, ranked + "4\t4\tFirst\t00000300\tRARE\n");
            Check(Start(enabled) == "taa" && ShaderWarmup.entries == 2 && ShaderWarmup.calls == 2,
                  "do not promote rare variants into a highly ranked batch");
            string many = "";
            for (int i = 0; i < 2100; ++i) many += $"4\t4\tFirst\t00000300\tK{i}\n";
            File.WriteAllText(path, plan + many);
            Check(Start(enabled) == "taa" && ShaderWarmup.entries == 2048, "cap queued startup requests");
            SceneManager.Load(2);
            Check(ShaderWarmup.entries == 2072, "cap queued scene requests");
            SceneManager.Load(2);
            SceneManager.Load(2);
            Check(ShaderWarmup.entries == 2102, "resume batches on the next eligible load");
            const string once = "-foy-prepare-shaders";
            Environment.command = new[] { "app", once, jobs, "0" };
            int loads = global::UnityEngine.Resources.loads;
            Check(Start(enabled) == "taa" && ShaderWarmup.entries == 0 &&
                  global::UnityEngine.Resources.loads == loads, "no forced fallback to dummy geometry");
            Environment.command = new[] { "app", once, jobs, "1" };
            ShaderWarmup.cost = 2.5;
            Check(Start(Config("fxaa")) == "fxaa" && ShaderWarmup.entries == 2102,
                  "one-time preparation can finish the full list despite startup limits");
            first.id += 100;
            SceneManager.Load(2);
            Check(ShaderWarmup.entries == 2103, "one-time preparation keeps the scene time limit");
            ShaderWarmup.cost = 0;
            Environment.command = null;
            Check(Start(Config("fxaa")) == "fxaa" && ShaderWarmup.entries == 0, "one launch only");
            foreach (string invalid in new[] { "", "bad", plan + "1\t4\tWrong\t00000000\t\n",
                     plan.Replace("01010400", "01010401"),
                     plan.Replace("00000300", "00000304"), plan.Replace("00000300", "000c0300"),
                     plan.Replace("00000300", "00010300") })
            {
                File.WriteAllText(path, invalid);
                Check(Start(enabled) == "taa" && ShaderWarmup.calls == 0, "do not submit an invalid plan");
            }
        }
    }
}
