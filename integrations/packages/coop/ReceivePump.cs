using System;
using Common.Islander;
using Model.Entities;
using PhoGa;
using UnityEngine;

namespace FoyCoop
{
    public sealed class ReceivePump : MonoBehaviour
    {
        const int MaxExtra = 3;
        const int MaxCatchUp = 31;
        const double Budget = 0.001;
        static bool installed;
        SceneSender sender;
        RaftMotorBehaviour docking;
        Vector3 position;
        Quaternion rotation;
        int extra, peakQueued, budgetHits;
        double nextReport, longest;

        [RuntimeInitializeOnLoadMethod(RuntimeInitializeLoadType.BeforeSceneLoad)]
        public static void Boot()
        {
            if (installed) return;
            installed = true;
            var root = new GameObject("FoY co-op receive pump");
            DontDestroyOnLoad(root);
            root.AddComponent<RestCheck>();
            root.AddComponent<BedExit>();
            root.AddComponent<ReceivePump>();
            Debug.Log("[FoyCoop] Enabled. Up to 3 extra dispatches, 31 during ownership catch-up, 1 ms soft limit.");
        }

        // The game can mark the local player spawned while it is still restoring the scene.
        static bool Ready(PhotonNetworkManager manager)
        {
            if (manager == null || !manager.isActiveAndEnabled) return false;
            var client = manager.Client;
            if (client == null || !client.InRoom || client.CurrentRoom.PlayerCount < 2 ||
                !SpawnedPlayersRegistry.IsSpawned(client.LocalPlayer?.ActorNumber ?? -1)) return false;
            var loader = LoadManager.Instance;
            return loader != null && !loader.IsTransitionInProgress;
        }

        void OnDisable() => sender = SceneSender.Bind(sender, null);

        // Docking blocks interactions, then warps between Update and LateUpdate.
        // Sailing physics has already run, so it won't trigger an instant correction.
        internal void Update()
        {
            docking = RaftMotorBehaviour.Active;
            if (docking == null || Model.InteractionManager.InteractionEnabled)
            {
                docking = null;
                return;
            }
            position = docking.Body.position;
            rotation = docking.Body.rotation;
        }

        // The game has already serviced its main client and sent outgoing commands in Update.
        internal void LateUpdate()
        {
            try
            {
                var manager = PhotonNetworkManager.Instance;
                // Scene sends can begin while the loading screen still blocks extra dispatch.
                sender = SceneSender.Bind(sender, manager == null ? null : manager.Client);
                if (!Ready(manager))
                {
                    if (nextReport != 0) Report();
                    return;
                }

                // A regular move can put the remote hull inside the pier at the old heading.
                if (docking != null && docking == RaftMotorBehaviour.Active &&
                    (docking.Body.position != position || docking.Body.rotation != rotation))
                    docking.GetComponent<RaftSyncer>()?.SyncHardPosition();

                var client = manager.Client;
                var room = client.CurrentRoom;
                double start = Time.realtimeSinceStartupAsDouble;
                if (nextReport == 0) nextReport = start + 5;
                // Photon's counter excludes unsequenced messages. Zero doesn't mean empty.
                int queued = client.RealtimePeer.QueuedIncomingCommands;
                peakQueued = Math.Max(peakQueued, queued);
                // A grant can depend on earlier creates. Drain in order within the same time budget.
                int limit = queued > MaxExtra && sender != null && start < sender.CatchUpUntil
                    ? Math.Min(MaxCatchUp, queued) : MaxExtra;
                for (int i = 0; i < limit; i++)
                {
                    if (Time.realtimeSinceStartupAsDouble - start >= Budget) break;
                    if (!client.DispatchIncomingCommands()) break;
                    extra++;
                    if (manager != PhotonNetworkManager.Instance || !Ready(manager) ||
                        manager.Client != client || client.CurrentRoom != room) break;
                }
                double elapsed = Time.realtimeSinceStartupAsDouble - start;
                if (manager != null && manager.Client == client && client.InRoom && client.CurrentRoom == room &&
                    client.RealtimePeer.QueuedIncomingCommands == 0) sender?.Drained(start + elapsed);
                longest = Math.Max(longest, elapsed);
                if (elapsed >= Budget) budgetHits++;
                if (start >= nextReport) Report();
            }
            catch (Exception e)
            {
                enabled = false;
                Debug.LogWarning("[FoyCoop] Extra dispatch disabled after " + e.GetType().Name);
            }
        }

        void Report()
        {
            if (extra != 0 || peakQueued != 0 || budgetHits != 0)
                Debug.Log($"[FoyCoop] extra={extra} peakQueued={peakQueued} budgetHits={budgetHits} maxMs={longest * 1000:F2}");
            extra = peakQueued = budgetHits = 0;
            longest = nextReport = 0;
        }
    }
}
