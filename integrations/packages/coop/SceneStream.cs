using System;
using System.Collections.Generic;
using PhoGa;
using Photon.Client;
using Photon.Realtime;
using UnityEngine;
using static PhoGa.NetworkEventIds;

namespace FoyCoop
{
    // One instance per room. The host offers a version and a fresh ticket on the joining
    // player's own spawn. A stock guest ignores the suffix and still sends event 11.
    sealed class SceneStream
    {
        const int Version = 0x464F5902;
        public const byte Control = 195, Batch = 196;
        const int Window = 16;
        const double Budget = .001;
        static int nextTicket;

        sealed class Transfer
        {
            public Player Peer;
            public int Ticket, Sent, Confirmed;
            public double Progress;
            public SceneQueue Queue;
            public readonly RaiseEventArgs Target;
            public readonly ScenePacket Packet = new();
            public int Actor => Peer.ActorNumber;

            public Transfer(Player peer, int ticket)
            {
                Peer = peer;
                Ticket = ticket;
                Target = new RaiseEventArgs { TargetActors = new[] { Actor } };
            }
        }

        readonly RealtimeClient client;
        readonly Room room;
        readonly List<Transfer> guests = new();
        readonly Queue<double> traffic = new();
        Transfer sending, host;
        int cursor;
        bool requested;

        public SceneStream(RealtimeClient client)
        {
            this.client = client;
            room = client.CurrentRoom;
        }

        bool Current(Player peer) => client.InRoom && client.CurrentRoom == room && !peer.IsInactive &&
            room.Players.TryGetValue(peer.ActorNumber, out var current) && ReferenceEquals(current, peer);

        bool Signal(Transfer transfer, int step) => client.OpRaiseEvent(Control,
            new int[] { Version, transfer.Ticket, step }, transfer.Target, SendOptions.SendReliable);

        public bool Send(byte code, ref object data, RaiseEventArgs args, SendOptions options)
        {
            bool targeted = args.TargetActors?.Length == 1 && args.Receivers == ReceiverGroup.All &&
                options.Reliability && options.Channel == 0 && !options.Encrypt;
            int actor = targeted ? args.TargetActors[0] : 0;
            if (sending != null)
            {
                if (actor == sending.Actor && data is object[] fields && sending.Sent - sending.Confirmed < Window &&
                    sending.Packet.Add(code, fields, client.LocalPlayer.ActorNumber)) return true;
                // A live grant, a child or an unsupported component must never overtake a buffered create.
                Flush();
                traffic.Enqueue(Time.realtimeSinceStartupAsDouble);
                return false;
            }
            if (actor <= 0 || actor == client.LocalPlayer.ActorNumber) return false;
            if (code == SpawnPlayerFromEvent && data is object[] spawn && spawn.Length == 6 &&
                spawn[0] is int id && id == actor && spawn[1] is int owner && owner == actor &&
                PhotonNetworkHelper.IsHost && room.Players.TryGetValue(actor, out var player) &&
                !player.IsInactive && SceneQueue.Available)
            {
                var transfer = guests.Find(t => t.Actor == actor);
                if (transfer == null || !Current(transfer.Peer))
                {
                    if (transfer != null) Cancel(transfer);
                    if (nextTicket == int.MaxValue) nextTicket = 0;
                    transfer = new Transfer(player, ++nextTicket);
                    guests.Add(transfer);
                }
                Array.Resize(ref spawn, 7);
                spawn[6] = new int[] { Version, transfer.Ticket };
                data = spawn;
            }
            if (code != AskForObjectsOnScene || !(data is int local) || local != client.LocalPlayer.ActorNumber ||
                host == null || actor != host.Actor || !Current(host.Peer) || actor != PhotonNetworkHelper.HostActorId)
                return false;
            if (requested) return true;
            requested = Signal(host, 0);
            if (!requested) host = null;
            return requested;
        }

        void Cancel(Transfer flow)
        {
            flow.Queue?.Cancel();
            guests.Remove(flow);
        }

        public void Receive(EventData e)
        {
            int actor = e.Sender;
            if (actor <= 0 || !room.Players.TryGetValue(actor, out var peer) || peer.IsLocal || peer.IsInactive) return;
            if (e.Code == AskForObjectsOnScene)
            {
                if (e.CustomData is int requester && requester == actor &&
                    guests.Find(t => t.Actor == actor) is Transfer native) Cancel(native);
                return;
            }
            if (e.Code == SpawnPlayerFromEvent && actor == PhotonNetworkHelper.HostActorId &&
                e.CustomData is object[] fields && fields.Length >= 6 &&
                fields[0] is int id && fields[1] is int owner && id == client.LocalPlayer.ActorNumber && owner == id)
            {
                if (fields.Length != 7 || !(fields[6] is int[] offer) || offer.Length != 2 ||
                    offer[0] != Version || offer[1] <= 0) host = null;
                else if (host?.Ticket == offer[1] && Current(host.Peer)) return;
                else host = new Transfer(peer, offer[1]);
                requested = false;
                return;
            }
            if (e.Code == Batch)
            {
                if (requested && host != null && actor == host.Actor && actor == PhotonNetworkHelper.HostActorId &&
                    Current(host.Peer) && e.CustomData is object[] envelope &&
                    host.Packet.Valid(envelope, actor, host.Ticket, host.Confirmed + 1))
                    Apply(host, (byte[])envelope[2], (object[])envelope[3]);
                return;
            }
            if (e.Code != Control || !(e.CustomData is int[] message) || message.Length != 3 ||
                message[0] != Version) return;
            int step = message[2];
            if (step == -1 && host != null && actor == host.Actor && message[1] == host.Ticket)
            {
                requested = false;
                host = null;
                return;
            }
            if (!PhotonNetworkHelper.IsHost) return;
            var flow = guests.Find(t => t.Actor == actor && t.Ticket == message[1]);
            if (flow == null || !Current(flow.Peer)) return;
            if (step == 0 && flow.Queue == null && SpawnedPlayersRegistry.IsSpawned(actor))
            {
                flow.Queue = new SceneQueue(actor, client.LocalPlayer.ActorNumber);
                NetworkSceneManager.SendDeletedSceneIdsSnapshot(actor);
            }
            else if (step == flow.Confirmed + 2 && step <= flow.Sent)
            {
                flow.Confirmed = step;
                flow.Progress = Time.realtimeSinceStartupAsDouble;
            }
        }

        void Apply(Transfer source, byte[] codes, object[] rows)
        {
            for (int i = 0; i < codes.Length; i++)
            {
                if (!Current(source.Peer) || source != host) return;
                var item = new EventData { Code = codes[i] };
                item.Parameters.Add(item.SenderKey, source.Actor);
                item.Parameters.Add(item.CustomDataKey, rows[i]);
                client.OnEvent(item);
            }
            // Return credit only after all the normal game and support callbacks have run.
            if (++source.Confirmed % 2 == 0 && Current(source.Peer)) Signal(source, source.Confirmed);
        }

        void Flush()
        {
            var flow = sending;
            if (flow.Packet.Count == 0 || !Current(flow.Peer)) return;
            var data = flow.Packet.Pack(flow.Ticket, flow.Sent + 1);
            bool accepted = client.OpRaiseEvent(Batch, data, flow.Target, SendOptions.SendReliable);
            flow.Packet.Clear(accepted);
            if (accepted)
            {
                flow.Sent++;
                double now = Time.realtimeSinceStartupAsDouble;
                if (flow.Sent - flow.Confirmed == 2) flow.Progress = now;
                traffic.Enqueue(now);
                return;
            }
            var codes = (byte[])data[2];
            var rows = (object[])data[3];
            for (int i = 0; i < codes.Length; i++)
                client.OpRaiseEvent(codes[i], rows[i], flow.Target, SendOptions.SendReliable);
        }

        public void Tick()
        {
            if (host != null && !Current(host.Peer))
            {
                host = null;
                requested = false;
            }
            if (guests.Count == 0) return;
            double now = Time.realtimeSinceStartupAsDouble;
            while (traffic.Count != 0 && traffic.Peek() + 1 <= now) traffic.Dequeue();
            var peer = client.RealtimePeer;
            for (int i = guests.Count; i > 0; i--)
            {
                if (cursor >= guests.Count) cursor = 0;
                var flow = guests[cursor++];
                if (!Current(flow.Peer) || !PhotonNetworkHelper.IsHost || flow.Queue?.Active == false)
                {
                    flow.Queue?.Cancel();
                    guests.RemoveAt(--cursor);
                    continue;
                }
                if (flow.Queue == null) continue;
                if (flow.Sent - flow.Confirmed >= 2 && now - flow.Progress > 10)
                {
                    flow.Queue.Resume();
                    Signal(flow, -1);
                    guests.RemoveAt(--cursor);
                    continue;
                }
                if (flow.Sent - flow.Confirmed >= Window || traffic.Count >= 100 ||
                    peer.QueuedOutgoingCommands > 3 || peer.Stats.UdpReliableCommandsInFlight >= 48) continue;
                Advance(flow, now);
                break;
            }
        }

        void Advance(Transfer flow, double start)
        {
            // This getter also services the game's ping exchange, including the samples
            // needed if we have to hand the outstanding scene back to the native sender.
            ReliableQueueDelayManager.GetWaitMultiplierForTarget(flow.Actor);
            int sent = flow.Sent;
            sending = flow;
            bool more = true;
            try
            {
                for (int i = 0; i < 64; i++)
                {
                    more = flow.Queue.Step();
                    if (!more || flow.Packet.Full || flow.Sent != sent || traffic.Count >= 100 ||
                        Time.realtimeSinceStartupAsDouble - start >= Budget) break;
                }
            }
            finally
            {
                Flush();
                sending = null;
            }
            if (!more)
            {
                Signal(flow, -1);
                guests.RemoveAt(--cursor);
            }
        }

        public void Close()
        {
            foreach (var flow in guests)
            {
                if (flow.Queue == null) continue;
                if (Current(flow.Peer))
                {
                    flow.Queue.Resume();
                    Signal(flow, -1);
                }
                else flow.Queue.Cancel();
            }
            guests.Clear();
            host = null;
        }
    }
}
