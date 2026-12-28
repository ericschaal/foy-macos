// Observe the installed sender and guest through Photon. This fixture never builds or delivers a batch.
using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Reflection;
using Common.Islander;
using Model.Entities;
using PhoGa;
using Photon.Client;
using Photon.Realtime;
using UnityEngine;
using static Bench.ItemPhysics;
using static PhoGa.NetworkEventIds;

namespace Bench
{
    // Let the real pump see an active manager. The fixture owns the connection and frame loop.
    [DefaultExecutionOrder(-1000)]
    sealed class LocalManager : PhotonNetworkManager
    {
        void Awake() { }
        void Start() { }
        void Update() { }
        void LateUpdate() => (Client as SceneTransfer)?.BeginPass();
        void OnDisable() { }
    }

    sealed class SceneTransfer : RealtimeClient
    {
        const byte Control = 195, Batch = 196;
        const int Host = 1;
        const BindingFlags Hidden = BindingFlags.Static | BindingFlags.NonPublic;
        static readonly byte[] States = { BuildingStatusChanged, BuildingPlacementStatusChanged,
            BuildingProgressChanged, BuildingFlagsChanged, BuildingStructuralUpdate, BuildingResourceContainerChanged };

        [Serializable]
        sealed class Result
        {
            public int batches, peakSends, pending, maxBytes, created, online, pongs, peakDispatch;
            public string digest;
            public Link[] links;
            public double drainMs, worstStepMs, worstAfterFirstMs;
            public int createdAtAsk;
            public double grantMs;
            public double p99HostMs, maxHostMs;
            public int slowHostPasses;

            public void Step(double before)
            {
                double ms = 1000 * (Time.realtimeSinceStartupAsDouble - before);
                worstStepMs = Math.Max(worstStepMs, ms);
                if (batches > 1) worstAfterFirstMs = Math.Max(worstAfterFirstMs, ms);
            }
        }

        [Serializable]
        sealed class Link
        {
            public int actor, batches, confirmed;
            public bool finished;
            public string digest;
            [NonSerialized] public readonly MemoryStream proof = new();
        }

        readonly Dictionary<int, Link> links = new();
        readonly Result result = new();
        readonly Protocol serializer = new Protocol18();
        readonly Queue<double> sends = new();
        readonly HashSet<int> objects = new();
        readonly Dictionary<int, int> states = new();
        readonly bool packed;
        bool Finished => links.Count > 0 && links.Values.All(l => l.finished);
        int frame, dispatched;
        double start, asked;

        readonly List<double> passes = new();
        double beforePass;
        public readonly int Pieces;
        public SceneTransfer(bool packed, int pieces) => (this.packed, Pieces) = (packed, pieces);

        // Bracket LateUpdate on the host. Include the receive pump and any other late callbacks.
        public void BeginPass()
        {
            if (start > 0 && LocalPlayer.ActorNumber == Host && !Finished)
                beforePass = Time.realtimeSinceStartupAsDouble;
        }

        public void EndPass()
        {
            if (beforePass == 0) return;
            double ms = 1000 * (Time.realtimeSinceStartupAsDouble - beforePass);
            beforePass = 0;
            passes.Add(ms);
            if (ms > 1) result.slowHostPasses++;
        }
        public byte Request => packed ? Control : AskForObjectsOnScene;
        public bool CanRequest { get; private set; }

        public void Spawn(PhotonEventManager events)
        {
            // The host sends the new player their spawn first, then announces existing players.
            foreach (int id in links.Keys)
                events.RaiseEventToActor(SpawnPlayerFromEvent,
                    new object[] { id, id, Vector3.zero, Quaternion.identity, 0, -1 }, id, SendOptions.SendReliable);
        }

        public PhotonNetworkManager Activate(GameObject player, GameObject inactive, bool host)
        {
            // A loaded game has finished its transition. Keep the loader's menu and save callbacks inactive.
            typeof(LoadManager).GetField("_instance", Hidden).SetValue(null, inactive.AddComponent<LoadManager>());
            player.AddComponent<ReliableQueueDelayManager>().VerboseLogs = false;
            foreach (int id in CurrentRoom.Players.Keys)
            {
                if (id == Host || (!host && id != LocalPlayer.ActorNumber)) continue;
                links.Add(id, new Link { actor = id });
                if (host) ReliableQueueDelayManager.BeginSession(id);
            }
            EventReceived += e =>
            {
                if (e.Code == JoinSyncPingResponseEvent) result.pongs++;
                if (start == 0 || result.drainMs > 0) return;
                if (frame != Time.frameCount)
                {
                    frame = Time.frameCount;
                    dispatched = 0;
                }
                result.peakDispatch = Math.Max(result.peakDispatch, ++dispatched);
            };
            return player.AddComponent<LocalManager>();
        }

        public void StartTimer()
        {
            var manager = PhotonNetworkManager.Instance;
            Check(manager.Client == this && manager.isActiveAndEnabled && !LoadManager.Instance.IsTransitionInProgress,
                "receive pump unavailable");
            Check(RealtimePeer.QueuedIncomingCommands == 0 && objects.Count == 0 && states.Count == 0,
                "setup traffic before request");
            start = Time.realtimeSinceStartupAsDouble;
        }

        public void BeginInteraction()
        {
            result.createdAtAsk = objects.Count;
            Check(objects.Count > 0 && objects.Count < Pieces, "ownership probe missed the active join");
            asked = Time.realtimeSinceStartupAsDouble;
        }

        public void EndInteraction()
        {
            result.grantMs = 1000 * (Time.realtimeSinceStartupAsDouble - asked);
            Check(asked >= start && result.grantMs > 0, "missing ownership request");
        }

        public bool Ready()
        {
            if (objects.Count != Pieces || result.online != 197 || packed && !Finished) return false;
            var world = NetworkObjectManager.Instance.NetworkObjects;
            Check(objects.All(world.ContainsKey) && states.Count == result.online &&
                states.Keys.All(id => world[id].GetComponent<BuildingComponent>().BuildingStatus == BuildingStatus.Online),
                "incomplete scene");
            result.created = objects.Count;
            result.drainMs = 1000 * (Time.realtimeSinceStartupAsDouble - start);
            return true;
        }

        public void Report()
        {
            if (LocalPlayer.ActorNumber == Host && packed)
            {
                Check(passes.Count > 0, "missing host timing");
                passes.Sort();
                result.p99HostMs = passes[(int)(.99 * passes.Count)];
                result.maxHostMs = passes[passes.Count - 1];
            }
            if (packed)
            {
                Check(RealtimePeer.Stats.UdpFragmentsOut == 0, "fragmented scene traffic");
                Check(Finished, "missing final marker");
                using var sha = System.Security.Cryptography.SHA256.Create();
                result.links = links.Values.ToArray();
                foreach (var link in result.links)
                {
                    Check(link.batches > 0 && (LocalPlayer.ActorNumber != Host ||
                        link.confirmed == link.batches / 2 * 2), "missing batch receipts");
                    link.digest = Convert.ToBase64String(sha.ComputeHash(link.proof.ToArray()));
                }
                if (links.Count == 1) result.digest = result.links[0].digest;
            }
            Debug.Log("SCENE " + JsonUtility.ToJson(result));
        }

        void Record(object payload, Link link)
        {
            Check(packed && !link.finished && payload is object[] data && data.Length == 4 &&
                data[1] is int seq && seq == link.batches + 1, "unexpected scene packet");
            byte[] bytes = serializer.Serialize(payload);
            link.proof.Write(bytes, 0, bytes.Length);
            link.batches++;
            result.maxBytes = Math.Max(result.maxBytes, bytes.Length);
            result.batches++;
        }

        public override bool OpRaiseEvent(byte code, object data, RaiseEventArgs args, SendOptions options)
        {
            if (code == Batch || code == Control)
            {
                bool host = LocalPlayer.ActorNumber == Host;
                Check(packed && args.TargetActors?.Length == 1 && (host ? links.ContainsKey(args.TargetActors[0]) : args.TargetActors[0] == Host) &&
                    options.Reliability && options.Channel == 0, "unexpected scene target");
                if (code == Batch)
                {
                    Check(host, "guest sent scene");
                    var link = links[args.TargetActors[0]];
                    Record(data, link);
                    result.pending = Math.Max(result.pending, link.batches - link.confirmed);
                }
                else if (host)
                {
                    Check(data is int[] end && end.Length == 3 && end[2] == -1, "bad end marker");
                    links[args.TargetActors[0]].finished = true;
                }
            }
            double now = Time.realtimeSinceStartupAsDouble;
            while (sends.Count > 0 && sends.Peek() + 1 <= now) sends.Dequeue();
            sends.Enqueue(now);
            result.peakSends = Math.Max(result.peakSends, sends.Count);
            return base.OpRaiseEvent(code, data, args, options);
        }

        public override void OnEvent(EventData e)
        {
            bool batch = e.Code == Batch;
            double before = Time.realtimeSinceStartupAsDouble;
            base.OnEvent(e);
            if (batch) result.Step(before);
        }

        public bool Receive(EventData e)
        {
            bool host = LocalPlayer.ActorNumber == Host;
            if (e.Code == SpawnPlayerFromEvent)
            {
                Check(!host && e.Sender == Host && e.CustomData is object[] fields && fields.Length == 7,
                    "missing scene offer");
                CanRequest = true;
                return true;
            }
            if (e.Code == Control)
            {
                Check(packed && (host ? links.ContainsKey(e.Sender) : e.Sender == Host) && e.CustomData is int[] values &&
                    values.Length == 3, "bad scene control");
                int step = ((int[])e.CustomData)[2];
                if (!host)
                {
                    Check(step == -1 && !Finished, "unexpected boundary");
                    links[LocalPlayer.ActorNumber].finished = true;
                }
                else if (step == 0)
                {
                    start = Time.realtimeSinceStartupAsDouble;
                    return false;
                }
                else
                {
                    var link = links[e.Sender];
                    Check(step == link.confirmed + 2 && step <= link.batches, "invalid scene receipt");
                    link.confirmed = step;
                }
                return true;
            }
            if (e.Code == Batch)
            {
                Check(!host && start > 0 && e.Sender == Host, "unexpected scene packet");
                Record(e.CustomData, links[LocalPlayer.ActorNumber]);
                return true;
            }
            if (!host && (e.Code == CreateObjectEvent || Array.IndexOf(States, e.Code) >= 0))
            {
                var data = (object[])e.CustomData;
                int id = (int)data[0];
                Check(start > 0 && e.Sender == Host, "unexpected scene update");
                if (e.Code == CreateObjectEvent)
                    Check((int)data[1] == Host && objects.Add(id), "unexpected create");
                else
                {
                    states.TryGetValue(id, out int index);
                    Check(objects.Contains(id) && index < States.Length && States[index] == e.Code,
                        "missing or out-of-order building state");
                    if (e.Code == BuildingResourceContainerChanged)
                        Check(data.Length == 2 && data[1] is object[] empty && empty.Length == 1 &&
                            empty[0] is int count && count == 0, "wrong initial resources");
                    states[id] = index + 1;
                    if (index + 1 == States.Length) result.online++;
                }
            }
            return false;
        }
    }
}
