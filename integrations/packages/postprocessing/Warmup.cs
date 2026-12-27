// Optional Metal prewarming. Load only matched shader assets on demand.
// Never load a scene, renderer or material to prepare a pipeline.
using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Runtime.InteropServices;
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
        static bool s_WarmFull, s_WarmAutomatic;
        static double s_WarmTime, s_WarmMax;

#if UNITY_STANDALONE_OSX
        [DllImport("__Internal")]
        private static extern int UnityPortBeginShaderPreparation(int total, int force, int batch);
        [DllImport("__Internal")]
        private static extern void UnityPortShaderPreparationProgress(int submitted);
        [DllImport("__Internal")]
        private static extern void UnityPortEndShaderPreparation(int success);
#endif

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

        static void BeginWarmup(string dataPath, bool prewarm)
        {
            try
            {
                string[] args = Environment.GetCommandLineArgs();
                bool force = Array.IndexOf(args, "-unity-port-prepare-shaders") > 0;
                if (!prewarm && !force) return;
                if (!HasParallelWarmup(args) || SystemInfo.graphicsDeviceType != GraphicsDeviceType.Metal) return;
                double start = Time.realtimeSinceStartupAsDouble;
                var bundle = GameBundle(dataPath);
                if (bundle == null) return;
                var file = new FileInfo(Path.Combine(bundle.FullName, "Contents/Resources/UnityPortWarmup.tsv"));
                if (!file.Exists || file.Length <= 0 || file.Length > 1024 * 1024 ||
                    (file.Attributes & FileAttributes.ReparsePoint) != 0) return;
                string[] lines = File.ReadAllLines(file.FullName, new UTF8Encoding(false, true));
                if (lines.Length == 0 || lines.Length > 8192) return;
                var rows = new string[lines.Length][];
                var masks = new long[lines.Length];
                var layouts = new Dictionary<string, VertexAttributeDescriptor[]>(StringComparer.Ordinal);
                var names = new Dictionary<string, string>(StringComparer.Ordinal);
                var requests = new HashSet<string>(StringComparer.Ordinal);
                var batches = new List<List<int>>();
                var open = new Dictionary<string, List<int>>(StringComparer.Ordinal);
                for (int i = 0; i < lines.Length; ++i)
                {
                    if (lines[i].Length > 1024) return;
                    string[] row = lines[i].Split('\t');
                    if (row.Length != 6 || row[2].Length == 0 ||
                        !long.TryParse(row[0], NumberStyles.None, CultureInfo.InvariantCulture, out long mask) ||
                        mask <= 0 || !(row[1] == "0" || row[1] == "4" || row[1] == "5" || row[1] == "8")) return;
                    string asset = row[5];
                    if (asset.Length != 4 || string.CompareOrdinal(asset, "8191") > 0) return;
                    foreach (char c in asset) if (c < '0' || c > '9') return;
                    if (names.TryGetValue(asset, out var name) && name != row[2]) return;
                    // A request used by several scenes has one combined mask.
                    if (!requests.Add(lines[i].Substring(row[0].Length + 1))) return;
                    names[asset] = row[2];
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
                    string key = asset + "\t" + row[3];
                    if (!open.TryGetValue(key, out var batch) || batch.Count == 8 || i - batch[0] >= 128)
                    {
                        open[key] = batch = new List<int>(8);
                        batches.Add(batch);
                    }
                    batch.Add(i);
                }
                s_WarmRows = rows;
                s_WarmGroups = batches;
                s_WarmMasks = masks;
                s_WarmLayouts = layouts;
                s_WarmIds = new HashSet<long>();
                SceneManager.sceneLoaded += WarmScene;
                bool native = false;
                try { native = UnityPortBeginShaderPreparation(rows.Length, force ? 1 : 0, Application.isBatchMode ? 1 : 0) == 1; }
                catch (Exception) { } // Older entries can still use the launch flag.
                s_WarmAutomatic = native && !force;
                s_WarmFull = force || native;
                bool complete = false;
                try
                {
                    WarmRequests(-1, start, s_WarmFull, native);
                    s_WarmStartup = s_WarmCalls;
                    complete = s_WarmFull && WarmComplete();
                }
                finally
                {
                    if (s_WarmFull)
                    {
                        try { UnityPortEndShaderPreparation(complete ? 1 : 0); }
                        catch (Exception) { } // Completion tracking must never prevent play.
                    }
                }
            }
            catch (Exception)
            {
                // Optional optimization. Keep the ordinary rendering path.
                ++s_WarmFailed;
            }
        }

        static bool WarmComplete()
        {
            int total = s_WarmRows.Length;
            if (s_WarmFailed != 0 || s_WarmLimited != 0 || s_WarmVariants != total || s_WarmIds.Count != total)
                return false;
            // Count each planned row exactly once, even if a shader instance changed.
            var seen = new bool[total];
            foreach (long key in s_WarmIds)
            {
                int row = (int)(key >> 32);
                if ((uint)row >= (uint)total || seen[row]) return false;
                seen[row] = true;
            }
            return true;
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

        // Scene callbacks and the lab's later scans never report startup progress.
        static void WarmResident(long mask, double start) => WarmRequests(mask, start, false, false);

        static void WarmRequests(long mask, double start, bool full, bool progress)
        {
            // No renderer traversal, no material clones, no graphics state changes.
            double deadline = full ? double.PositiveInfinity : start + (mask == -1 ? 2.0 : 0.25);
            int batchSize = mask == -1 ? 8 : 2;
            // A fast submitter can enqueue more work than the driver can
            // finish before play. Bound both elapsed time and queued work.
            int limit = full ? int.MaxValue : s_WarmVariants + (mask == -1 ? 2048 : 24);
            ShaderVariantCollection collection = null;
            try
            {
                // A batch can include rows for different scenes. Rank each
                // batch by its first relevant row before loading any assets.
                var ranked = new List<int>[s_WarmRows.Length];
                foreach (var batch in s_WarmGroups)
                {
                    foreach (int i in batch)
                        if ((s_WarmMasks[i] & mask) != 0) { ranked[i] = batch; break; }
                }
                // Catalog IDs select exact assets even when names collide.
                // Cache successes and failures only for the current load.
                var shaders = new Dictionary<string, Shader>(StringComparer.Ordinal);
                var pending = new List<long>(8);
                foreach (var batch in ranked)
                {
                    if (batch == null) continue;
                    var first = s_WarmRows[batch[0]];
                    string asset = first[5];
                    if (!shaders.TryGetValue(asset, out var shader))
                    {
                        if (s_WarmVariants >= limit || Time.realtimeSinceStartupAsDouble >= deadline)
                        {
                            ++s_WarmLimited;
                            return;
                        }
                        try { shader = global::UnityEngine.Resources.Load<Shader>("unityportshaderwarmup/" + asset); }
                        catch (Exception) { shader = null; }
                        if (!shader || shader.name != first[2])
                        {
                            shader = null;
                            ++s_WarmFailed;
                        }
                        shaders.Add(asset, shader);
                    }
                    if (!shader) continue;
                    uint id = (uint)shader.GetInstanceID();
                    pending.Clear();
                    foreach (int i in batch)
                    {
                        long key = ((long)i << 32) | id;
                        if ((s_WarmMasks[i] & mask) != 0 && !s_WarmIds.Contains(key)) pending.Add(key);
                    }
                    // Time spent loading the shader counts against the same
                    // deadline as submission. Recheck between every call.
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
                        int before = s_WarmVariants;
                        WarmBatch(shader, collection, pending, j, end);
                        if (progress && s_WarmVariants > before)
                        {
                            try { UnityPortShaderPreparationProgress(s_WarmVariants); }
                            catch (Exception) { progress = false; ++s_WarmFailed; }
                        }
                        if (end < pending.Count && end < j + batchSize)
                        {
                            ++s_WarmLimited;
                            return;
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
