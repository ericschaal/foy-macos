// Two-player loopback experiment. The installed patch never reads or sends this protocol.
using System;
using System.Collections;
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
    sealed class LocalManager : PhotonNetworkManager
    {
        void Awake() { }
        void Start() { }
        void Update() { }
        void OnDisable() { }
    }

    sealed class SceneTransfer : RealtimeClient
    {
        const byte Receipt = 195, Batch = 196, Boundary = 197;
        const int Host = 1, Guest = 2, Window = 16;
        const int PacketBytes = 960, MaxEvents = 36;
        static readonly byte[] States = { BuildingStatusChanged, BuildingPlacementStatusChanged,
            BuildingProgressChanged, BuildingFlagsChanged, BuildingStructuralUpdate };

        [Serializable]
        sealed class Result
        {
            public int batches, peakSends, pending, maxBytes, created, online, pongs, peakDispatch;
            public string digest;
            public double drainMs, prepMs, worstStepMs, worstAfterFirstMs;

            public void Step(double before)
            {
                double ms = 1000 * (Time.realtimeSinceStartupAsDouble - before);
                worstStepMs = Math.Max(worstStepMs, ms);
                if (batches > 1) worstAfterFirstMs = Math.Max(worstAfterFirstMs, ms);
            }
        }

        readonly Result result = new();
        readonly Protocol serializer = new Protocol18();
        readonly MemoryStream proof = new();
        readonly List<object> batch = new();
        readonly Queue<double> sends = new();
        readonly HashSet<int> objects = new();
        readonly Dictionary<int, int> states = new();
        readonly bool packed;
        IEnumerator stream, phase;
        bool capturing, finished;
        int creates, size, confirmed, frame, dispatched;
        double start;

        public SceneTransfer(bool packed) => this.packed = packed;
        public byte Request => packed ? Boundary : AskForObjectsOnScene;

        public PhotonNetworkManager Activate(GameObject player, GameObject inactive, bool host)
        {
            // A loaded game has finished its transition. Keep the loader's menu and save callbacks inactive.
            typeof(LoadManager).GetField("_instance", Hidden).SetValue(null, inactive.AddComponent<LoadManager>());
            player.AddComponent<ReliableQueueDelayManager>().VerboseLogs = false;
            if (host) ReliableQueueDelayManager.BeginSession(Guest);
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

        public bool Ready()
        {
            if (objects.Count != 350 || result.online != 197 || packed && !finished) return false;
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
            if (packed)
            {
                Check(RealtimePeer.Stats.UdpFragmentsOut == 0, "fragmented scene traffic");
                Check(finished && result.batches > 0 && (LocalPlayer.ActorNumber != Host ||
                    confirmed == result.batches / 2 * 2), "missing batch receipts");
                using var sha = System.Security.Cryptography.SHA256.Create();
                result.digest = Convert.ToBase64String(sha.ComputeHash(proof.ToArray()));
            }
            Debug.Log("SCENE " + JsonUtility.ToJson(result));
        }

        // Reproduce SendObjectsOnScene's setup so this test can advance the original coroutine itself.
        const BindingFlags Hidden = BindingFlags.Static | BindingFlags.NonPublic;
        static readonly Type Scene = typeof(NetworkSceneManager);
        static IDictionary Table(string name) => (IDictionary)Scene.GetField(name, Hidden).GetValue(null);

        void Begin()
        {
            double before = Time.realtimeSinceStartupAsDouble;
            var owned = NetworkObjectManager.Instance.NetworkObjects.Values.Where(o => o.OwnerId == Host).ToList();
            var priority = Scene.GetMethod("ExtractPriorityObjects", Hidden).Invoke(null, new object[] { owned });
            Table("objectsForPlayerToSend").Add(Guest, owned);
            Table("sentOrIgnoredObjectIdsByTarget").Add(Guest, new HashSet<int>());
            stream = (IEnumerator)Scene.GetMethod("SendPriorityThenSortedObjectsCoroutine", Hidden)
                .Invoke(null, new object[] { Guest, priority });
            NetworkSceneManager.SendDeletedSceneIdsSnapshot(Guest);
            result.prepMs = 1000 * (Time.realtimeSinceStartupAsDouble - before);
        }

        static bool SceneEvent(byte code) => code == CreateObjectEvent || Array.IndexOf(States, code) >= 0;

        public override bool OpRaiseEvent(byte code, object data, RaiseEventArgs args, SendOptions options)
        {
            if (capturing && code != JoinSyncPingRequestEvent)
            {
                Check(SceneEvent(code) && args.TargetActors is [Guest] && options.Reliability &&
                    options.Channel == 0 && !options.Encrypt, "unexpected event inside scene coroutine");
                // The game reuses arrays between callbacks. Copy before returning.
                var bytes = serializer.Serialize(new object[] { code, data });
                proof.Write(bytes, 0, bytes.Length);
                batch.Add(bytes);
                size += bytes.Length + 3; // Type and up to two length bytes for each nested array.
                if (code == CreateObjectEvent) creates++;
                return true;
            }
            double now = Time.realtimeSinceStartupAsDouble;
            while (sends.Count > 0 && sends.Peek() + 1 <= now) sends.Dequeue();
            sends.Enqueue(now);
            result.peakSends = Math.Max(result.peakSends, sends.Count);
            return base.OpRaiseEvent(code, data, args, options);
        }

        void Send(byte code, object payload, int target) =>
            Check(OpRaiseEvent(code, payload, new RaiseEventArgs { TargetActors = new[] { target } },
                SendOptions.SendReliable), "failed to send scene event");

        bool Step()
        {
            while (phase == null || !phase.MoveNext())
            {
                if (!stream.MoveNext()) return false;
                phase = (IEnumerator)stream.Current;
            }
            Check(phase.Current is WaitForSeconds, "unexpected scene suspension");
            return true;
        }

        public void Advance()
        {
            if (stream == null || result.batches - confirmed >= Window || RealtimePeer.QueuedOutgoingCommands > 3 ||
                RealtimePeer.Stats.UdpReliableCommandsInFlight >= 48) return;
            double before = Time.realtimeSinceStartupAsDouble;
            size = creates = 0;
            capturing = true;
            try
            {
                for (int i = 0; i < 64; i++)
                {
                    if (!Step()) { stream = null; break; }
                    // Leave room for a building create and all five states from one indivisible step.
                    if (creates >= 12 || size >= PacketBytes - 192 || batch.Count >= MaxEvents - 6 ||
                        Time.realtimeSinceStartupAsDouble - before >= .001) break;
                }
            }
            finally { capturing = false; }
            if (batch.Count > 0)
            {
                var payload = new object[] { ++result.batches, batch.ToArray() };
                result.maxBytes = Math.Max(result.maxBytes, serializer.Serialize(payload).Length);
                Check(result.maxBytes < PacketBytes && batch.Count <= MaxEvents, "oversize scene packet");
                Send(Batch, payload, Guest);
                result.pending = Math.Max(result.pending, result.batches - confirmed);
                batch.Clear();
            }
            if (stream == null)
            {
                Check(Table("objectsForPlayerToSend").Count == 0 && Table("sentOrIgnoredObjectIdsByTarget").Count == 0,
                    "undrained game queues");
                Send(Boundary, result.batches, Guest);
                finished = true;
            }
            result.Step(before);
        }

        void Apply(object payload, Action<EventData> deliver)
        {
            double before = Time.realtimeSinceStartupAsDouble;
            Check(payload is object[] data && data is [int seq, object[]] && seq == result.batches + 1,
                "unexpected scene sequence");
            var packets = (object[])((object[])payload)[1];
            Check(packets.Length is > 0 and <= MaxEvents, "bad scene batch");
            foreach (byte[] bytes in packets)
            {
                Check(bytes.Length is > 0 and < PacketBytes, "bad scene event size");
                var item = (object[])serializer.Deserialize(bytes);
                Check(item is [byte code, object[]] && SceneEvent(code), "unexpected inner event");
                var next = new EventData { Code = (byte)item[0] };
                next.Parameters.Add(next.SenderKey, Host);
                next.Parameters.Add(next.CustomDataKey, item[1]);
                deliver(next);
                proof.Write(bytes, 0, bytes.Length);
            }
            if (++result.batches % 2 == 0) Send(Receipt, result.batches, Host);
            result.Step(before);
        }

        public bool Receive(EventData e, Action<EventData> deliver)
        {
            bool host = LocalPlayer.ActorNumber == Host;
            if (e.Code is Receipt or Batch or Boundary)
            {
                Check(packed && CurrentRoom.PlayerCount == 2 && e.Sender == (host ? Guest : Host), "unexpected peer");
                if (host && e.Code == Boundary)
                {
                    Check(stream == null && !finished && e.CustomData is Guest, "duplicate scene request");
                    Begin();
                    return false; // Let the host start its normal ownership test.
                }
                if (host)
                {
                    Check(e.Code == Receipt && e.CustomData is int n && n == confirmed + 2 && n <= result.batches,
                        "unexpected scene receipt");
                    confirmed += 2;
                    return true;
                }
                Check(start > 0 && !finished, "scene data outside the transfer");
                if (e.Code == Boundary)
                {
                    Check(e.CustomData is int total && total == result.batches, "incomplete scene");
                    finished = true;
                    return true;
                }
                Check(e.Code == Batch, "unexpected message to guest");
                Apply(e.CustomData, deliver);
                return true;
            }
            if (!host && SceneEvent(e.Code))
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
                    states[id] = index + 1;
                    if (index + 1 == States.Length) result.online++;
                }
            }
            return false;
        }
    }
}
