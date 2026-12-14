// Observe the game's own Crest results without scheduling additional queries.
using System;
using System.Collections;
using System.Reflection;
using UnityEngine;

namespace FoyDiagnostics
{
    public sealed partial class StartupProbe
    {
        const BindingFlags CrestFlags = BindingFlags.Instance | BindingFlags.NonPublic | BindingFlags.Public;
        const BindingFlags OceanFlags = BindingFlags.Static | BindingFlags.NonPublic | BindingFlags.Public;
        static readonly FieldInfo CrestNow = typeof(Crest.QueryBase).GetField("_queryResultsTime", CrestFlags);
        static readonly FieldInfo CrestPrev = typeof(Crest.QueryBase).GetField("_queryResultsTimeLast", CrestFlags);
        static readonly FieldInfo CrestOwners = typeof(Crest.QueryBase).GetField("_resultSegments", CrestFlags);
        static readonly FieldInfo CrestPrevOwners = typeof(Crest.QueryBase).GetField("_resultSegmentsLast", CrestFlags);
        static readonly FieldInfo OceanProbes = typeof(global::Ocean).GetField("_waterProbes", OceanFlags);
        static readonly FieldInfo OceanHeights = typeof(global::Ocean).GetField("_queryHeights", OceanFlags);
        static readonly FieldInfo OceanNormals = typeof(global::Ocean).GetField("_queryNormals", OceanFlags);
        static readonly FieldInfo OceanVelocities = typeof(global::Ocean).GetField("_queryVelocities", OceanFlags);
        int crestStart = -1, crestError = -1, crestEvents;

        void ObserveCrestError()
        {
            crestError = Time.frameCount;
            if (crestStart < 0 || crestError - crestStart > 12) crestStart = crestError;
            CrestSnapshot(true);
        }

        void ObserveCrestLate()
        {
            if (crestStart >= 0 && Time.frameCount - crestStart <= 12) CrestSnapshot(false);
        }

        static string Stamp(float n) => float.IsNaN(n) || float.IsInfinity(n) ? "null" : n.ToString("R", Inv);

        void CrestSnapshot(bool onLog)
        {
            if (crestEvents++ >= 40) return;
            try
            {
                int frame = Time.frameCount;
                var ocean = global::Ocean.Instance;
                var renderer = Crest.OceanRenderer.Instance;
                var provider = renderer ? renderer.CollisionProvider as Crest.QueryDisplacements : null;
                string prefix = $"\"frame\":{frame},\"on_log\":{Bool(onLog)},\"error_frame\":{Bool(crestError == frame)}," +
                    $"\"ocean_active\":{Bool(ocean && ocean.isActiveAndEnabled)},\"renderer_active\":{Bool(renderer && renderer.isActiveAndEnabled)}," +
                    $"\"displacements\":{Bool(provider != null)}";
                if (!ocean || provider == null)
                {
                    Emit("crest", prefix);
                    return;
                }
                int owner = ocean.GetHashCode(); // Never logged.
                int probes = ((ICollection)OceanProbes.GetValue(null)).Count;
                var now = (float)CrestNow.GetValue(provider);
                var prev = (float)CrestPrev.GetValue(provider);
                var owners = CrestOwners.GetValue(provider) as IDictionary;
                var previous = CrestPrevOwners.GetValue(provider) as IDictionary;
                bool present = owners != null && owners.Contains(owner);
                bool prior = previous != null && previous.Contains(owner);
                bool ready = present && now >= 0 && prev >= 0;
                // At the error callback the output arrays may already contain
                // heights but not velocities. Validate only settled full batches.
                int checkedPoints = 0, invalid = 0;
                if (!onLog && frame != crestError && ready && prior && now - prev >= .0001f)
                {
                    var heights = (float[])OceanHeights.GetValue(null);
                    var normals = (Vector3[])OceanNormals.GetValue(null);
                    var velocities = (Vector3[])OceanVelocities.GetValue(null);
                    checkedPoints = heights.Length;
                    for (int i = 0; i < checkedPoints; ++i)
                        if (!(Mathf.Abs(heights[i] - renderer.SeaLevel) < 100f &&
                              Mathf.Abs(normals[i].magnitude - 1f) < .05f && velocities[i].magnitude < 1000f))
                            ++invalid;
                }
                Emit("crest", prefix + $",\"probes\":{probes},\"pending\":{provider.RequestCount},\"results\":{provider.ResultGuidCount}," +
                    $"\"stamp\":{Stamp(now)},\"prior_stamp\":{Stamp(prev)},\"owner\":{Bool(present)},\"prior_owner\":{Bool(prior)}," +
                    $"\"ready\":{Bool(ready)},\"checked\":{checkedPoints},\"invalid\":{invalid}");
            }
            catch (Exception) { Emit("probe_error", "\"stage\":\"crest\""); }
        }
    }
}
