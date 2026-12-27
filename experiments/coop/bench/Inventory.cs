using System;
using System.Linq;
using System.Reflection;
using System.Runtime.CompilerServices;
using System.Text.Json;
using CommonGameSpecific;
using Model;
using Model.Entities;
using PhoGa;
using Photon.Client;
using Photon.Realtime;
using UnityEngine;

static class Inventory
{
    const string Token = "fixture", Filler = "filler";

    static void Require(bool ok, string step)
    {
        if (!ok) throw new InvalidOperationException("inventory: " + step);
    }

    // The real catalog constructor reads settings. Inject only an in-memory item table.
    sealed class Catalog : ItemsDB, IDisposable
    {
        public Catalog()
        {
            Require(DataStorageSpecific.Instance == null, "unexpected game catalog");
            foreach (string id in new[] { Token, Filler })
            {
                var info = new ItemInfo();
                typeof(ItemInfo).GetProperty("Id").SetValue(info, id);
                typeof(ItemInfo).GetProperty("StackSize").SetValue(info, 8);
                typeof(ItemInfo).GetProperty("Health").SetValue(info, 100f);
                _dictionary.Add(id, info);
            }
            var db = (DataStorageSpecific)RuntimeHelpers.GetUninitializedObject(typeof(DataStorageSpecific));
            typeof(DataStorageSpecific).GetProperty("ItemsDB").SetValue(db, this);
            DataStorageSpecific.Instance = db;
        }

        public void Dispose() => DataStorageSpecific.Instance = null;
    }

    sealed class Chest
    {
        public readonly ResourcesContainer Items;
        public readonly ResourceContainerSyncer Sync;
        public int Count => Items.GetResourceCount(Token);

        public Chest(int owner = 1)
        {
            var go = new GameObject("fixture chest");
            var obj = go.AddComponent<SyncedObject>();
            obj.Init(4001, owner);
            Items = go.AddComponent<ContainerComponent>().Resources;
            Sync = go.AddComponent<ResourceContainerSyncer>();
            foreach (string method in new[] { "Awake", "OnEnable" })
                typeof(ResourceContainerSyncer).GetMethod(method, BindingFlags.NonPublic | BindingFlags.Instance)
                    .Invoke(Sync, null);
        }

        public void Receive(FixtureClient from, byte code, int target)
        {
            var evt = from.Sent.Single();
            Require(evt.Code == code && evt.Options.Reliability && evt.Targets.Single() == target,
                "delivery for event " + code);
            Require(Sync.ReceiveEvent(new EventData { Code = code }, (object[])evt.Data), "apply " + code);
            from.Sent.Clear();
        }
    }

    public static void Check()
    {
        using var catalog = new Catalog();
        try
        {
            var host = new FixtureClient();
            var chest = new Chest();
            var stack = ResourceStack.CreateResourceStack(Token, 5);
            var full = new ResourcesContainer(ContainerLimitType.Quantity, 0, ContentFilter.None);
            Require(!full.AddResourceStack(stack) && stack.Container == null, "reject when full");
            Require(chest.Items.AddResourceStack(stack), "seed chest");
            var bag = new ResourcesContainer(ContainerLimitType.Quantity, 1, ContentFilter.None);
            try
            {
                bag.AddResourceStack(stack);
                throw new InvalidOperationException("stack already belongs to chest");
            }
            catch (ArgumentException) { Require(stack.Container == chest.Items, "stack duplicated"); }
            chest.Sync.SendFullSync(2);
            var guest = new FixtureClient(local: 2);
            var mirror = new Chest();
            mirror.Receive(host, 29, 2);
            Require(mirror.Count == 5 && guest.Sent.Count == 0, "initial snapshot");

            var item = mirror.Items.TakeResource(Token);
            Require(item != null && bag.AddResource(item) && mirror.Count == 4, "take into bag");
            host = new FixtureClient();
            chest.Receive(guest, 176, 1);
            guest = new FixtureClient(local: 2);
            mirror.Receive(host, 176, 2);
            Require(mirror.Count == 4 && chest.Count == 4 && bag.GetResourceCount(Token) == 1
                && guest.Sent.Count == 0, "one debit, no double application of echo");

            mirror.Sync.SendDeltaToOwner(ResourceContainerDeltaType.RemoveResource, Token, 5);
            Require(mirror.Count == 0, "optimistic overdraw");
            host = new FixtureClient();
            chest.Receive(guest, 176, 1);
            guest = new FixtureClient(local: 2);
            mirror.Receive(host, 29, 2);
            Require(mirror.Count == chest.Count && chest.Count + bag.GetResourceCount(Token) == 5
                && guest.Sent.Count == 0, "full correction after rejected overdraw");
            Console.WriteLine("Inventory transfer, reliable echo and overdraw correction passed.");
        }
        finally
        {
            FixtureClient.Unbind();
        }
    }

    // Each peer owns a private bag. Only the shared chest travels over Photon.
    // Ordered markers follow the game's reliable events, so the two peers check
    // the same handoff before either peer can perform the next one.
    public static void Wire(RealtimeClient client, Action tick)
    {
        using var catalog = new Catalog();
        using var link = new Exchange(client, tick);
        bool host = link.Host;
        var chest = new Chest(link.HostId);
        var bag = new ResourcesContainer(ContainerLimitType.Quantity, 1, ContentFilter.None);
        void CheckState(int stored, int held, int fillers = 4)
        {
            Require(chest.Count == stored && chest.Items.GetResourceCount(Filler) == fillers
                && bag.GetResourceCount(Token) == held && bag.EnumerateResourceData().Count() == held,
                $"expected chest={stored}, bag={held}, fillers={fillers}");
        }
        ResourceData Withdraw()
        {
            var item = chest.Items.TakeResource(Token);
            Require(item != null && item.Owner == null && bag.AddResource(item) && item.Owner.Container == bag,
                "take unique item");
            CheckState(0, 1);
            return item;
        }

        if (host)
        {
            Require(chest.Items.AddResourceStack(ResourceStack.CreateResourceStack(Filler, 4))
                && chest.Items.AddResourceStack(ResourceStack.CreateResourceStack(Token, 1)), "seed");
            chest.Sync.SendFullSync(link.Other);
            link.Signal(1);
            link.Await(2);
            CheckState(0, 0);
            Require(link.Received(176) == 1, "withdrawal");
            link.Signal(3);
            link.Await(4);
            Require(link.Received(176) == 2, "overdraw request");
            CheckState(0, 0);
            link.Signal(5);
            link.Await(6);
            CheckState(1, 0);
            Require(link.Received(176) == 3, "return");
            Withdraw();
            chest.Sync.SendFullSync(link.Other);
            link.Signal(7);
            link.Await(8);
        }
        else
        {
            link.Await(1);
            CheckState(1, 0);
            var item = Withdraw();
            link.Signal(2);
            link.Await(3);
            CheckState(0, 1);
            Require(link.Received(176) == 1, "withdrawal echo");
            int before = link.Received(29);
            chest.Sync.SendDeltaToOwner(ResourceContainerDeltaType.RemoveResource, Filler, 5);
            CheckState(0, 1, 0);
            link.Signal(4);
            link.Await(5);
            CheckState(0, 1);
            Require(link.Received(29) == before + 1 && link.Received(176) == 1, "correction without echo");
            Require(ReferenceEquals(item, bag.TakeResource(Token)) && chest.Items.AddResource(item),
                "return unique item");
            CheckState(1, 0);
            link.Signal(6);
            link.Await(7);
            Require(link.Received(176) == 2, "return echo");
            CheckState(0, 0);
            link.Signal(8);
        }
        CheckState(0, host ? 1 : 0);
        Console.WriteLine("INVENTORY " + JsonSerializer.Serialize(new {
            host, chestTokens = chest.Count, bagTokens = bag.GetResourceCount(Token),
            fillers = chest.Items.GetResourceCount(Filler), deltas = link.Received(176), snapshots = link.Received(29),
            requests = link.Received(30), corrected = true, elapsedMs = link.ElapsedMs
        }));
    }
}
