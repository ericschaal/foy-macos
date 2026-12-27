using System;
using System.Linq;
using System.Reflection;
using Model.Entities;
using PhoGa;
using Photon.Client;
using UnityEngine;

// Use the game's data component and syncer without a rendered building or placement graph.
sealed class Building
{
    readonly int id;
    readonly BuildingComponent state;
    readonly BuildingSyncer sync;
    readonly BuildingResourceContainerSyncer resources;

    static void Require(bool ok, string step)
    {
        if (!ok) throw new InvalidOperationException("building: " + step);
    }

    static T AddSync<T>(GameObject go, bool enable) where T : SyncComponent
    {
        const BindingFlags flags = BindingFlags.Instance | BindingFlags.NonPublic;
        var sync = go.AddComponent<T>();
        typeof(T).GetMethod("Awake", flags).Invoke(sync, null);
        if (enable) typeof(T).GetMethod("OnEnable", flags).Invoke(sync, null);
        return sync;
    }

    public static void Attach(GameObject go)
    {
        int id = go.GetComponent<SyncedObject>().NetworkId;
        var state = go.GetComponent<BuildingComponent>();
        state.BuildingStatus = BuildingStatus.Construction;
        state.SetPlacementStatus(PlacementStatus.UnsuitableSurface);
        state.SetPlacementStatusRuntime(PlacementStatus.UnsuitableSocket);
        state.Progress = (id % 8 + 1) / 16f;
        state.IsNew = (id & 1) != 0;
        state.DisallowMove = (id & 2) != 0;
        state.DisallowDestroy = (id & 4) != 0;
        state.DisallowUpgrade = (id & 8) != 0;
        state.IgnoreBoundsOnUpgrade = (id & 16) != 0;
        AddSync<BuildingSyncer>(go, true);
        AddSync<BuildingResourceContainerSyncer>(go, true);
    }

    public Building(int id)
    {
        this.id = id;
        var go = new GameObject("guest piece");
        go.AddComponent<SyncedObject>().NetworkId = id;
        state = go.AddComponent<BuildingComponent>();
        sync = AddSync<BuildingSyncer>(go, false);
        resources = AddSync<BuildingResourceContainerSyncer>(go, false);
    }

    public void Receive(EventData e)
    {
        var data = (object[])e.CustomData;
        SyncComponent receiver = e.Code == 31 ? resources : sync;
        Require((int)data[0] == id && receiver.ReceiveEvent(e, data), "rejected event " + e.Code);
        Require(e.Code switch
        {
            22 => state.BuildingStatus == BuildingStatus.Construction,
            23 => state.GetPlacementStatus() == PlacementStatus.UnsuitableSurface &&
                  state.GetPlacementStatusRuntime() == PlacementStatus.UnsuitableSocket,
            24 => state.Progress == (id % 8 + 1) / 16f,
            26 => state.IsNew == ((id & 1) != 0) && state.DisallowMove == ((id & 2) != 0) &&
                  state.DisallowDestroy == ((id & 4) != 0) && state.DisallowUpgrade == ((id & 8) != 0) &&
                  state.IgnoreBoundsOnUpgrade == ((id & 16) != 0),
            28 => true, // No placement graph. Check dispatch only.
            31 => ((object[])data[1]).Length == 1 && (int)((object[])data[1])[0] == 0,
            _ => false
        }, "state after event " + e.Code);
    }

    public static void Check()
    {
        const int id = 10010;
        var client = new FixtureClient();
        var go = new GameObject("host piece");
        var item = go.AddComponent<SyncedObject>();
        item.NetworkId = id;
        item.OwnerId = 1;
        go.AddComponent<BuildingComponent>();
        Attach(go);
        Require(item.SendInitSync(2) == 2, "component count");
        Require(client.Sent.Select(s => s.Code).SequenceEqual(new byte[] { 22, 23, 24, 26, 28, 31 }), "initial sync");
        var guest = new Building(id);
        var other = new Building(id + 1);
        foreach (var sent in client.Sent)
        {
            var e = new EventData { Code = sent.Code };
            e.Parameters.Add(e.CustomDataKey, sent.Data);
            guest.Receive(e);
            if (sent.Code == 28 || sent.Code == 31) continue;
            Require(!other.sync.ReceiveEvent(e, (object[])sent.Data), "wrong piece");
            Require(!guest.sync.ReceiveEvent(e, new object[] { id }), "short payload");
        }
        Require(other.state.Progress == 1 && other.state.IsNew, "changed adjacent piece");
        FixtureClient.Unbind();
        Console.WriteLine("Building sync state, wrong ID and short payload checks passed.");
    }
}
