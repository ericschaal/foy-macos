using System;
using System.Collections.Generic;
using System.Linq;
using System.Reflection;
using PhoGa;
using Photon.Client;
using Photon.Realtime;
using UnityEngine;
using static PhoGa.NetworkEventIds;

// Exercise only the installed callback boundary. No private stream fields or helper methods.
static class SceneChecks
{
    const byte Control = 195, Batch = 196;
    const int Host = 1, Guest = 2, Other = 3;

    static void Check(bool ok, string step)
    {
        if (!ok) throw new InvalidOperationException("scene: " + step);
    }

    static object[] Spawn(int actor) => new object[] { actor, actor, Vector3.zero, Quaternion.identity, 0, -1 };

    static void Send(byte code, object data, int actor) =>
        PhotonEventManager.Instance.RaiseEventToActor(code, data, actor, SendOptions.SendReliable);

    static (FixtureClient, Action) Room(int local)
    {
        var client = new FixtureClient(local, Other);
        typeof(NetworkObjectManager).GetProperty("Instance").SetValue(null, new NetworkObjectManager());
        for (int i = 1; i <= Other; i++)
        {
            var avatar = Pacing.Place(i, 0);
            avatar.name = "player";
            avatar.OwnerId = i;
        }
        PhotonNetworkManager.Instance.enabled = false;
        if (local != Host) client.RemoveCallbackTarget(PhotonEventManager.Instance);
        var (pump, update) = FixtureClient.StartPump();
        void Tick()
        {
            update();
            Check(pump.enabled, "pump stopped");
        }
        Tick();
        return (client, Tick);
    }

    static int[] Offer(FixtureClient client, int actor)
    {
        Send(SpawnPlayerFromEvent, Spawn(actor), actor);
        var fields = (object[])client.Sent.Last().Data;
        Check(fields.Length == 7 && fields[6] is int[] tag && tag.Length == 2 && tag[1] > 0, "spawn offer");
        return (int[])fields[6];
    }

    static void Command(FixtureClient client, int actor, int[] offer, int step = 0) =>
        FixtureClient.Deliver(Control, actor, new int[] { offer[0], offer[1], step }, client);

    static void Receive(int[] tag)
    {
        var (client, tick) = Room(Guest);
        var received = new List<byte>();
        client.EventReceived += e => { if (e.Code is 1 or 2 or 22 or 31 or 7) received.Add(e.Code); };
        void Announce(int sender, int[] offer)
        {
            var spawn = Spawn(Guest).Append((object)offer).ToArray();
            FixtureClient.Deliver(SpawnPlayerFromEvent, sender, spawn, client);
        }
        void Ask(byte expected, int target = Host)
        {
            client.Sent.Clear();
            Send(AskForObjectsOnScene, Guest, target);
            var message = client.Sent.Single();
            Check(message.Code == expected && message.Targets.Single() == target && message.Options.Reliability,
                "unexpected scene negotiation");
        }
        Ask(AskForObjectsOnScene);
        Announce(Other, tag);
        Ask(AskForObjectsOnScene);
        Announce(Host, new[] { tag[0] + 1, tag[1] });
        Ask(AskForObjectsOnScene);
        Announce(Host, tag);
        Ask(AskForObjectsOnScene, Other);
        Ask(Control);
        Check(((int[])client.Sent.Single().Data).SequenceEqual(new[] { tag[0], tag[1], 0 }), "ticket changed");

        object[] Init(int id, int owner = Host) => new object[] { id, owner };
        void Deliver(byte[] kinds, object[] data, int actor = Host, int step = 1, int? ticket = null) =>
            FixtureClient.Deliver(Batch, actor, new object[] { ticket ?? tag[1], step, kinds, data }, client);
        byte[] init = { InitSceneObjectEvent };
        object[] valid = { Init(82) };
        Deliver(init, valid, Other);
        Deliver(init, valid, ticket: tag[1] + 1);
        Deliver(init, valid, step: 2);
        Deliver(init, new object[] { Init(82, Guest) });
        Deliver(init, new object[] { Init(-1) });
        Deliver(init, Array.Empty<object>());
        Deliver(init, new object[] { new object[] { 82, Host, new int[] { 82, Other } } });
        Deliver(new byte[] { 2, 7 }, new object[] { Init(82), Init(82, Guest) });
        Deliver(new byte[] { 2, 22 }, new object[] { Init(82), Init(83) });
        Deliver(new byte[] { 2, 22 }, new object[] { Init(82), Init(82, -99) });
        Deliver(new byte[] { 2, 22 }, new object[] { Init(82), new object[] { 82, 0, 0 } });
        var empty = new object[] { 82, new object[] { 0 } };
        Deliver(new byte[] { 2, 31 }, new object[] { Init(82), new object[] { 82, new object[] { 1 } } });
        Deliver(new byte[] { 2, 31 }, new object[] { Init(82), new object[] { 82, new object[] { 0, "extra" } } });
        Deliver(new byte[] { 2, 31 }, new object[] { Init(83), empty });
        Deliver(new byte[] { 2, 31, 31 }, new object[] { Init(82), empty, empty });
        Deliver(new byte[] { 1 }, new object[] {
            new object[] { 82, Host, "wood", new Vector3 { x = float.NaN }, Quaternion.identity } });
        Deliver(new byte[] { 2, 2 }, new object[] { Init(82), Init(82) });
        Deliver(Enumerable.Repeat((byte)1, 10).ToArray(), Enumerable.Range(910, 10).Select(i =>
            (object)new object[] { i, Host, new string('w', 150), Vector3.zero, Quaternion.identity }).ToArray());
        Deliver(Enumerable.Repeat((byte)2, 13).ToArray(), Enumerable.Range(100, 13).Select(i => (object)Init(i)).ToArray());
        Check(received.Count == 0 && client.Sent.Count == 1, "invalid packet applied or acknowledged");
        Deliver(init, valid);
        Deliver(init, valid);
        Deliver(new byte[] { 22 }, new object[] { Init(83, 0) }, step: 2);
        Deliver(new byte[] { 22, 23 }, new object[] { Init(82, 0), Init(82, 0) }, step: 2);
        Check(received.Count == 1, "invalid continuation changed the preceding create");
        Deliver(new byte[] { 2, 22 }, new object[] { Init(83), Init(83, 0) }, step: 2);
        Check(received.SequenceEqual(new byte[] { 2, 2, 22 }) && client.Sent.Count == 2 &&
            ((int[])client.Sent.Last().Data)[2] == 2, "wrong application order or receipt");
        Command(client, Host, tag, -1);
        Deliver(init, valid, step: 3);
        Check(received.Count == 3, "packet after end");
        Announce(Host, tag);
        Ask(Control);
        Announce(Host, new[] { tag[0], tag[1] + 2 });
        Ask(Control);
        Check(((int[])client.Sent.Single().Data)[1] == tag[1] + 2, "stale scene offer survived respawn");
        Deliver(init, valid);
        Check(received.Count == 3, "packet from prior spawn");
        Deliver(init, valid, ticket: tag[1] + 2);
        Check(received.Count == 4, "replacement scene request lost");
        Deliver(new byte[] { 22 }, new object[] { Init(82, 0) }, step: 2, ticket: tag[1] + 2);
        Deliver(new byte[] { 22 }, new object[] { Init(82, 0) }, step: 3, ticket: tag[1] + 2);
        Check(received.Count == 5, "lost or repeated status across a component boundary");
        Deliver(new byte[] { 2, 22, 23, 24, 26, 28, 31 }, new object[] {
            Init(84), Init(84, 0), new object[] { 84, 0, 0 }, new object[] { 84, .5f },
            new object[] { 84, true, true, false, false, true }, new object[] { 84 },
            new object[] { 84, new object[] { 0 } } }, step: 3, ticket: tag[1] + 2);
        Check(received.Skip(5).SequenceEqual(new byte[] { 2, 22, 31 }), "empty building state was not delivered");
        client.CurrentRoom.Players.Remove(Host);
        tick();
        FixtureClient.Unbind();
    }

    static void CheckSelection()
    {
        var (client, tick) = Room(Host);
        var objects = NetworkObjectManager.Instance.NetworkObjects;
        var parent = Pacing.Place(99999, 900);
        parent.isParent = true;
        var scene = parent.gameObject.AddComponent<NetworkSceneId>();
        typeof(NetworkSceneId).GetField("id", BindingFlags.Instance | BindingFlags.NonPublic)
            .SetValue(scene, parent.NetworkId);
        var child = Pacing.Place(93, 1);
        child.isChild = true;
        parent.gameObject.Children.Add(child.gameObject);
        for (int id = 100; id <= 180; ++id) Pacing.Place(id, id - 99);
        objects[101].gameObject.AddComponent<Model.Entities.BuildingComponent>();
        objects[100].gameObject.AddComponent<Rigidbody>();
        var offer = Offer(client, Guest);
        client.Sent.Clear();
        Command(client, Guest, offer);
        NetworkSceneManager.CheckIfNeedToSendAndSync(140);
        var ids = new List<int>();
        bool moved = false;
        for (int frame = 0; frame < 60; frame++)
        {
            tick();
            foreach (var m in client.Sent)
            {
                if (m.Code == Batch)
                {
                    var packet = (object[])m.Data;
                    foreach (object[] row in (object[])packet[3]) ids.Add((int)row[0]);
                }
                else if (m.Code == CreateObjectEvent) ids.Add((int)((object[])m.Data)[0]);
                else if (m.Code == 101) ids.Add((int)((object[])m.Data)[2]);
                else Check(m.Code is Control or 153, "unexpected unbatched event");
            }
            if (client.Sent.Any(m => m.Code == Control)) break;
            client.Sent.Clear();
            if (ids.Count < 8 || moved) continue;
            objects.Remove(129);
            objects[Guest].transform.position = new Vector3 { x = 81 };
            moved = true;
        }
        Check(moved && ids.Take(5).SequenceEqual(new[] { 140, 99999, 93, 101, 102 }),
            "immediate, priority, child or building order");
        Check(ids.Count == 82 && ids.Distinct().Count() == ids.Count && !ids.Contains(129) &&
            ids.IndexOf(180) < ids.IndexOf(130), "failed to rerank or a deleted object reappeared");
        FixtureClient.Unbind();
    }

    sealed class NonemptyContainer : SyncComponent
    {
        protected override byte[] SyncEvents() => new[] { ResourceContainerChanged };
        public override bool ReceiveEvent(EventData evt, object[] data) => throw new NotSupportedException();
        public override void SendInitSync(int actor) =>
            Send(ResourceContainerChanged, new object[] { 81, new object[] { 1, "wood", Array.Empty<object>() } }, actor);
    }

    static void CheckComponentOrder()
    {
        var (client, tick) = Room(Host);
        var building = Pacing.Place(81, 0);
        building.AddReceiver(ResourceContainerChanged, new NonemptyContainer());
        building.gameObject.AddComponent<Model.Entities.BuildingComponent>();
        Building.Attach(building.gameObject);
        var ticket = Offer(client, Guest);
        Command(client, Guest, ticket);
        client.Sent.Clear();
        for (int i = 0; i < 10; i++) tick();
        var sent = client.Sent.Where(m => m.Code != JoinSyncPingRequestEvent).ToArray();
        Check(sent.Select(m => m.Code).SequenceEqual(new byte[] { Batch, ResourceContainerChanged, Batch, Control }) &&
            ((byte[])((object[])sent[0].Data)[2]).SequenceEqual(new byte[] { 1 }) &&
            ((byte[])((object[])sent[2].Data)[2]).SequenceEqual(new byte[] { 22, 23, 24, 26, 28, 31 }),
            "component split changed order or disabled batching");
        FixtureClient.Unbind();
    }

    static void CheckSessions()
    {
        string previous = Environment.GetEnvironmentVariable("FOY_FAST_JOIN");
        try
        {
            Environment.SetEnvironmentVariable("FOY_FAST_JOIN", "0");
            var (disabled, _) = Room(Host);
            Send(SpawnPlayerFromEvent, Spawn(Guest), Guest);
            Check(((object[])disabled.Sent.Last().Data).Length == 6, "opt-out changed the spawn");
            FixtureClient.Unbind();
        }
        finally { Environment.SetEnvironmentVariable("FOY_FAST_JOIN", previous); }

        var (client, tick) = Room(Host);
        for (int id = 100; id < 150; id++) Pacing.Place(id, id);
        var first = Offer(client, Guest);
        Check(Offer(client, Guest).SequenceEqual(first), "duplicate spawn changed a live ticket");
        Command(client, Guest, first);
        tick();
        Check(client.Sent.Any(m => m.Code == Batch), "transfer did not start");
        client.CurrentRoom.Players.Remove(Guest);
        client.AddPeer(Guest);
        var second = Offer(client, Guest);
        Check(second[1] != first[1], "reused a departed player's ticket");
        client.Sent.Clear();
        Command(client, Guest, first);
        tick();
        Check(client.Sent.Count == 0, "delivered to a replacement peer");
        Command(client, Guest, second);
        for (int i = 0; i < 10; i++) tick();
        Check(client.Sent.Any(m => m.Code == Control) && client.Sent.Where(m => m.Code == Batch)
            .Sum(m => ((byte[])((object[])m.Data)[2]).Length) == 50, "replacement peer missed objects");

        var unused = Offer(client, Guest);
        FixtureClient.Deliver(AskForObjectsOnScene, Guest, Guest, client);
        var native = NetworkObjectManager.Instance.Routine;
        Check(native != null, "native request ignored");
        while (native.MoveNext())
            if (native.Current is System.Collections.IEnumerator child) while (child.MoveNext()) { }
        client.Sent.Clear();
        Command(client, Guest, unused);
        tick();
        Check(client.Sent.Count == 0, "native request left a usable fast ticket");
        FixtureClient.Unbind();
    }

    static int[] SendToTwo()
    {
        var (client, tick) = Room(Host);
        for (int i = 100; i < 510; i++) Pacing.Place(i, i);
        var first = Offer(client, Guest);
        var second = Offer(client, Other);
        Check(first[1] != second[1], "reused ticket");
        client.Sent.Clear();
        Command(client, Other, first);
        Command(client, Guest, second);
        tick();
        Check(client.Sent.Count == 0, "accepted a ticket issued to someone else");
        Command(client, Guest, first);
        Command(client, Other, second);
        Command(client, Guest, first);
        for (int i = 0; i < 50; i++) tick();
        int Count(int actor) => client.Sent.Count(m => m.Code == Batch && m.Targets.Single() == actor);
        Check(Count(Guest) == 16 && Count(Other) == 16, "concurrent senders did not stop at their window");
        Command(client, Guest, first, 20);
        Command(client, Other, first, 2);
        tick();
        Check(Count(Guest) == 16 && Count(Other) == 16, "incorrect receipt opened window");
        Command(client, Guest, first, 2);
        Command(client, Guest, first, 2);
        for (int i = 0; i < 5; i++) tick();
        Check(Count(Guest) == 18 && Count(Other) == 16, "receipts changed another player's window");
        client.CurrentRoom.Players.Remove(Guest);
        tick();
        Time.ClockOffset += 11;
        tick();
        Time.ClockOffset -= 11;
        Check(client.Sent.Count(m => m.Code == Control && ((int[])m.Data)[2] == -1) == 1,
            "stalled guest did not return to native pacing");
        var resume = NetworkObjectManager.Instance.Routine;
        Check(resume != null, "missing native continuation");
        while (resume.MoveNext())
            while (((System.Collections.IEnumerator)resume.Current).MoveNext()) { }
        var ids = client.Sent.Where(m => m.Targets.Single() == Other && m.Code is Batch or CreateObjectEvent)
            .SelectMany(m => m.Code == Batch ? (object[])((object[])m.Data)[3] : new[] { m.Data })
            .Select(d => (int)((object[])d)[0]).ToArray();
        Check(ids.SequenceEqual(Enumerable.Range(100, 410)), "lost or repeated objects on timeout");
        FixtureClient.Unbind();
        return first;
    }

    public static void Run()
    {
        CustomTypesProject.Register();
        typeof(RealtimeClient).Assembly.GetType("Photon.Realtime.CustomTypesUnity", true)
            .GetMethod("Register", BindingFlags.Static | BindingFlags.Public | BindingFlags.NonPublic)
            .Invoke(null, null);
        CheckSelection();
        CheckSessions();
        CheckComponentOrder();
        Receive(SendToTwo());
        Console.WriteLine("Scene negotiation, payload rejection, concurrent windows and timeout recovery passed.");
    }
}
