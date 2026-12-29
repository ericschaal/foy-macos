using System;
using System.Collections.Generic;
using Model;
using Model.Entities;
using PhoGa;
using Photon.Client;
using Photon.Realtime;
using UnityEngine;

namespace FoyCoop
{
    // Photon orders a single sender's stream. Another actor may still be sending the floor.
    sealed class PendingSupports : IOnEventCallback
    {
        const double IdleTimeout = 30;
        readonly Room room;
        readonly List<Pending> waiting = new();
        bool closed;

        sealed class Pending
        {
            public SyncedObject Item;
            public Rigidbody Body;
            public int Support, Actor, LastCreated;
            public Vector3 Position;
            public double Expires;
        }

        public PendingSupports(Room room) => this.room = room;

        public void OnEvent(EventData e)
        {
            if (closed) return;
            try
            {
                if (e.Code == NetworkEventIds.RemoveObjectEvent && e.CustomData is int removed)
                {
                    Resolve(removed, e.Sender);
                    return;
                }
                // A fresh prefab can report Construction before its first authoritative status.
                if (waiting.Count != 0 && e.Code == NetworkEventIds.BuildingStatusChanged &&
                    e.CustomData is object[] state && state.Length >= 2 && state[0] is int updated &&
                    state[1] is int or BuildingStatus && (BuildingStatus)state[1] != BuildingStatus.Unknown)
                {
                    var manager = NetworkObjectManager.Instance;
                    if (manager != null && manager.NetworkObjects.TryGetValue(updated, out var floor) &&
                        floor != null && floor.OwnerId == e.Sender &&
                        floor.GetComponent<BuildingComponent>()?.BuildingStatus == (BuildingStatus)state[1])
                        Resolve(updated, e.Sender);
                    return;
                }
                if (e.Code != NetworkEventIds.CreateObjectEvent && e.Code != NetworkEventIds.InitSceneObjectEvent) return;
                int count = e.Code == NetworkEventIds.CreateObjectEvent ? 5 : 2;
                if (!(e.CustomData is object[] data) || data.Length < count || data.Length > count + 2 ||
                    !(data[0] is int id) || id <= 0 || !(data[1] is int owner) || owner != e.Sender ||
                    (data.Length == count + 2 && !(data[count] is CGUID))) return;
                var support = data.Length > count ? data[data.Length - 1] as int[] : null;
                if (waiting.Count == 0 && support == null) return;
                var world = NetworkObjectManager.Instance;
                if (world == null || !world.NetworkObjects.TryGetValue(id, out var item) ||
                    item == null || item.OwnerId != owner || item.IsOwner || !Active(owner)) return;
                // Large scenes take longer than the timeout. Count progress only from the expected sender.
                double now = Time.realtimeSinceStartupAsDouble;
                foreach (var p in waiting)
                {
                    if (p.Actor != owner || p.LastCreated == id || now >= p.Expires) continue;
                    p.LastCreated = id;
                    p.Expires = now + IdleTimeout;
                }
                if (support == null || support.Length != 2 || support[0] <= 0 || support[0] == id ||
                    support[1] == owner || !Active(support[1]) || !SceneSender.Loose(item) ||
                    Ready(world, support[0])) return;
                var body = item.GetComponent<Rigidbody>();
                if (!Idle(body)) return;
                foreach (var p in waiting)
                    if (p.Item == item) return;
                waiting.Add(new Pending { Item = item, Body = body, Support = support[0], Actor = support[1],
                    Position = body.position, Expires = now + IdleTimeout });
                body.Sleep();
            }
            catch (Exception ex)
            {
                Clear();
                Debug.LogWarning("[FoyCoop] Support waiting disabled after " + ex.GetType().Name);
            }
        }

        bool Active(int actor) => room.Players.TryGetValue(actor, out var player) && !player.IsInactive;

        static bool Ready(NetworkObjectManager world, int id)
        {
            if (!world.NetworkObjects.TryGetValue(id, out var support) || support == null) return false;
            var building = support.GetComponent<BuildingComponent>();
            return building == null || building.BuildingStatus == BuildingStatus.Online;
        }

        static bool Idle(Rigidbody body) => body != null && !body.isKinematic && body.useGravity &&
            body.velocity == Vector3.zero && body.angularVelocity == Vector3.zero;

        public void Clear()
        {
            closed = true;
            Update();
        }

        public void Update()
        {
            if (waiting.Count == 0) return;
            var world = NetworkObjectManager.Instance;
            double now = Time.realtimeSinceStartupAsDouble;
            for (int i = waiting.Count - 1; i >= 0; --i)
            {
                var p = waiting[i];
                if (!closed && world != null && now < p.Expires && Active(p.Actor) &&
                    SceneSender.Loose(p.Item) && Active(p.Item.OwnerId) &&
                    world.NetworkObjects.TryGetValue(p.Item.NetworkId, out var item) && item == p.Item && Idle(p.Body) &&
                    p.Body.position == p.Position && !Ready(world, p.Support))
                {
                    if (!p.Body.IsSleeping()) p.Body.Sleep();
                    continue;
                }
                Release(i);
            }
        }

        void Resolve(int id, int actor)
        {
            for (int i = waiting.Count - 1; i >= 0; --i)
                if (waiting[i].Support == id && waiting[i].Actor == actor) Release(i);
        }

        void Release(int index)
        {
            var body = waiting[index].Body;
            waiting.RemoveAt(index);
            if (body != null && !body.isKinematic && body.IsSleeping()) body.WakeUp();
        }
    }
}
