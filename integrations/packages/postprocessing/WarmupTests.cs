// Stand-ins for exercising the actual startup and scene-load code without a GPU.
using System;
using System.Collections.Generic;
using System.IO;
using UnityEngine.SceneManagement;
using UnityEngine.Experimental.Rendering;
using Catalog = UnityEngine.Resources;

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
        public static readonly Dictionary<string, Shader> assets = new Dictionary<string, Shader>();
        public static readonly List<string> requests = new List<string>();
        public static double cost;
        public static string throwing;
        public static T Load<T>(string path)
        {
            const string prefix = "unityportshaderwarmup/";
            if (typeof(T) != typeof(Shader) || !path.StartsWith(prefix, StringComparison.Ordinal)) throw new Exception();
            string key = path.Substring(prefix.Length);
            requests.Add(key);
            Time.realtimeSinceStartupAsDouble += cost;
            if (key == throwing) throw new InvalidDataException();
            assets.TryGetValue(key, out var shader);
            return (T)(object)shader;
        }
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
        internal static int calls, entries, throwOn;
        internal static double cost;
        internal static ShaderWarmupSetup last;
        internal static ShaderVariantCollection.ShaderVariant variant;
        public static void WarmupShaderFromCollection(ShaderVariantCollection collection, Shader shader,
                                                       ShaderWarmupSetup setup)
        {
            if (collection.current.shader != shader) throw new Exception();
            if (calls + 1 == throwOn) throw new InvalidOperationException();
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
    static class Bridge
    {
        internal static int decision, begins, total, force, batch, ends, success;
        internal static bool missingBegin, missingProgress, missingEnd;
        internal static readonly List<int> progress = new List<int>();
        internal static void Restart()
        {
            begins = total = force = batch = ends = 0;
            success = -1;
            progress.Clear();
        }
    }

    public static partial class RuntimeUtilities
    {
        internal static int Failures => s_WarmFailed;
        internal static int Limits => s_WarmLimited;
        internal static bool Automatic => s_WarmAutomatic;
        internal static bool Full => s_WarmFull;

        static int UnityPortBeginShaderPreparation(int total, int force, int batch)
        {
            ++Bridge.begins;
            if (Bridge.missingBegin) throw new EntryPointNotFoundException();
            Bridge.total = total;
            Bridge.force = force;
            Bridge.batch = batch;
            return Bridge.decision;
        }

        static void UnityPortShaderPreparationProgress(int submitted)
        {
            if (Bridge.missingProgress) throw new EntryPointNotFoundException();
            Bridge.progress.Add(submitted);
        }

        static void UnityPortEndShaderPreparation(int success)
        {
            ++Bridge.ends;
            Bridge.success = success;
            if (Bridge.missingEnd) throw new EntryPointNotFoundException();
        }
    }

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
            const string enabled = "{\"version\":1,\"aa\":\"metalfx\",\"prewarm\":true}";
            const string plan = "4\t4\tFirst\t0000030001010400\tLIGHT WIND\t0000\n" +
                                "16\t8\tSecond\t00000300\t\t8191\n";
            string path = Path.Combine(app, "Resources/UnityPortWarmup.tsv");
            var first = new Shader { name = "First", id = 14 };
            var second = new Shader { name = "Second", id = 73 };
            Catalog.assets["0000"] = first;
            var twin = new Shader { name = "First", id = 81 };
            Catalog.assets["0012"] = twin;
            string Requested() => string.Join(",", Catalog.requests);
            string Start(string value)
            {
                RuntimeUtilities.Restart();
                Bridge.Restart();
                ShaderWarmup.calls = ShaderWarmup.entries = 0;
                Catalog.requests.Clear();
                Object.destroyed = 0;
                File.WriteAllText(file, value);
                return RuntimeUtilities.LocalAntialiasing();
            }
            Check(Start(enabled) == "metalfx" && ShaderWarmup.calls == 0 && Bridge.begins == 0,
                  "missing plan does not affect AA or claim preparation");
            File.WriteAllText(path, plan);
            foreach (string value in new[] {
                "{\"version\":1,\"aa\":\"metalfx\",\"prewarm\":\"true\"}",
                "{\"version\":1,\"aa\":\"metalfx\",\"prewarm\":1}",
                "{\"version\":1,\"aa\":\"metalfx\",\"prewarm\":null}",
                "{\"version\":1,\"aa\":\"metalfx\",\"hang_reports\":1}",
                "{\"version\":1,\"aa\":\"metalfx\",\"hang_reports\":\"true\"}",
                "{\"version\":1,\"aa\":\"metalfx\",\"hang_reports\":null}",
                "{\"version\":1,\"aa\":\"metalfx\",\"hang_reports\":false,\"hang\\u005freports\":true}",
                "{\"version\":1,\"prewarm\":true,\"prew\\u0061rm\":true}",
                "{\"version\":1,\"aa\":\"off\",\"aa\":\"metalfx\"}",
                "{\"version\":1,\"aa\":\"x\",\"prewarm\":true}",
                "{\"version\":true,\"aa\":\"metalfx\",\"prewarm\":true}",
                "{\"version\":1,\"aa\":\"metalfx\",\"prewarm\":true,}"
            }) Check(Start(value) == "game" && ShaderWarmup.calls == 0, "reject malformed combined setting");
            Check(Start(Config("metalfx")) == "metalfx" && ShaderWarmup.calls == 0 &&
                  Catalog.requests.Count == 0 && Bridge.begins == 0, "no shader load when disabled or invalid");
            Check(Start("{\"prewarm\":false,\"aa\":\"metalfx\",\"version\":1}") == "metalfx" &&
                  ShaderWarmup.calls == 0, "explicit off keeps AA");
            Check(Start("{\"prew\\u0061rm\":true,\"aa\":\"game\",\"version\":1}") == "game" &&
                  ShaderWarmup.calls == 1, "warmup independent of AA override");
            Check(Start("{\"version\":1,\"hang_reports\":true,\"aa\":\"metalfx\"}") == "metalfx" &&
                  ShaderWarmup.calls == 0, "native reporting does not enable warmup");
            Check(Start("{\"version\":1,\"aa\":\"fxaa\",\"hang_reports\":true,\"prewarm\":true}") == "fxaa" &&
                  ShaderWarmup.calls == 1, "all optional settings can coexist");
            Check(Start("{\"hang\\u005freports\":false,\"prewarm\":true,\"aa\":\"smaa\",\"version\":1}") == "smaa" &&
                  ShaderWarmup.calls == 1, "native reporting does not disable rendering settings");
            Check(Start(enabled) == "metalfx" && ShaderWarmup.calls == 1 && Object.destroyed == 1,
                  "one available variant and temporary collection released");
            Check(Requested() == "0000,8191" && ShaderWarmup.variant.shader == first &&
                  RuntimeUtilities.Failures == 1, "resolve precise catalog paths and count a missing shader");
            var decl = ShaderWarmup.last.vdecl;
            Check(decl.Length == 2 && decl[0].dimension == 3 && decl[1].attribute == VertexAttribute.Normal &&
                  decl[1].format == VertexAttributeFormat.Float16 && decl[1].stream == 0 &&
                  ShaderWarmup.variant.pass == PassType.ForwardBase && ShaderWarmup.variant.keywords.Length == 2,
                  "match layout, pass and keywords");
            RuntimeUtilities.LocalAntialiasing();
            Catalog.assets["8191"] = second;
            Catalog.requests.Clear();
            SceneManager.Load(-1);
            SceneManager.Load(3);
            Check(Catalog.requests.Count == 0, "no lookups for unrelated scene masks");
            SceneManager.Load(2);
            Check(ShaderWarmup.calls == 1 && Requested() == "0000", "no repeat or unrelated work");
            SceneManager.Load(4);
            Check(ShaderWarmup.calls == 2 && ShaderWarmup.variant.keywords.Length == 0 &&
                  ShaderWarmup.variant.pass == PassType.ShadowCaster, "late arrival with empty keywords");
            second.id = 75;
            SceneManager.Load(4);
            Check(ShaderWarmup.calls == 3, "new instance after unload");
            SceneManager.Load(2);
            Check(ShaderWarmup.calls == 3, "a different asset with the same name is never a fallback");
            Catalog.assets["0000"] = new Shader { name = "First", id = -43 };
            SceneManager.Load(2);
            Check(ShaderWarmup.calls == 4 && ShaderWarmup.variant.shader == Catalog.assets["0000"],
                  "a new instance of the same catalog entry is eligible");
            Catalog.assets["0000"] = first;
            File.WriteAllText(path, plan + "4\t4\tFirst\t0000030001010400\tOTHER\t0012\n");
            Check(Start(enabled) == "metalfx" && ShaderWarmup.calls == 3 && ShaderWarmup.entries == 3 &&
                  ShaderWarmup.variant.shader == twin && Requested() == "0000,8191,0012",
                  "same-name assets with matching layouts require separate submissions");
            File.WriteAllText(path, plan);
            Catalog.assets["0000"] = new Shader { name = "first", id = 78 };
            Check(Start(enabled) == "metalfx" && RuntimeUtilities.Failures == 1 && ShaderWarmup.entries == 1 &&
                  ShaderWarmup.variant.shader == second, "require an ordinal name match at the exact catalog key");
            Catalog.assets.Remove("0000");
            Check(Start(enabled) == "metalfx" && RuntimeUtilities.Failures == 1 && ShaderWarmup.entries == 1 &&
                  ShaderWarmup.variant.shader == second, "an unavailable exact key cannot fall back to another copy");
            Catalog.assets["0000"] = first;
            Catalog.throwing = "0000";
            Check(Start(enabled) == "metalfx" && RuntimeUtilities.Failures == 1 && ShaderWarmup.entries == 1 &&
                  ShaderWarmup.variant.shader == second, "one resource exception does not block another asset");
            Catalog.throwing = null;
            Catalog.cost = 2.5;
            Check(Start(enabled) == "metalfx" && ShaderWarmup.calls == 0 && Requested() == "0000" &&
                  RuntimeUtilities.Limits == 1, "slow lookup can consume the startup budget");
            Catalog.cost = 0;
            ShaderWarmup.cost = 2.5;
            Check(Start(enabled) == "metalfx" && ShaderWarmup.calls == 1 && Requested() == "0000",
                  "limit cold work before resolving the next asset");
            ShaderWarmup.cost = 0;
            SystemInfo.graphicsDeviceType = GraphicsDeviceType.Other;
            Check(Start(enabled) == "metalfx" && ShaderWarmup.calls == 0 && Bridge.begins == 0, "skip non-Metal player");
            SystemInfo.graphicsDeviceType = GraphicsDeviceType.Metal;
            first.isSupported = false;
            Check(Start(enabled) == "metalfx" && ShaderWarmup.calls == 1, "skip unsupported shader");
            first.isSupported = true;
            string shared = "";
            for (int i = 0; i < 10; ++i)
                shared += $"4\t4\tFirst\t00000300\tK{i}\t0000\n";
            File.WriteAllText(path, shared + plan);
            Check(Start(enabled) == "metalfx" && ShaderWarmup.calls == 4 && ShaderWarmup.entries == 12,
                  "batch only variants for the same shader and declaration");
            Check(Requested() == "0000,8191", "cache each lookup across batches and layouts");
            SceneManager.Load(2);
            Check(ShaderWarmup.entries == 12, "one submission per warmed row");
            Catalog.assets.Remove("0000");
            shared += "16\t8\tFirst\t00000300\t\t0000\n";
            File.WriteAllText(path, shared + plan);
            Start(enabled);
            Check(Requested() == "0000,8191" && RuntimeUtilities.Failures == 1,
                  "cache a missing key only within one invocation");
            Catalog.assets["0000"] = first;
            Catalog.requests.Clear();
            SceneManager.Load(2);
            Check(ShaderWarmup.entries == 12 && Requested() == "0000", "ignore unrelated scene members of a batch");
            Check(ShaderWarmup.calls == 7, "limit scene changes to two variants in flight");
            SceneManager.Load(4);
            Check(ShaderWarmup.entries == 13, "later scene still gets its own batch member");
            File.WriteAllText(path, "4\t4\tFirst\t00000300\tREJECT\t0000\n4\t4\tFirst\t00000300\tINVALID\t0000\n" + shared);
            Check(Start(enabled) == "metalfx" && ShaderWarmup.entries == 11, "rejected variant cannot block its batch");
            SceneManager.Load(2);
            Check(ShaderWarmup.entries == 11, "rejected variant cannot force repeat submissions");
            string ranked = "4\t4\tFirst\t00000300\tCOMMON\t0000\n";
            for (int i = 0; i < 127; ++i)
                ranked += $"4\t4\tUnloaded\t00000300\tK{i}\t0200\n";
            File.WriteAllText(path, ranked + "4\t4\tFirst\t00000300\tRARE\t0000\n");
            Check(Start(enabled) == "metalfx" && ShaderWarmup.entries == 2 && ShaderWarmup.calls == 2,
                  "do not promote rare variants into a highly ranked batch");
            File.WriteAllText(path, plan + "16\t4\tFirst\t0000030001010400\tRARE\t0000\n");
            Start(enabled);
            Catalog.requests.Clear();
            Catalog.cost = 0.3;
            SceneManager.Load(4);
            Check(Requested() == "8191" && RuntimeUtilities.Limits == 1,
                  "an unrelated row cannot move a lower priority asset ahead of the first matching row");
            Catalog.cost = 0;
            string many = "";
            for (int i = 0; i < 2100; ++i) many += $"4\t4\tFirst\t00000300\tK{i}\t0000\n";
            File.WriteAllText(path, plan + many);
            Check(Start(enabled) == "metalfx" && ShaderWarmup.entries == 2048, "cap queued startup requests");
            SceneManager.Load(2);
            Check(ShaderWarmup.entries == 2072, "cap queued scene requests");
            SceneManager.Load(2);
            SceneManager.Load(2);
            Check(ShaderWarmup.entries == 2102, "resume batches on the next eligible load");
            const string once = "-unity-port-prepare-shaders";
            Environment.command = new[] { "app", once, jobs, "0" };
            Check(Start(enabled) == "metalfx" && ShaderWarmup.entries == 0 &&
                  Catalog.requests.Count == 0 && Bridge.begins == 0 && !RuntimeUtilities.Full,
                  "no forced fallback to dummy geometry");
            Environment.command = new[] { "app", once, jobs, "1" };
            ShaderWarmup.cost = 2.5;
            Bridge.decision = 1;
            Check(Start(Config("fxaa")) == "fxaa" && ShaderWarmup.entries == 2102,
                  "one-time preparation can finish the full list despite startup limits");
            Check(Bridge.force == 1 && Bridge.begins == 1 && Bridge.ends == 1 && Bridge.success == 1 &&
                  RuntimeUtilities.Full && !RuntimeUtilities.Automatic && Bridge.progress[^1] == 2102,
                  "explicit preparation overrides disabled preference");
            int reports = Bridge.progress.Count;
            first.id += 100;
            SceneManager.Load(2);
            Check(ShaderWarmup.entries == 2103 && Bridge.progress.Count == reports && Bridge.ends == 1,
                  "one-time preparation keeps the scene time limit and stops progress");
            Bridge.decision = 0;
            Check(Start(enabled) == "metalfx" && RuntimeUtilities.Full && !RuntimeUtilities.Automatic &&
                  ShaderWarmup.entries == 2102 && Bridge.ends == 1, "manual full pass even without a store");
            ShaderWarmup.cost = 0;
            Environment.command = null;
            Check(Start(Config("fxaa")) == "fxaa" && ShaderWarmup.entries == 0 && Bridge.begins == 0, "one launch only");
            File.WriteAllText(path, shared + plan);
            Bridge.decision = 1;
            Application.isBatchMode = true;
            ShaderWarmup.cost = 2.5;
            Check(Start(enabled) == "metalfx" && RuntimeUtilities.Full && RuntimeUtilities.Automatic &&
                  ShaderWarmup.entries == 13 && RuntimeUtilities.Limits == 0, "automatic full startup ignores the budget");
            Check(Bridge.total == 13 && Bridge.force == 0 && Bridge.batch == 1 && Bridge.ends == 1 &&
                  Bridge.success == 1 && string.Join(",", Bridge.progress) == "8,11,12,13",
                  "only returned batches contribute cumulative progress");
            RuntimeUtilities.LocalAntialiasing();
            Check(Bridge.begins == 1, "one decision per launch");
            first.id += 100;
            SceneManager.Load(2);
            Check(ShaderWarmup.entries == 15 && RuntimeUtilities.Limits == 1 &&
                  Bridge.progress.Count == 4 && Bridge.ends == 1,
                  "automatic preparation cannot remove scene budgets or continue progress");
            Application.isBatchMode = false;
            Bridge.decision = 0;
            Check(Start(enabled) == "metalfx" && !RuntimeUtilities.Full && !RuntimeUtilities.Automatic &&
                  Bridge.batch == 0 && Bridge.begins == 1 && Bridge.ends == 0 && Bridge.progress.Count == 0 &&
                  ShaderWarmup.entries == 8 && RuntimeUtilities.Limits == 1, "a cache hit keeps bounded startup");
            Bridge.missingBegin = true;
            Check(Start(enabled) == "metalfx" && !RuntimeUtilities.Full && ShaderWarmup.entries == 8 &&
                  Bridge.ends == 0, "unavailable native entry keeps automatic work bounded");
            Environment.command = new[] { "app", once, jobs, "1" };
            Bridge.missingEnd = true;
            Check(Start(Config("smaa")) == "smaa" && ShaderWarmup.entries == 13 && Bridge.ends == 1 &&
                  RuntimeUtilities.Full && !RuntimeUtilities.Automatic, "missing bridge preserves explicit full pass and AA");
            Bridge.missingBegin = Bridge.missingEnd = false;
            Environment.command = null;
            ShaderWarmup.cost = 0;
            Bridge.decision = 1;
            File.WriteAllText(path, plan);
            first.isSupported = false;
            Check(Start(enabled) == "metalfx" && Bridge.ends == 1 && Bridge.success == 0 &&
                  ShaderWarmup.entries == 1 && RuntimeUtilities.Failures == 0,
                  "an unsupported row cannot be marked complete even without failures");
            first.isSupported = true;
            Catalog.throwing = "0000";
            Check(Start(enabled) == "metalfx" && Bridge.success == 0 && ShaderWarmup.entries == 1,
                  "missing resource leaves preparation incomplete");
            Catalog.throwing = null;
            ShaderWarmup.throwOn = 2;
            Check(Start(enabled) == "metalfx" && Bridge.ends == 1 && Bridge.success == 0 &&
                  string.Join(",", Bridge.progress) == "1", "thrown submission closes progress without claiming success");
            ShaderWarmup.throwOn = 0;
            Bridge.missingProgress = true;
            Check(Start(enabled) == "metalfx" && Bridge.ends == 1 && Bridge.success == 0 && ShaderWarmup.entries == 2,
                  "a broken progress bridge cannot interfere with later shader calls");
            Bridge.missingProgress = false;
            File.WriteAllText(path, plan + "4\t4\tFirst\t0000030001010400\tREJECT\t0000\n");
            Check(Start(enabled) == "metalfx" && Bridge.success == 0 && string.Join(",", Bridge.progress) == "1,2",
                  "partial batches only report accepted rows");
            foreach (string invalid in new[] { "", "bad", plan + "1\t4\tWrong\t00000000\t\t0033\n",
                     plan + plan.Replace("16\t8", "4\t8"),
                     plan + "1\t4\tWrong\t00000300\t\t0000\n",
                     plan + "1\t4\tWrong\t00000300\t\n",
                     plan + "1\t4\tWrong\t00000300\t\t0002\t0003\n",
                     plan.Replace("01010400", "01010401"),
                     plan.Replace("00000300", "00000304"), plan.Replace("00000300", "000c0300"),
                     plan.Replace("00000300", "00010300") })
            {
                File.WriteAllText(path, invalid);
                Check(Start(enabled) == "metalfx" && ShaderWarmup.calls == 0 && Catalog.requests.Count == 0 &&
                      Bridge.begins == 0 && Bridge.ends == 0,
                      "validate the whole plan before loading any asset");
            }
            foreach (string key in new[] { "", "0", "000", "00000", "-001", "+001", "0/01", "0a01",
                                            "000 ", "000\0", "00\u06601", "8192", "9999" })
            {
                File.WriteAllText(path, plan.Replace("8191", key));
                Check(Start(enabled) == "metalfx" && Catalog.requests.Count == 0,
                      "catalog IDs require exactly four ASCII digits in range");
            }
        }
    }
}
