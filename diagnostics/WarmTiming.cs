// Optional, passive Update-to-Update timings for a disposable private world.
using System;
using System.Collections.Generic;
using System.Reflection;
using System.Text;
using Unity.Profiling;
using UnityEngine;
using UnityEngine.Profiling;

namespace FoyDiagnostics
{
    public sealed partial class StartupProbe
    {
        WarmTiming warmTiming;

        void ObserveWarmup(string stage)
        {
            // Read only the optional package's counters, never invoke warmup.
            if (!hostTest) return;
            try
            {
                var type = typeof(UnityEngine.Rendering.PostProcessing.RuntimeUtilities);
                const BindingFlags flags = BindingFlags.Static | BindingFlags.NonPublic;
                object Read(string name) => type.GetField(name, flags)?.GetValue(null);
                if (!(Read("s_Prewarm") is bool enabled)) return;
                int rows = (Read("s_WarmRows") as Array)?.Length ?? 0;
                bool full = Read("s_WarmFull") is bool once && once;
                bool automatic = Read("s_WarmAutomatic") is bool first && first;
                var indices = new HashSet<int>();
                if (Read("s_WarmIds") is HashSet<long> ids)
                    foreach (long id in ids) indices.Add((int)(id >> 32));
                Emit("shader_warmup", $"\"stage\":\"{stage}\",\"enabled\":{Bool(enabled || full)},\"rows\":{rows}," +
                    $"\"prepare\":{Bool(full)},\"automatic\":{Bool(automatic)},\"submitted_rows\":{indices.Count}," +
                    $"\"startup\":{Read("s_WarmStartup")},\"calls\":{Read("s_WarmCalls")}," +
                    $"\"variants\":{Read("s_WarmVariants") ?? Read("s_WarmCalls")}," +
                    $"\"failed\":{Read("s_WarmFailed")},\"limited\":{Read("s_WarmLimited")}," +
                    $"\"total_ms\":{Number((double)Read("s_WarmTime") * 1000)}," +
                    $"\"longest_ms\":{Number((double)Read("s_WarmMax") * 1000)}");
            }
            catch (Exception) { Emit("probe_error", "\"stage\":\"shader_warmup\""); }
        }

        void BeginWarmTiming(bool isolated)
        {
            if (isolated && hostTest && Environment.GetEnvironmentVariable("FOY_PROBE_WARM_TIMING") == "1")
                warmTiming = new WarmTiming();
        }

        // Call before Status(). An interval that includes character activation
        // belongs to loading. The first ready-world observation starts control.
        void TickWarmTiming(double now)
        {
            if (warmTiming == null) return;
            int phase = hostStep != "world" ? 0 : readySince == 0 ? 1 : 2;
            warmTiming.Tick(phase, now);
        }

        void EndWarmTiming()
        {
            var timing = warmTiming;
            if (timing == null) return;
            warmTiming = null;
            timing.Close();
            Emit("warm_timing", timing.Fields(reload));
        }

        sealed class WarmTiming
        {
            // Fixed buffer, no per-frame logging, sorting, heap allocation or GPU readbacks.
            readonly int[] micros = new int[131072];
            readonly Phase[] phases = { new Phase(), new Phase(), new Phase() };
            readonly ProfilerRecorder[] recorders = {
                Start("Shader.CreateGPUProgram"),
                Start("Shader.CompileGPUProgram"),
                Start("GpuProgramMetal.CreateCachedPipelineAsync")
            };
            int count, phase, previousFrame = -1;
            double first, last;
            bool incomplete;

            static ProfilerRecorder Start(string name)
            {
                var recorder = default(ProfilerRecorder);
                try
                {
                    recorder = new ProfilerRecorder(name, 1,
                        ProfilerRecorderOptions.Default | ProfilerRecorderOptions.StartImmediately);
                    if (recorder.Valid && recorder.IsRunning &&
                        recorder.UnitType == ProfilerMarkerDataUnit.TimeNanoseconds) return recorder;
                }
                catch (Exception) { } // Optional marker absent in some players.
                recorder.Dispose();
                return default;
            }

            sealed class Phase
            {
                public int frames, focused, memorySamples;
                public double nextMemory;
                public long unityBytes;
                public ulong textureBytes;
                public readonly Marker[] markers = new Marker[3];
            }

            struct Marker
            {
                public int samples, active, over50, over100;
                public long calls, ns, peak;

                public void Add(ProfilerRecorderSample sample, int us)
                {
                    ++samples;
                    if (sample.Count <= 0) return;
                    ++active;
                    if (us > 50000) ++over50;
                    if (us > 100000) ++over100;
                    calls += sample.Count;
                    ns += sample.Value;
                    peak = Math.Max(peak, sample.Value);
                }
            }

            public void Tick(int next, double now)
            {
                if (incomplete) return;
                int frame = Time.frameCount;
                if (previousFrame < 0)
                {
                    previousFrame = frame;
                    first = last = now;
                    return;
                }
                int us = (int)Math.Round((now - last) * 1000000);
                if (count == micros.Length || frame != previousFrame + 1 || us <= 0 ||
                    next < phase || next > phase + 1)
                {
                    incomplete = true;
                    return;
                }
                last = now;
                previousFrame = frame;
                phase = next;
                micros[count++] = us;
                var p = phases[phase];
                ++p.frames;
                if (Application.isFocused) ++p.focused;
                if (now >= p.nextMemory)
                {
                    p.nextMemory = now + 1;
                    ++p.memorySamples;
                    p.unityBytes = Math.Max(p.unityBytes, Profiler.GetTotalAllocatedMemoryLong());
                    p.textureBytes = Math.Max(p.textureBytes, Texture.currentTextureMemory);
                }
                // Default mode sums all threads per frame. Capacity one always
                // holds the last completed frame. Reset would clear work in flight.
                for (int i = 0; i < recorders.Length; ++i)
                    if (recorders[i].Valid && recorders[i].Count == 1)
                        p.markers[i].Add(recorders[i].GetSample(0), us);
            }

            public void Close()
            {
                for (int i = 0; i < recorders.Length; ++i) recorders[i].Dispose();
            }

            public string Fields(bool reload)
            {
                var b = new StringBuilder(800 + 6 * count);
                b.Append($"\"version\":1,\"reload\":{Bool(reload)},\"incomplete\":{Bool(incomplete)}," +
                    $"\"first_ms\":{Number(first * 1000)},\"last_ms\":{Number(last * 1000)},\"phases\":[");
                for (int i = 0; i < phases.Length; ++i)
                {
                    if (i != 0) b.Append(',');
                    var p = phases[i];
                    b.Append($"{{\"frames\":{p.frames},\"focused\":{p.focused},\"memory_samples\":{p.memorySamples}," +
                        $"\"unity_bytes\":{p.unityBytes},\"texture_bytes\":{p.textureBytes},\"markers\":[");
                    for (int k = 0; k < p.markers.Length; ++k)
                    {
                        if (k != 0) b.Append(',');
                        var m = p.markers[k];
                        b.Append(m.samples == 0 ? "null" :
                            $"[{m.samples},{m.active},{m.calls},{m.ns},{m.peak},{m.over50},{m.over100}]");
                    }
                    b.Append("]}");
                }
                b.Append("],\"us\":[");
                for (int i = 0; i < count; ++i)
                {
                    if (i != 0) b.Append(',');
                    b.Append(micros[i]);
                }
                return b.Append(']').ToString();
            }
        }
    }
}
