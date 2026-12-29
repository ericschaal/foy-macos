using System;
using Model.Entities;
using PhoGa;
using Photon.Client;
using Photon.Realtime;
using UnityEngine;

namespace FoyCoop
{
    // PhotonEventManager sends through OpRaiseEvent. Keep the game's connected client
    // and its incoming callbacks intact. Only decorate sends while in the same room.
    sealed class SceneSender : RealtimeClient
    {
        readonly RealtimeClient client;
        readonly PhotonEventManager events;
        readonly PendingSupports pending;
        SceneStream stream;
        JoinPacing pacing = new();
        bool disabled;
        public double CatchUpUntil { get; private set; }

        SceneSender(RealtimeClient client, PhotonEventManager events)
        {
            this.client = client;
            this.events = events;
            CurrentRoom = client.CurrentRoom;
            State = client.State;
            events.Initialize(this);
            client.EventReceived += Observe;
            pending = new PendingSupports(CurrentRoom);
            client.AddCallbackTarget(pending);
            if (Environment.GetEnvironmentVariable("FOY_FAST_JOIN") != "0")
                stream = new SceneStream(client);
        }

        public static SceneSender Bind(SceneSender current, RealtimeClient client)
        {
            var events = PhotonEventManager.Instance;
            bool active = client != null && client.InRoom && events != null && events.isActiveAndEnabled;
            if (current != null)
            {
                if (active && current.events == events && current.client == client &&
                    current.CurrentRoom == client.CurrentRoom)
                {
                    current.pending.Update();
                    try { current.stream?.Tick(); }
                    catch (Exception e) { current.DisableStream(e); }
                    return current;
                }
                current.client.EventReceived -= current.Observe;
                current.stream?.Close();
                current.client.RemoveCallbackTarget(current.pending);
                current.pending.Clear();
                if (current.events != null && current.events.isActiveAndEnabled &&
                    (client == null || current.client == client))
                    current.events.Initialize(current.client);
                else
                    current.client.RemoveCallbackTarget(current.events);
            }
            return active ? new SceneSender(client, events) : null;
        }

        public void Drained(double now)
        {
            CatchUpUntil = 0;
            pacing?.Drained(now);
        }

        void DisablePacing(Exception e)
        {
            pacing = null;
            Debug.LogWarning("[FoyCoop] Pacing recovery disabled after " + e.GetType().Name);
        }

        void DisableStream(Exception ex)
        {
            var old = stream;
            stream = null;
            Debug.LogWarning("[FoyCoop] Fast join disabled after " + ex.GetType().Name);
            old?.Close();
        }

        void Observe(EventData e)
        {
            if (client.CurrentRoom != CurrentRoom) return;
            if (e.Code != NetworkEventIds.JoinSyncPingResponseEvent)
            {
                if (e.Code is NetworkEventIds.SpawnPlayerFromEvent or NetworkEventIds.AskForObjectsOnScene or
                    SceneStream.Control or SceneStream.Batch)
                {
                    try { stream?.Receive(e); }
                    catch (Exception ex) { DisableStream(ex); }
                }
                return;
            }
            try { pacing?.Reply(e.Sender, e.CustomData); }
            catch (Exception ex) { DisablePacing(ex); }
        }

        public override bool OpRaiseEvent(byte code, object data, RaiseEventArgs args, SendOptions options)
        {
            // The game can leave the room before the next LateUpdate removes this sender.
            if (!client.InRoom) return false;
            if (pacing != null && (code == NetworkEventIds.JoinSyncPingRequestEvent ||
                code == NetworkEventIds.JoinSyncPingResponseEvent) && client.CurrentRoom == CurrentRoom &&
                args.TargetActors?.Length == 1 && data is object[] probe)
            {
                try { data = pacing.Send(code, args.TargetActors[0], probe, client.RealtimePeer); }
                catch (Exception ex) { DisablePacing(ex); }
            }
            if (!disabled && (code == NetworkEventIds.CreateObjectEvent || code == NetworkEventIds.InitSceneObjectEvent) &&
                args.TargetActors?.Length == 1 && args.Receivers == ReceiverGroup.All &&
                client.CurrentRoom == CurrentRoom && data is object[] fields && fields.Length > 0 && fields[0] is int id)
            {
                try { data = SendSupport(id, fields); }
                catch (Exception e)
                {
                    disabled = true;
                    Debug.LogWarning("[FoyCoop] Support ordering disabled after " + e.GetType().Name);
                }
            }
            if (stream != null && client.CurrentRoom == CurrentRoom)
            {
                try { if (stream.Send(code, ref data, args, options)) return true; }
                catch (Exception e) { DisableStream(e); }
            }
            bool sent = client.OpRaiseEvent(code, data, args, options);
            // Match the game's one-second request cooldown. Forwarded asks are for another player.
            if (sent && code == NetworkEventIds.AskToBeOwner && client.CurrentRoom == CurrentRoom &&
                data is object[] ask && ask.Length >= 2 && ask[1] is int actor && actor == client.LocalPlayer.ActorNumber)
                CatchUpUntil = Time.realtimeSinceStartupAsDouble + 1;
            return sent;
        }

        object[] SendSupport(int id, object[] fields)
        {
            var world = NetworkObjectManager.Instance;
            if (world == null || !world.NetworkObjects.TryGetValue(id, out var item) ||
                !Loose(item) || !item.IsOwner) return fields;

            // The game's flush removes a pending object from every queue before looking up its requester.
            foreach (int actor in CurrentRoom.Players.Keys)
                if (actor != client.LocalPlayer.ActorNumber &&
                    (!world.NetworkObjects.TryGetValue(actor, out var avatar) || avatar == null)) return fields;

            var support = SendUnderneath(item);
            if (support == null || !CurrentRoom.Players.ContainsKey(support.OwnerId)) return fields;
            // The other owner's queue runs independently. Carry the dependency with the create.
            Array.Resize(ref fields, fields.Length + 1);
            fields[fields.Length - 1] = new int[] { support.NetworkId, support.OwnerId };
            return fields;
        }

        internal static bool Loose(SyncedObject item) => item != null && !item.isChild &&
            (item.OwnerHolder == null || item.OwnerHolder == item) && item.GetComponent<InventoryItemComponent>() != null;

        static bool Resting(Rigidbody body) =>
            body != null && !body.isKinematic && body.useGravity && body.IsSleeping();

        static SyncedObject Support(Collider other, float below)
        {
            var lower = other.attachedRigidbody;
            if (lower != null && !lower.isKinematic)
            {
                // A flush sends through this same path. Strictly descending centres prevent cycles in piles.
                if (!Resting(lower) || !(lower.worldCenterOfMass.y < below)) return null;
                var item = lower.GetComponent<SyncedObject>();
                return Loose(item) ? item : null;
            }
            var building = other.GetComponentInParent<BuildingComponent>();
            return building != null && building.BuildingStatus == BuildingStatus.Online
                ? building.GetComponent<SyncedObject>() : null;
        }

        static SyncedObject SendUnderneath(SyncedObject item)
        {
            var body = item.GetComponent<Rigidbody>();
            if (!Resting(body)) return null;
            SyncedObject remote = null;
            bool local = false;

            foreach (var collider in item.GetComponentsInChildren<Collider>())
            {
                if (!collider.enabled || collider.isTrigger || collider.attachedRigidbody != body) continue;
                var bounds = collider.bounds;
                var center = bounds.center;
                var extents = bounds.extents;
                center.y = bounds.min.y;
                extents.y = collider.contactOffset + Physics.defaultContactOffset;
                float below = Mathf.Min(center.y, body.worldCenterOfMass.y);
                foreach (var other in Physics.OverlapBox(center, extents, Quaternion.identity,
                    Physics.AllLayers, QueryTriggerInteraction.Ignore))
                {
                    var support = Support(other, below);
                    if (support == null || support.isChild) continue;
                    if (support.IsOwner)
                    {
                        NetworkSceneManager.CheckIfNeedToSendAndSync(support.NetworkId);
                        local = true;
                    }
                    else remote = support;
                }
            }
            return local ? null : remote;
        }
    }
}
