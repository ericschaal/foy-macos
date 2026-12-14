// Optional Metal prewarming. Load only matched shader assets on demand.
// Never load a scene, renderer or material to prepare a pipeline.
using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Text;
using UnityEngine.Experimental.Rendering;
using UnityEngine.SceneManagement;

namespace UnityEngine.Rendering.PostProcessing
{
    public static partial class RuntimeUtilities
    {
        static string[][] s_WarmRows;
        static List<List<int>> s_WarmGroups;
        static long[] s_WarmMasks;
        static HashSet<long> s_WarmIds;
        static Dictionary<string, VertexAttributeDescriptor[]> s_WarmLayouts;
        // Passive counters are read only by the separate diagnostic host.
        static int s_WarmCalls, s_WarmVariants, s_WarmStartup, s_WarmFailed, s_WarmLimited;
        static bool s_WarmFull;
        static double s_WarmTime, s_WarmMax;

        // Without positive parallel PSO jobs this player can run the actual
        // vertex programs on zero-filled dummy geometry. Never take that path.
        internal static bool HasParallelWarmup(string[] argv)
        {
            const string option = "-max-async-pso-job-count";
            bool found = false;
            for (int i = 1; i < argv.Length; ++i)
            {
                if (!string.Equals(argv[i], option, StringComparison.OrdinalIgnoreCase) &&
                    !string.Equals(argv[i], "-" + option, StringComparison.OrdinalIgnoreCase)) continue;
                if (found || ++i >= argv.Length ||
                    !int.TryParse(argv[i], NumberStyles.None, CultureInfo.InvariantCulture, out int jobs) ||
                    jobs < 1) return false;
                found = true;
            }
            return found;
        }

        static void BeginWarmup(string dataPath)
        {
            try
            {
                string[] args = Environment.GetCommandLineArgs();
                s_WarmFull = Array.IndexOf(args, "-foy-prepare-shaders") > 0;
                if (!s_Prewarm && !s_WarmFull) return;
                if (!HasParallelWarmup(args) || SystemInfo.graphicsDeviceType != GraphicsDeviceType.Metal) return;
                double start = Time.realtimeSinceStartupAsDouble;
                var bundle = GameBundle(dataPath);
                if (bundle == null) return;
                var file = new FileInfo(Path.Combine(bundle.FullName, "Contents/Resources/FOYWarmup.tsv"));
                if (!file.Exists || file.Length <= 0 || file.Length > 1024 * 1024 ||
                    (file.Attributes & FileAttributes.ReparsePoint) != 0) return;
                string[] lines = File.ReadAllLines(file.FullName, new UTF8Encoding(false, true));
                if (lines.Length == 0 || lines.Length > 8192) return;
                var rows = new string[lines.Length][];
                var masks = new long[lines.Length];
                var layouts = new Dictionary<string, VertexAttributeDescriptor[]>(StringComparer.Ordinal);
                var batches = new List<List<int>>();
                var open = new Dictionary<string, List<int>>(StringComparer.Ordinal);
                for (int i = 0; i < lines.Length; ++i)
                {
                    if (lines[i].Length > 1024) return;
                    string[] row = lines[i].Split('\t');
                    if (row.Length != 5 || row[2].Length == 0 ||
                        !long.TryParse(row[0], NumberStyles.None, CultureInfo.InvariantCulture, out long mask) ||
                        mask <= 0 || !(row[1] == "0" || row[1] == "4" || row[1] == "5" || row[1] == "8")) return;
                    if (!layouts.ContainsKey(row[3]))
                    {
                        var decl = WarmLayout(row[3]);
                        if (decl == null) return;
                        layouts.Add(row[3], decl);
                    }
                    rows[i] = row;
                    masks[i] = mask;
                    // A Unity warmup submission takes exactly one shader and
                    // one vertex declaration. Keep the highest ranked group
                    // first and limit each call to eight variants.
                    string key = row[2] + "\t" + row[3];
                    if (!open.TryGetValue(key, out var batch) || batch.Count == 8 || i - batch[0] >= 128)
                    {
                        open[key] = batch = new List<int>(8);
                        batches.Add(batch);
                    }
                    batch.Add(i);
                }
                // The resource keys refer to the shaders already in the
                // signed game data, including shaders from unvisited scenes.
                var assets = global::UnityEngine.Resources.LoadAll<Shader>("foyshaderwarmup");
                if (assets.Length == 0) { ++s_WarmFailed; return; }
                s_WarmRows = rows;
                s_WarmGroups = batches;
                s_WarmMasks = masks;
                s_WarmLayouts = layouts;
                s_WarmIds = new HashSet<long>();
                SceneManager.sceneLoaded += WarmScene;
                WarmResident(-1, start);
                GC.KeepAlive(assets);
                s_WarmStartup = s_WarmCalls;
            }
            catch (Exception)
            {
                // Optional optimization. Keep AA and the ordinary rendering path.
                ++s_WarmFailed;
            }
        }

        static VertexAttributeDescriptor[] WarmLayout(string hex)
        {
            if (hex.Length == 0 || hex.Length % 8 != 0 || hex.Length > 14 * 8) return null;
            var attributes = new VertexAttributeDescriptor[hex.Length / 8];
            int last = -1;
            for (int i = 0; i < attributes.Length; ++i)
            {
                if (!uint.TryParse(hex.Substring(i * 8, 8), NumberStyles.HexNumber,
                                    CultureInfo.InvariantCulture, out uint value)) return null;
                int channel = (int)(value >> 24), format = (int)(value >> 16) & 255;
                int width = (int)(value >> 8) & 255, stream = (int)value & 255;
                if (channel <= last || channel > 13 || (i == 0 && channel != 0) || format > 11 ||
                    width < 1 || width > 4 || stream != 0) return null;
                int bytes = format == 0 || format >= 10 ? 4 :
                            format == 1 || format == 4 || format == 5 || format >= 8 ? 2 : 1;
                if (width * bytes % 4 != 0) return null;
                attributes[i] = new VertexAttributeDescriptor((VertexAttribute)channel,
                    (VertexAttributeFormat)format, width, stream);
                last = channel;
            }
            return attributes;
        }

        static void WarmScene(Scene scene, LoadSceneMode mode)
        {
            int index = scene.buildIndex;
            if (index < 0 || index >= 63) return;
            long bit = 1L << index;
            foreach (long mask in s_WarmMasks)
                if ((mask & bit) != 0)
                {
                    WarmResident(bit, Time.realtimeSinceStartupAsDouble);
                    return;
                }
        }

        static void WarmBatch(Shader shader, ShaderVariantCollection collection, List<long> pending,
                              int start, int end)
        {
            collection.Clear();
            int accepted = 0;
            for (int j = start; j < end; ++j)
            {
                long key = pending[j];
                var row = s_WarmRows[(int)(key >> 32)];
                string[] keywords = row[4].Length == 0 ? Array.Empty<string>() : row[4].Split(' ');
                try
                {
                    var variant = new ShaderVariantCollection.ShaderVariant(shader, (PassType)(row[1][0] - '0'), keywords);
                    if (collection.Add(variant)) pending[start + accepted++] = key;
                    else ++s_WarmFailed;
                }
                catch (ArgumentException) { ++s_WarmFailed; }
            }
            if (accepted == 0) return;
            if (collection.variantCount != accepted)
            {
                ++s_WarmFailed;
                return;
            }
            var first = s_WarmRows[(int)(pending[start] >> 32)];
            var setup = new ShaderWarmupSetup { vdecl = s_WarmLayouts[first[3]] };
            ShaderWarmup.WarmupShaderFromCollection(collection, shader, setup);
            // Keep no shader references past scene unload. A different instance
            // of the same shader is eligible on a later load.
            for (int j = 0; j < accepted; ++j) s_WarmIds.Add(pending[start + j]);
            ++s_WarmCalls;
            s_WarmVariants += accepted;
        }

        static void WarmResident(long mask, double start)
        {
            // No renderer traversal, no material clones, no graphics state changes.
            // Only an explicit, one-launch preparation can wait through
            // the entire cold list. Scene callbacks always stay bounded.
            bool full = mask == -1 && s_WarmFull;
            double deadline = full ? double.PositiveInfinity : start + (mask == -1 ? 2.0 : 0.25);
            int batchSize = mask == -1 ? 8 : 2;
            // A fast submitter can enqueue more work than the driver can
            // finish before play. Bound both elapsed time and queued work.
            int limit = full ? int.MaxValue : s_WarmVariants + (mask == -1 ? 2048 : 24);
            ShaderVariantCollection collection = null;
            try
            {
                var shaders = new Dictionary<string, List<Shader>>(StringComparer.Ordinal);
                foreach (var shader in global::UnityEngine.Resources.FindObjectsOfTypeAll<Shader>())
                {
                    if (!shader) continue;
                    string name = shader.name;
                    if (!shaders.TryGetValue(name, out var group)) shaders.Add(name, group = new List<Shader>());
                    group.Add(shader);
                }
                var pending = new List<long>(8);
                foreach (var batch in s_WarmGroups)
                {
                    var first = s_WarmRows[batch[0]];
                    if (!shaders.TryGetValue(first[2], out var group)) continue;
                    // Duplicate names may have different passes. The builder includes
                    // only combinations supported by all definitions of a name.
                    foreach (var shader in group)
                    {
                        uint id = (uint)shader.GetInstanceID();
                        pending.Clear();
                        foreach (int i in batch)
                        {
                            long key = ((long)i << 32) | id;
                            if ((s_WarmMasks[i] & mask) != 0 && !s_WarmIds.Contains(key)) pending.Add(key);
                        }
                        // Stage loading can still block the caller. During a
                        // transition check time again after every two variants.
                        for (int j = 0; j < pending.Count; j += batchSize)
                        {
                            int remaining = limit - s_WarmVariants;
                            if (remaining <= 0 || Time.realtimeSinceStartupAsDouble >= deadline)
                            {
                                ++s_WarmLimited;
                                return;
                            }
                            if (!shader.isSupported) break;
                            if (!collection) collection = new ShaderVariantCollection();
                            int end = Math.Min(j + Math.Min(batchSize, remaining), pending.Count);
                            WarmBatch(shader, collection, pending, j, end);
                            if (end < pending.Count && end < j + batchSize)
                            {
                                ++s_WarmLimited;
                                return;
                            }
                        }
                    }
                }
            }
            catch (Exception)
            {
                ++s_WarmFailed;
            }
            finally
            {
                if (collection) global::UnityEngine.Object.Destroy(collection);
                double elapsed = Time.realtimeSinceStartupAsDouble - start;
                s_WarmTime += elapsed;
                s_WarmMax = Math.Max(s_WarmMax, elapsed);
            }
        }
    }
}
