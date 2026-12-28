using System;
using System.Linq;
using System.Reflection;
using System.Text.Json;
using PhoGa;
using Photon.Client;
using Photon.Realtime;
using UnityEngine;
using static FixtureClient;

static class Ownership
{
    const int Id = 3001;

    static void Require(bool ok, string step)
    {
        if (!ok) throw new InvalidOperationException("Ownership: " + step);
    }

    static SyncedObject Item(int owner, int id = Id, NetworkObjectManager manager = null)
    {
        if (manager == null)
        {
            manager = new NetworkObjectManager();
            typeof(NetworkObjectManager).GetProperty("Instance").SetValue(null, manager);
        }
        var obj = new GameObject("fixture");
        var item = obj.AddComponent<SyncedObject>();
        var sync = obj.AddComponent<OwnerSyncer>();
        typeof(SyncComponent).GetMethod("OnEnable", BindingFlags.Instance | BindingFlags.NonPublic)
            .Invoke(sync, null);
        item.Init(id, owner);
        manager.NetworkObjects.Add(id, item);
        return item;
    }

    public static void Check()
    {
        Time.time = 10;
        var guest = new FixtureClient(local: 2);
        var item = Item(1);
        item.ownedByHost = true;
        item.AskOwnership();
        Require(item.OwnerLocked && guest.Sent.Count == 0, "host-only item");
        item.ownedByHost = false;
        item.TransferOwnership(2);
        Require(!item.IsOwner && guest.Sent.Count == 0, "non-owner transfer");

        var child = new GameObject("child").AddComponent<SyncedObject>();
        child.SetOwnerHolder(item, 1);
        child.OwnerLocked = true;
        child.AskOwnership();
        Require(item.OwnerLocked && guest.Sent.Count == 0, "parent lock");
        child.OwnerLocked = false;
        Time.time = 10.49f;
        child.AskOwnership();
        Require(child.OwnerLocked && guest.Sent.Count == 0, "unlock grace");
        Time.time = 10.51f;
        child.AskOwnership();
        var ask = guest.Sent.Single();
        Require(ask.Code == 8 && ask.Targets.Single() == 1 && (int)((object[])ask.Data)[0] == Id
            && ask.Options.DeliveryMode == DeliveryMode.UnreliableUnsequenced, "default request");
        Time.time = 11.5f;
        item.AskOwnership(true);
        Require(guest.Sent.Count == 1, "shared request cooldown");
        Time.time = 11.52f;
        item.SetOwner(99);
        item.AskOwnership(true);
        Require(guest.Sent.Count == 2 && guest.Sent[1].Code == 8 && guest.Sent[1].Targets.Single() == 1
            && guest.Sent[1].Options.Reliability, "retry routed to host after owner left");

        var host = new FixtureClient(count: 3);
        item = Item(1);
        item.OwnerLocked = true;
        Deliver(8, 2, ask.Data);
        item.OwnerLocked = false;
        Deliver(8, 2, ask.Data);
        Require(item.IsOwner && host.Sent.Count == 0, "authority respects lock and unlock grace");
        Time.time += 0.51f;
        Deliver(8, 2, ask.Data);
        Deliver(8, 3, new object[] { Id, 3, Array.Empty<int>() });
        var grant = host.Sent.Single();
        Require(grant.Code == 6 && grant.Targets.Single() == 2 && grant.Options.Reliability
            && !item.IsOwnerWithTransferCheck(out bool owner) && owner, "exclusive pending grant");

        guest = new FixtureClient(local: 2, count: 3);
        // A grant can arrive before the guest requests its scene. The guest has
        // no receiver for that object yet, so it cannot confirm the transfer.
        var adjacent = Item(1, Id + 2);
        Deliver(6, 1, grant.Data);
        Require(guest.Sent.Count == 0 && !adjacent.IsOwner, "confirmed a grant before creation");
        item = Item(1, Id, NetworkObjectManager.Instance);
        Require(!item.IsOwner && guest.Sent.Count == 0, "creation replayed an earlier grant");
        Deliver(6, 1, grant.Data);
        var notice = guest.Sent.Single();
        Require(item.IsOwner && !item.IsOwnerWithTransferCheck(out _) && notice.Code == 7
            && notice.Options.Reliability && notice.Targets.OrderBy(n => n).SequenceEqual(new[] { 1, 3 }),
            "assignment and confirmation");
        Time.time += 0.11f;
        Require(item.IsOwnerWithTransferCheck(out _) && !item.OwnerLocked, "new owner usable");

        // A child can receive its parent assignment before the parent spawns.
        var assignment = new object[] { Id, Id + 1, 1 };
        Deliver(138, 1, assignment);
        var parent = new GameObject("late parent").AddComponent<SyncedObject>();
        parent.Init(Id + 1, 1);
        NetworkObjectManager.Instance.NetworkObjects.Add(parent.NetworkId, parent);
        var update = typeof(OwnerSyncer).GetMethod("Update", BindingFlags.Instance | BindingFlags.NonPublic)
            .CreateDelegate<Action>(item.GetComponent<OwnerSyncer>());
        Time.time += 0.19f;
        update();
        Require(item.OwnerHolder == null && item.IsOwner, "pending parent");
        Time.time += 0.02f;
        update();
        Require(item.OwnerHolder == parent && !item.IsOwner, "late parent recovery");
        Deliver(138, 1, assignment);
        Require(parent.MyOwned.Single() == item, "duplicate parent assignment");

        host = new FixtureClient();
        item = Item(1);
        Deliver(7, 2, notice.Data);
        Require(!item.IsOwner && item.OwnerId == 2 && host.Sent.Count == 0, "ownership convergence");
        item.SetOwner(99);
        Deliver(8, 2, ask.Data);
        Require(item.OwnerId == 2 && host.Sent.Single().Code == 7, "host recovery after stale owner");
        CheckJoin(hostSpawned: true, receiverReady: true);
        CheckJoin(hostSpawned: false, receiverReady: true);
        CheckJoin(hostSpawned: true, receiverReady: false);
        guest = new FixtureClient(local: 2);
        item = Item(-1);
        Require(item.OwnerId == -1 && !item.IsOwner && !item.OwnerLocked, "unresolved owner is not a lock");
        item.AskOwnership();
        Require(guest.Sent.Single().Targets.Single() == 1, "ask host about unresolved owner");
        Unbind();
        Console.WriteLine("Ownership checks passed. Missing host at grant reproduced divergent ownership.");
    }

    // Alternate the game's process-wide singletons, keeping each peer's original
    // item and timers. A new fixture clears the event routing table.
    static void CheckJoin(bool hostSpawned, bool receiverReady)
    {
        var manager = typeof(NetworkObjectManager).GetProperty("Instance");
        var guest = new FixtureClient(local: 2);
        var mirror = Item(1);
        var guestObjects = NetworkObjectManager.Instance;
        if (!hostSpawned) SpawnedPlayersRegistry.RemovePlayer(1);
        Require(!mirror.OwnerLocked && SpawnedPlayersRegistry.IsSpawned(1) == hostSpawned, "join setup");
        mirror.AskOwnership();
        var ask = guest.Sent.Single();
        Require(ask.Code == 8 && ask.Targets.Single() == 1, "direct request while joining");

        var host = new FixtureClient();
        var original = Item(1);
        var hostObjects = NetworkObjectManager.Instance;
        Deliver(8, 2, ask.Data);
        var grant = host.Sent.Single();
        Require(grant.Code == 6 && grant.Targets.Single() == 2 && grant.Options.Reliability
            && !original.IsOwnerWithTransferCheck(out bool owner) && owner, "join grant");

        guest = new FixtureClient(local: 2);
        manager.SetValue(null, guestObjects);
        if (!hostSpawned) SpawnedPlayersRegistry.RemovePlayer(1);
        if (receiverReady) PhotonEventManager.AddReceiver(mirror, 6);
        Deliver(6, 1, grant.Data);
        bool confirmed = hostSpawned && receiverReady;
        Require(mirror.IsOwner == receiverReady && guest.Sent.Count == (confirmed ? 1 : 0), "grant routing");
        if (!receiverReady)
            Require(mirror.OwnerId == 1 && !mirror.OwnerLocked && guest.CurrentRoom.GetPlayer(1).NickName == "peer",
                "missing grant should leave a named owner without a lock");
        if (!receiverReady) PhotonEventManager.AddReceiver(mirror, 6);
        SpawnedPlayersRegistry.AddSpawnedPlayer(1);
        Time.time += 2.01f;
        Require(mirror.IsOwnerWithTransferCheck(out _) == receiverReady
            && guest.Sent.Count == (confirmed ? 1 : 0), "no replay on registration");

        host = new FixtureClient();
        manager.SetValue(null, hostObjects);
        PhotonEventManager.AddReceiver(original, 7);
        if (confirmed)
        {
            var notice = guest.Sent.Single();
            Require(notice.Code == 7 && notice.Targets.Single() == 1 && notice.Options.Reliability, "join confirmation");
            Deliver(7, 2, notice.Data);
        }
        Require(original.IsOwnerWithTransferCheck(out _) == !confirmed
            && (original.OwnerId != mirror.OwnerId) == (receiverReady && !hostSpawned), "owners after join");
    }

    // Both objects already exist when this guest joins. Request one during the
    // live building stream and the other once it drains, with identical delivery.
    public sealed class Joining
    {
        public const string HostName = "Builder";
        const int First = 9001;
        readonly long start = Environment.TickCount64;
        readonly SyncedObject[] items = new SyncedObject[2];
        readonly Attempt[] attempts = { new(), new() };
        readonly bool host;
        readonly RealtimeClient client;

        sealed class Attempt
        {
            public long Ask { get; set; }
            public long Request { get; set; }
            public long Grant { get; set; }
            public long Apply { get; set; }
            public long Usable { get; set; }
            public long Confirm { get; set; }
            public long Resumed { get; set; }
            public int Queue { get; set; }
        }

        readonly Common.Islander.LoadManager loader;

        public Joining(RealtimeClient client, bool restoring)
        {
            this.client = client;
            host = client.LocalPlayer.IsMasterClient;
            if (restoring && !host)
            {
                loader = Common.Islander.LoadManager.Instance;
                Transition(true);
            }
        }

        void Transition(bool active)
        {
            if (loader == null) return;
            typeof(Common.Islander.LoadManager).GetField("_isTransitionInProgress",
                BindingFlags.NonPublic | BindingFlags.Instance).SetValue(loader, active);
            Require(loader.IsTransitionInProgress == active, "loader phase");
        }

        public bool Done => attempts.All(a => host ? a.Confirm > 0 : a.Usable > 0);
        public bool WaitingForSpawn => !host && attempts[0].Ask == 0;

        public void Frame(World world)
        {
            Pacing.UpdateTime();
            // The first host tick follows the coroutine's capture of pending buildings.
            if (items[0] == null)
                for (int i = 0; i < items.Length; i++)
                    items[i] = Item(1, First + i, NetworkObjectManager.Instance);
            if (host)
            {
                for (int i = 0; i < items.Length; i++)
                {
                    var a = attempts[i];
                    if (a.Grant > 0 && a.Confirm == 0 && a.Resumed == 0 &&
                        items[i].IsOwnerWithTransferCheck(out _) && !items[i].OwnerLocked)
                        a.Resumed = Environment.TickCount64;
                }
                return;
            }
            if (attempts[0].Ask == 0 && Environment.TickCount64 - start >= NetworkConstants.GuestSpawnHoldSeconds * 1000)
            {
                Require(!world.Complete && world.Creating, "no active join at first request");
                Transition(false);
                Ask(0);
            }
            for (int i = 0; i < attempts.Length; i++)
            {
                if (attempts[i].Ask > 0 && attempts[i].Apply == 0)
                    Require(items[i].OwnerId == 1 && !items[i].OwnerLocked &&
                        client.CurrentRoom.GetPlayer(items[i].OwnerId)?.NickName == HostName, "lost named host before grant");
                if (attempts[i].Usable == 0 && items[i].IsOwnerWithTransferCheck(out _) && !items[i].OwnerLocked)
                    attempts[i].Usable = Environment.TickCount64;
            }
        }

        void Ask(int i)
        {
            Require(!items[i].OwnerLocked && !items[i].IsOwner, "item already locked or owned");
            attempts[i].Queue = client.RealtimePeer.QueuedIncomingCommands;
            attempts[i].Ask = Environment.TickCount64;
            // Reliable asks isolate queueing from the default request's packet loss.
            items[i].AskOwnership(true);
        }

        public void AfterDrain()
        {
            Require(!host && attempts[0].Ask > 0, "missing early request");
            Ask(1);
        }

        public void Receive(EventData e)
        {
            int i = (int)((object[])e.CustomData)[0] - First;
            var a = attempts[i];
            var item = items[i];
            long now = Environment.TickCount64;
            Require(e.Sender == (host ? 2 : 1) && host == (e.Code != 6), "wrong transfer direction");
            if (e.Code == 8)
                Require(a.Request == 0 && item.IsOwnerWithTransferCheck(out _) && !item.OwnerLocked, "host lock");
            PhotonEventManager.Instance.OnEvent(e);
            if (e.Code == 8)
            {
                Require(!item.IsOwnerWithTransferCheck(out bool owner) && owner, "grant not pending");
                a.Request = now;
                a.Grant = Environment.TickCount64;
            }
            else if (e.Code == 6)
            {
                Require(a.Apply == 0 && item.IsOwner && !item.IsOwnerWithTransferCheck(out _), "grant rejected");
                a.Apply = now;
            }
            else
            {
                Require(a.Confirm == 0 && item.OwnerId == 2, "confirmation rejected");
                a.Confirm = now;
            }
        }

        public void Report()
        {
            Require(Done && items.All(o => o.OwnerId == 2 && !o.OwnerLocked), "join ownership did not converge");
            Console.WriteLine("JOIN " + JsonSerializer.Serialize(attempts));
        }
    }

    // Both clients use the game's request, grant and confirmation handlers. Only
    // the phase markers and the player's deliberate second click belong to the test.
    public static void Wire(RealtimeClient client, Action tick)
    {
        using var link = new Exchange(client, tick);
        bool host = link.Host;
        var item = Item(link.HostId);
        long? grantMs = null;
        bool retried = false;
        if (host)
        {
            item.OwnerLocked = true;
            link.Signal(1);
            link.Until(() => link.Received(8) == 1, "locked request");
            Require(item.OwnerLocked && item.IsOwner && link.Sent(6) == 0, "locked transfer");
            item.OwnerLocked = false;
            link.Signal(2);
            link.Until(() => item.OwnerId == link.Other, "guest confirmation");
            link.Wait(150);
            item.AskOwnership(true);
            link.Until(() => item.IsOwnerWithTransferCheck(out _), "return grant");
            link.Signal(3);
        }
        else
        {
            link.Await(1);
            item.AskOwnership(true);
            item.AskOwnership(true);
            Require(link.Sent(8) == 1, "request cooldown");
            link.Await(2);
            link.Wait(1100);
            long start = link.ElapsedMs;
            item.AskOwnership();
            link.Until(() => item.IsOwner || link.ElapsedMs - start >= 1250, "default request");
            if (!item.IsOwner)
            {
                retried = true;
                item.AskOwnership(true);
                link.Until(() => item.IsOwner, "manual retry");
            }
            grantMs = link.ElapsedMs - start;
            link.Await(3);
            link.Until(() => item.OwnerId == link.HostId, "return confirmation");
        }
        Require(item.OwnerId == link.HostId && item.IsOwner == host && !item.OwnerLocked, "final owner");
        Require(link.Sent(6) == 1 && link.Received(6) == 1 && link.Sent(7) == 1 && link.Received(7) == 1, "grant counts");
        Console.WriteLine("OWNERSHIP " + JsonSerializer.Serialize(new {
            host, requestsSent = link.Sent(8), requestsReceived = link.Received(8), retried, grantMs, grants = link.Sent(6)
        }));
    }
}
