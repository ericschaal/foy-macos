// Private-reload stress test. Hold the HUD's bound movement controls along
// a surveyed stretch of dry ground. Never set player position or networking state.
using System;
using Game.InputV2;
using PhoGa;
using UnityEngine;

namespace FoyDiagnostics
{
    public sealed partial class StartupProbe
    {
        readonly bool walkTest = Environment.GetEnvironmentVariable("FOY_PROBE_WALK") == "1";
        bool walkStarted, returning;
        Vector3 walkOrigin, walkAxis, walkLast;
        string outwardKey, inwardKey;
        float limitMetres, walked, maxOut;
        int reversals, blocked;
        double nextWalkSample, lastWalkTime, maxPause;

        static float DryRange(Vector3 start, Vector3 axis, float sea)
        {
            float y = start.y;
            float clear = 0;
            for (float distance = 1; distance <= 44; ++distance)
            {
                var point = start + axis * distance;
                point.y = y + 1.5f;
                if (!Physics.Raycast(point, Vector3.down, out var hit, 3f,
                        Physics.DefaultRaycastLayers, QueryTriggerInteraction.Ignore) ||
                    hit.point.y < sea + .55f || hit.normal.y < .65f ||
                    Mathf.Abs(y - hit.point.y) > 1f) break;
                y = hit.point.y;
                clear = distance;
            }
            // Host readiness is checked twice a second. Allow for one step
            // beyond the turnaround before the next button press is applied.
            return Mathf.Max(0, clear - 2.5f);
        }

        bool ChooseWalk()
        {
            var player = Game.PlayerController.Instance;
            var ocean = Crest.OceanRenderer.Instance;
            if (!player || !player.MainCamera || !ocean) return false;
            walkOrigin = walkLast = player.Position;
            var hud = UI.UIRoot.Instance.Hud;
            var ahead = Vector3.ProjectOnPlane(player.MainCamera.transform.forward, Vector3.up).normalized;
            foreach (var axis in new[] { "MoveY", "MoveX" })
            {
                var binding = hud.InputAsset.GetEntryByAction(axis);
                if (String.IsNullOrEmpty(binding?.MainPosID) || String.IsNullOrEmpty(binding.MainNegID)) continue;
                var positive = axis == "MoveY" ? ahead : Vector3.Cross(Vector3.up, ahead);
                foreach (float sign in new[] { 1f, -1f })
                {
                    var direction = positive * sign;
                    float range = DryRange(walkOrigin, direction, ocean.SeaLevel);
                    if (range <= limitMetres) continue;
                    limitMetres = range;
                    walkAxis = direction;
                    outwardKey = sign > 0 ? binding.MainPosID : binding.MainNegID;
                    inwardKey = sign > 0 ? binding.MainNegID : binding.MainPosID;
                }
            }
            return limitMetres >= 4;
        }

        bool HoldWalk(bool back)
        {
            ReleaseMovement();
            returning = back;
            forward = back ? inwardKey : outwardKey;
            walking = UI.UIRoot.Instance.Hud;
            return walking && walking.HandleSingle(forward, 1, ActionBehaviour.Button);
        }

        void ObserveWalk(bool complete)
        {
            // Photon queue lengths can take transport locks. Read passive counters
            // only. Reconnects or counter resets invalidate a continuous run.
            var stats = PhotonNetworkManager.Instance?.Client?.RealtimePeer?.Stats;
            if (stats == null) { StopHost("walk_stats"); return; }
            Emit("walk", $"\"seconds\":{Number(Now-readySince)},\"complete\":{Bool(complete)}," +
                $"\"metres\":{Number(walked)},\"furthest\":{Number(maxOut)},\"turns\":{reversals}," +
                $"\"max_gap\":{Number(maxPause)},\"dispatches\":{stats.DispatchIncomingCommandsCalls}," +
                $"\"sends\":{stats.SendOutgoingCommandsCalls},\"bytes_in\":{stats.BytesIn},\"bytes_out\":{stats.BytesOut}," +
                $"\"in_flight\":{stats.UdpReliableCommandsInFlight},\"resent\":{stats.UdpReliableCommandsResent}");
        }

        bool CheckWalk()
        {
            if (!walkTest || !hostTest || !reload) return true;
            if (!walkStarted)
            {
                if (!ChooseWalk()) { StopHost("walk_route"); return false; }
                if (!HoldWalk(false)) { StopHost("walk_input"); return false; }
                walkStarted = true;
                nextWalkSample = lastWalkTime = Now;
            }
            if (!walking || Game.PlayerController.Instance.IsUnderWater)
            {
                StopHost("walk_interrupted");
                return false;
            }
            double t = Now;
            maxPause = Math.Max(maxPause, t - lastWalkTime);
            lastWalkTime = t;
            Vector3 at = Game.PlayerController.Instance.Position;
            float step = Vector3.ProjectOnPlane(at - walkLast, Vector3.up).magnitude;
            walkLast = at;
            walked += step;
            float along = Vector3.Dot(at - walkOrigin, walkAxis);
            maxOut = Mathf.Max(maxOut, along);
            if (step > 8 || Vector3.ProjectOnPlane(at - walkOrigin - walkAxis * along, Vector3.up).magnitude > 6)
            {
                StopHost("walk_deviation");
                return false;
            }
            bool done = t - readySince >= playSeconds;
            if (done || t >= nextWalkSample)
            {
                ObserveWalk(done);
                nextWalkSample = t + 5;
                if (hostStep == "stop") return false;
                if (done) { ReleaseMovement(); return true; }
            }
            blocked = step < .08f ? blocked + 1 : 0;
            if (returning ? along <= 1 : along >= limitMetres || blocked >= 3)
            {
                if (blocked >= 3 && along < 3) { StopHost("walk_blocked"); return false; }
                if (!HoldWalk(!returning)) { StopHost("walk_input"); return false; }
                ++reversals;
                blocked = 0;
            }
            if (blocked >= 5) StopHost("walk_blocked");
            return false;
        }
    }
}
