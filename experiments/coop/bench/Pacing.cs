using System;
using System.Collections;
using System.Collections.Generic;
using System.Linq;
using System.Reflection;
using Model.Entities;
using PhoGa;
using Photon.Client;
using Photon.Realtime;
using UnityEngine;

static class Pacing
{
    const int Guest = 2;
    static readonly byte[] Events = { 1, 22, 23, 24, 26, 28, 31 };
    static readonly FieldInfo Adaptive = typeof(ReliableQueueDelayManager).GetField("_instance",
        BindingFlags.Static | BindingFlags.NonPublic);

    static void Require(bool ok, string step)
    {
        if (!ok) throw new InvalidOperationException("pacing: " + step);
    }

    sealed class Probe : SyncComponent
    {
        bool called;
        protected override byte[] SyncEvents() => throw new NotSupportedException();
        public override bool ReceiveEvent(EventData evt, object[] data) => throw new NotSupportedException();
        public override void SendInitSync(int actor)
        {
            Require(actor == Guest && !called, "wrong or duplicate initial sync");
            called = true;
        }
    }

    internal static SyncedObject Place(int id, float x)
    {
        var go = new GameObject("fixture");
        var piece = go.AddComponent<SyncedObject>();
        piece.name = "{fixture}";
        piece.NetworkId = id;
        piece.OwnerId = 1;
        piece.transform.position = new Vector3 { x = x };
        NetworkObjectManager.Instance.NetworkObjects.Add(id, piece);
        return piece;
    }

    internal static void Piece(int id, int components, float x)
    {
        var piece = Place(id, x);
        piece.gameObject.AddComponent<BuildingComponent>();
        Building.Attach(piece.gameObject);
        // The two real syncers send state. Additional components exercise dispatch deduplication.
        for (byte i = 2; i < components; i++)
        {
            var probe = new Probe();
            piece.AddReceiver(i, probe);
            piece.AddReceiver((byte)(i + 100), probe);
        }
    }

    static void AddRequester()
    {
        typeof(NetworkObjectManager).GetProperty("Instance").SetValue(null, new NetworkObjectManager());
        var actor = new GameObject("requester").AddComponent<SyncedObject>();
        actor.OwnerId = actor.NetworkId = Guest;
        NetworkObjectManager.Instance.NetworkObjects.Add(Guest, actor);
    }

    static FixtureClient Start()
    {
        var client = new FixtureClient();
        AddRequester();
        return client;
    }

    public static object[] Removals(int rows, int firstId = 2000)
    {
        var client = Start();
        NetworkSceneManager.ClearDeletedSceneIdsCache();
        for (int i = rows - 1; i >= 0; i--)
            NetworkSceneManager.RegisterDeletedSceneId(firstId + i, new Vector3 { x = i, y = 1, z = -i });
        NetworkSceneManager.SendDeletedSceneIdsSnapshot(Guest);
        NetworkSceneManager.ClearDeletedSceneIdsCache();
        FixtureClient.Unbind();
        var sent = client.Sent.Single();
        Require(sent.Code == 153 && sent.Targets.Single() == Guest && sent.Options.Reliability, "snapshot");
        var result = (object[])sent.Data;
        Require(result.Length == rows, "snapshot count");
        for (int i = 0; i < rows; i++)
            Require((int)((object[])result[i])[0] == firstId + i, "snapshot order");
        return result;
    }

    static int Send(Action onWait = null)
    {
        int ticks = 0;
        var manager = NetworkObjectManager.Instance;
        NetworkSceneManager.SendObjectsOnScene(Guest);
        while (manager.Routine.MoveNext())
        {
            var send = (IEnumerator)manager.Routine.Current;
            while (send.MoveNext())
            {
                Require(send.Current is WaitForSeconds pause && pause.Seconds == 0.01f, "unexpected pause");
                onWait?.Invoke();
                ticks++;
            }
        }
        return ticks;
    }

    static void AddPieces(int count)
    {
        // Artificial distances and component counts matching the aggregate 210-piece census.
        (int N, int Components, int Offset)[] groups = {
            (146, 4, 0), (32, 5, 0), (13, 6, 0), (4, 7, 0), (1, 8, 0),
            (1, 4, 201), (1, 5, 201), (6, 6, 201), (4, 4, 501), (2, 6, 501)
        };
        var model = groups.SelectMany(g => Enumerable.Repeat((g.Components, g.Offset), g.N)).ToArray();
        new Random(7).Shuffle(model);
        for (int i = 0; i < count; i++)
        {
            var (components, start) = model[i % model.Length];
            Piece(10000 + i, components, start + (i + 1) * 90f / count);
        }
    }

    public static int[] Waits(int count = 210, Action<byte, object[]> onSend = null)
    {
        var client = Start();
        AddPieces(count);
        var waits = new int[count];
        var ids = new HashSet<int>();
        float distance = -1;
        Send(() =>
        {
            if (client.Sent.Count > 0)
            {
                Require(client.Sent.Select(e => e.Code).SequenceEqual(Events), "initial event order");
                var create = (object[])client.Sent[0].Data;
                int id = (int)create[0];
                float x = ((Vector3)create[3]).x;
                Require(id >= 10000 && id < 10000 + count && (int)create[1] == 1, "id or owner");
                Require(ids.Add(id) && x > distance, "duplicate or out-of-order create");
                distance = x;
                foreach (var sent in client.Sent)
                {
                    var data = (object[])sent.Data;
                    Require((int)data[0] == id && sent.Targets.Single() == Guest && sent.Options.Reliability,
                        "wrong object, target or delivery");
                    onSend?.Invoke(sent.Code, data);
                }
                client.Sent.Clear();
            }
            waits[ids.Count - 1]++;
        });
        Require(ids.Count == count && client.Sent.Count == 0, "missing or extra events");
        FixtureClient.Unbind();
        return waits;
    }

    static readonly System.Diagnostics.Stopwatch Clock = new();
    public static int Replies { get; private set; }
    public static int LastRttMs { get; private set; }
    public static void UpdateTime() => Time.time = (float)Clock.Elapsed.TotalSeconds;

    public static void AttachLive(RealtimeClient client)
    {
        Require(client.CurrentRoom.PlayerCount == 2 && client.CurrentRoom.Players.ContainsKey(Guest),
            "expected one host and guest");
        FixtureClient.Bind(client);
        // Route only the ping and ownership events through the general dispatcher.
        client.RemoveCallbackTarget(PhotonEventManager.Instance);
        Adaptive.SetValue(null, new ReliableQueueDelayManager { VerboseLogs = false });
        Replies = LastRttMs = 0;
        Clock.Restart();
        client.EventReceived += e =>
        {
            if (e.Code != 164 && e.Code != 165) return;
            bool host = client.LocalPlayer.IsMasterClient;
            Require(e.Code == (host ? 165 : 164) && e.Sender == (host ? Guest : 1), "ping direction");
            UpdateTime();
            PhotonEventManager.Instance.OnEvent(e);
            if (host) Replies++;
        };
    }

    public static int SendLive(Peer client, int count, Action tick)
    {
        Require(CoopGame.IsHost && client == PhotonNetworkManager.Instance.Client, "wrong host");
        AddRequester();
        AddPieces(count);
        UpdateTime();
        ReliableQueueDelayManager.BeginSession(Guest);
        int waits = Send(() =>
        {
            if (client.Stream != null) client.Stream.Advance(tick);
            else
            {
                // Resume each 10 ms pause after two 6.5 ms host frames.
                tick();
                tick();
            }
            UpdateTime();
        });
        if (ReliableQueueDelayManager.TryGetLastRttMsForTarget(Guest, out int ms)) LastRttMs = ms;
        ReliableQueueDelayManager.EndSession(Guest);
        return waits;
    }

    static void CheckOrder()
    {
        var client = Start();
        PhotonNetworkManager.Instance.enabled = false;
        var (pump, tick) = FixtureClient.StartPump();
        tick();
        Require(pump.enabled, "co-op patch failed to initialize");
        Place(101, 1).gameObject.AddComponent<Rigidbody>().isKinematic = false;
        Place(102, 2);
        Piece(103, 4, 3);
        var child = Place(104, 4);
        child.isChild = true;
        Place(105, 5).OwnerId = Guest;
        var parent = Place(99999, 150);
        parent.isParent = true;
        parent.gameObject.Children.Add(child.gameObject);
        var scene = parent.gameObject.AddComponent<NetworkSceneId>();
        typeof(NetworkSceneId).GetField("id", BindingFlags.Instance | BindingFlags.NonPublic)
            .SetValue(scene, parent.NetworkId);
        Require(Send() == 11, "unexpected waits for scene or remote objects");
        Require(client.Sent[0].Code == 2 && client.Sent[1].Code == 101 &&
            (int)((object[])client.Sent[1].Data)[2] == child.NetworkId, "priority scene parent and child");
        var order = client.Sent.Where(e => e.Code == 1).Select(e => (int)((object[])e.Data)[0]);
        Require(order.SequenceEqual(new[] { 103, 102, 101 }), "building, ordinary, moving body priority");
        client.Sent.Clear();
        // A disconnect can occur between LateUpdate and the next send.
        client.State = ClientState.Disconnected;
        PhotonEventManager.Instance.RaiseEventToActor(55, 1, Guest, SendOptions.SendReliable);
        Require(client.Sent.Count == 0, "queued an event after disconnect");
        tick();
        FixtureClient.Unbind();
    }

    static void CheckInterruptedJoin()
    {
        var client = Start();
        for (int i = 1; i <= 32; i++) Place(100 + i, i);
        var objects = NetworkObjectManager.Instance.NetworkObjects;
        int step = 0;
        Send(() =>
        {
            switch (++step)
            {
                case 1:
                    objects[Guest].transform.position = new Vector3 { x = 33 };
                    objects[132].gameObject = null; // Deleted before the next batch.
                    break;
                case 20: objects.Remove(Guest); break;
                case 21: client.CurrentRoom.Players.Remove(Guest); break;
                case 22: throw new InvalidOperationException("still sending after departure");
            }
        });
        var order = client.Sent.Select(e => (int)((object[])e.Data)[0]);
        var expected = Enumerable.Range(101, 10).Concat(Enumerable.Range(122, 10).Reverse());
        Require(step == 21 && order.SequenceEqual(expected), "movement, pending deletion or departure");
        FixtureClient.Unbind();
    }

    static void CheckPendingSupports()
    {
        var client = new FixtureClient(local: 3, count: 3);
        AddRequester();
        PhotonNetworkManager.Instance.enabled = false;
        // Stand in for the prefab loader. Exercise the real Photon callback list after creation.
        client.RemoveCallbackTarget(PhotonEventManager.Instance);
        var (pump, tick) = FixtureClient.StartPump();
        tick();
        var item = Place(1402, 1);
        item.OwnerId = 2;
        item.gameObject.AddComponent<InventoryItemComponent>();
        var body = item.gameObject.AddComponent<Rigidbody>();
        void Create(int floor = 1888, int owner = 2, int sender = 2)
        {
            FixtureClient.Deliver(1, sender, new object[] { 1402, owner, "fixture", Vector3.zero,
                Quaternion.identity, new int[] { floor, 1 } }, client);
            tick();
            Require(pump.enabled, "receiver disabled");
        }

        Create(sender: 1);
        Create(owner: 1, sender: 1);
        Create(1402);
        Create(-1);
        FixtureClient.Deliver(2, 2, new object[] { 1402, 2, new CGUID() }, client);
        FixtureClient.Deliver(2, 2, new object[] { 1402, 2, new int[] { 1888 } }, client);
        FixtureClient.Deliver(2, 2, new object[] { 1402, 2, "invalid", new int[] { 1888, 1 } }, client);
        tick();
        Require(!body.IsSleeping(), "invalid dependency accepted");
        FixtureClient.Deliver(2, 2, new object[] { 1402, 2, new CGUID(), new int[] { 1888, 1 } }, client);
        tick();
        Require(body.IsSleeping(), "scene initialization lost an optional GUID or dependency");
        FixtureClient.Deliver(3, 1, 1888, client);
        tick();
        Require(!body.IsSleeping(), "scene object did not release on removal");
        body.velocity = Vector3.one;
        Create();
        Require(!body.IsSleeping(), "moving plank put to sleep");
        body.velocity = Vector3.zero;
        Create();
        Require(body.IsSleeping(), "unresolved support");
        FixtureClient.Deliver(22, 1, new object[] { 1888, BuildingStatus.Online }, client);
        tick();
        Require(body.IsSleeping(), "a status without the floor counted as support");
        FixtureClient.Deliver(3, 2, 1888, client);
        tick();
        Require(body.IsSleeping(), "unrelated actor cancelled support");
        FixtureClient.Deliver(3, 1, 1888, client);
        tick();
        Require(!body.IsSleeping(), "removed support still blocking");

        Create();
        Time.ClockOffset = 29;
        Create();
        FixtureClient.Deliver(2, 1, new object[] { 3000, 1 }, client);
        FixtureClient.Deliver(2, 1, new object[] { 1402, 1 }, client);
        Time.ClockOffset = 31;
        tick();
        Time.ClockOffset = 0;
        Require(!body.IsSleeping(), "unrelated or unconfirmed traffic kept a plank asleep");
        Create();
        Time.ClockOffset = 29;
        Place(3000, 5);
        FixtureClient.Deliver(2, 1, new object[] { 3000, 1 }, client);
        Time.ClockOffset = 31;
        tick();
        Require(body.IsSleeping(), "timed out while the floor owner was still sending the scene");
        Time.ClockOffset = 57;
        FixtureClient.Deliver(2, 1, new object[] { 3000, 1 }, client);
        Time.ClockOffset = 61;
        tick();
        Time.ClockOffset = 0;
        Require(!body.IsSleeping(), "duplicate init renewed the floor timeout");
        Create();
        body.position = Vector3.one;
        tick();
        Require(!body.IsSleeping(), "held through movement");
        Create();
        var floor = Place(1888, 2).gameObject.AddComponent<BuildingComponent>();
        floor.BuildingStatus = BuildingStatus.Unknown;
        tick();
        Require(body.IsSleeping(), "missing building status counted as ready");
        floor.BuildingStatus = BuildingStatus.Construction;
        tick();
        Require(body.IsSleeping(), "placeholder floor still uses ghost colliders");
        floor.BuildingStatus = BuildingStatus.Online;
        tick();
        Require(!body.IsSleeping(), "completed floor did not release plank");
        Create();
        Require(!body.IsSleeping(), "already supported item suspended");
        floor.BuildingStatus = BuildingStatus.Construction;
        Create();
        FixtureClient.Deliver(22, 2, new object[] { 1888, BuildingStatus.Construction }, client);
        tick();
        Require(body.IsSleeping(), "accepted a floor status from the wrong actor");
        FixtureClient.Deliver(22, 1, new object[] { 1888, (int)BuildingStatus.Construction }, client);
        tick();
        Require(!body.IsSleeping(), "authoritative unfinished floor left the plank suspended");
        Create(1889);
        var host = client.CurrentRoom.Players[1];
        client.CurrentRoom.Players.Remove(1);
        tick();
        Require(!body.IsSleeping(), "departed floor owner still blocking");
        client.CurrentRoom.Players[1] = host;
        Create(1889);
        NetworkObjectManager.Instance.NetworkObjects.Remove(1402);
        tick();
        Require(!body.IsSleeping(), "removed plank still tracked");
        NetworkObjectManager.Instance.NetworkObjects.Add(1402, item);
        Create(1889);
        Require(body.IsSleeping(), "missing floor after rejoin");
        client.State = ClientState.Disconnected;
        tick();
        Require(!body.IsSleeping(), "lost room left an item asleep");
        FixtureClient.Unbind();
    }

    static void CheckAdaptive(bool patched)
    {
        var client = Start();
        if (patched)
        {
            PhotonNetworkManager.Instance.enabled = false;
            var (pump, tick) = FixtureClient.StartPump();
            tick();
            Require(pump.enabled, "pacing patch did not bind");
        }
        Adaptive.SetValue(null, new ReliableQueueDelayManager { VerboseLogs = false });
        ReliableQueueDelayManager.BeginSession(Guest);

        object Echo()
        {
            Time.time += 3;
            client.Sent.Clear();
            ReliableQueueDelayManager.GetWaitMultiplierForTarget(Guest);
            var ping = client.Sent.Single();
            Require(ping.Code == 164 && ping.Targets.Single() == Guest, "adaptive ping");
            FixtureClient.Deliver(164, 1, ping.Data);
            var reply = client.Sent[1];
            Require(reply.Code == 165 && reply.Targets.Single() == 1, "adaptive echo");
            return reply.Data;
        }

        int RoundTrip(int ms, byte? depth = null)
        {
            var reply = (object[])Echo();
            if (depth.HasValue) reply = new object[] { reply[0], reply[1], depth.Value };
            Time.time += ms / 1000f;
            FixtureClient.Deliver(165, Guest, reply, client);
            Require(ReliableQueueDelayManager.TryGetLastRttMsForTarget(Guest, out int measured) &&
                measured == ms, "unexpected accepted RTT");
            return ReliableQueueDelayManager.GetWaitMultiplierForTarget(Guest);
        }

        var stale = Echo();
        Echo(); // The first echo is already past its timeout when this next ping goes out.
        FixtureClient.Deliver(165, Guest, stale, client);
        Require(!ReliableQueueDelayManager.TryGetLastRttMsForTarget(Guest, out _), "accepted stale echo");
        for (int i = 0; i < 3; i++)
            Require(RoundTrip(15) == 1, "minimum pacing at stable RTT");
        Require(RoundTrip(200) == 3, "missing response to RTT spike");
        Piece(10000, 4, 1);
        Require(Send() == 15, "multiplier did not affect actual send");
        Require(RoundTrip(15) == 1, "recovery after spike");
        ReliableQueueDelayManager.BeginSession(Guest);
        for (int i = 0; i < 3; i++)
            Require(RoundTrip(15) == 1, "initial pacing");
        Require(RoundTrip(90) == 3, "moderate spike");
        for (int i = 0; i < 5; i++)
            Require(RoundTrip(15, 48) == 3, "sped up while the receiver was busy");
        Require(RoundTrip(15) == 3, "sped up while processing busy sample");
        var lost = Echo();
        Echo();
        FixtureClient.Deliver(165, Guest, lost, client);
        Require(RoundTrip(15) == 3, "sped up on a stale response");
        Require(RoundTrip(15) == 3, "sped up from only one sample");
        Require(RoundTrip(15) == (patched ? 1 : 3), "stuck delay after the queue drained");
        NetworkObjectManager.Instance.NetworkObjects.Remove(10000);
        Piece(10001, 4, 1);
        Require(Send() == (patched ? 5 : 15), "recovery did not reach the scene sender");
        Require(RoundTrip(90) == (patched ? 3 : 5), "second spike");
        for (int i = 0; i < 5; i++)
            Require(RoundTrip(90) >= 3, "sped up during sustained latency");
        var stats = client.RealtimePeer.Stats;
        var flight = typeof(TrafficStatsBase).GetProperty(nameof(stats.UdpReliableCommandsInFlight));
        for (int i = 1; i <= 12; i++)
        {
            flight.SetValue(stats, i);
            Require(RoundTrip(90) >= 3, "sped up while unacknowledged sends accumulated");
        }
        flight.SetValue(stats, 0);
        var retries = typeof(TrafficStatsBase).GetProperty(nameof(stats.UdpReliableCommandsResent));
        for (int i = 1; i <= 8; i++)
        {
            retries.SetValue(stats, i);
            Require(RoundTrip(90) >= 3, "sped up during retransmissions");
        }
        for (int i = 0; i < 8; i++)
            Require(RoundTrip(90, 8) >= 3, "stable delay hid receiver pressure");

        // Recorded join. The native three-sample baseline settles at 156 ms with a 5x wait.
        ReliableQueueDelayManager.BeginSession(Guest);
        foreach (int ms in new[] { 72, 52, 86, 51, 122 })
            RoundTrip(ms);
        Require(RoundTrip(157) == 5, "recorded backoff");
        foreach (int ms in new[] { 156, 154, 156, 157, 156, 156, 156, 139, 156, 157, 156, 155, 156, 156 })
            RoundTrip(ms);
        Require(RoundTrip(156) == (patched ? 1 : 5), "stuck above a stable new round trip");
        Require(RoundTrip(381) == (patched ? 3 : 7), "new spike after recovery");
        ReliableQueueDelayManager.BeginSession(Guest);
        Require(RoundTrip(15) == 1, "new join inherited old delays");
        ReliableQueueDelayManager.EndSession(Guest);
        Adaptive.SetValue(null, null);
        FixtureClient.Unbind();
    }

    static void CheckPackedTail()
    {
        var stream = new Snapshot(null, 5);
        var target = new RaiseEventArgs { TargetActors = new[] { Guest } };
        var lengths = new List<int>();
        Waits(5, (code, data) =>
        {
            object payload = data;
            if (!stream.Capture(ref code, ref payload, target, SendOptions.SendReliable))
                lengths.Add(((object[])payload).Length);
        });
        stream.Check(true);
        Require(lengths.SequenceEqual(new[] { 3 * Events.Length, 2 * Events.Length }), "partial final batch");
    }

    public static void Check()
    {
        var waits = Waits();
        var histogram = waits.GroupBy(n => n).OrderBy(g => g.Key).Select(g => g.Count());
        Require(waits.Sum() == 1175 && waits.Take(196).Sum() == 1054 &&
            histogram.SequenceEqual(new[] { 146, 32, 14, 9, 7, 2 }), "baseline wait distribution");
        Removals(220);
        CheckPackedTail();
        CheckOrder();
        CheckInterruptedJoin();
        CheckAdaptive(false);
        CheckAdaptive(true);
        CheckPendingSupports();
        Console.WriteLine("pacing pieces=210 waits=1175 removals=220 waitMultiplier=1,3,1");
    }
}
