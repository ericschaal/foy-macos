using System;
using System.Collections.Generic;
using Photon.Client;
using Photon.Realtime;

// Bench only. Both clients know the exact seven events from Building.Attach.
sealed class Snapshot
{
    const byte Applied = 58;
    const int Group = 3, Stride = 2 * Group, Window = 48;
    readonly Peer client;
    readonly int count;
    readonly object[] fields = new object[World.Order.Length * Group];
    readonly Queue<long> messages = new();
    int index, sent, scheduled, confirmed, received;
    long due;
    public int Peak { get; private set; }
    public int PeakSends { get; private set; }

    public Snapshot(Peer client, int count) => (this.client, this.count) = (client, count);

    public bool Capture(ref byte code, ref object payload, RaiseEventArgs args, SendOptions options)
    {
        int field = index % World.Order.Length;
        if (field == 0 && code != 1) return false;
        if (code != World.Order[field] || !options.Reliability || options.Channel != 0 || options.Encrypt ||
            args.TargetActors is not [2] || payload is not object[] data || data.Length == 0 ||
            data[0] is not int id || field != 0 && (int)((object[])fields[index - field])[0] != id)
            throw new Exception("incompatible initial sync");
        fields[index++] = data.Clone();
        if (index < Math.Min(Group, count - sent) * World.Order.Length) return true;
        payload = index == fields.Length ? fields : fields[..index];
        sent += index / World.Order.Length;
        index = 0;
        Peak = Math.Max(Peak, sent - confirmed);
        code = 1;
        return false;
    }

    public void Sent()
    {
        long now = Environment.TickCount64;
        while (messages.Count > 0 && messages.Peek() <= now - 1000) messages.Dequeue();
        messages.Enqueue(now);
        PeakSends = Math.Max(PeakSends, messages.Count);
    }

    public void Check(bool host)
    {
        if (host ? sent != count || index != 0 || confirmed != count / Stride * Stride || Peak > Window
                 : received != count)
            throw new Exception("incomplete or over-budget snapshot stream");
    }

    public void Advance(Action tick)
    {
        if (index % World.Order.Length != 0) throw new Exception("incomplete building snapshot");
        if (sent == scheduled) return;
        scheduled = sent;
        var peer = client.RealtimePeer;
        // Target 200 buildings/s, with no accumulated credit after a stall.
        do tick();
        while (Environment.TickCount64 < due || sent - confirmed >= Window || peer.QueuedOutgoingCommands > 0 ||
               peer.Stats.UdpReliableCommandsInFlight >= Window);
        due = Math.Max(due + 5 * Group, Environment.TickCount64);
    }

    public bool Receive(EventData e, World world, bool inPump)
    {
        if (e.Code == Applied)
        {
            if (e.Sender != 2 || e.CustomData is not int n || n != confirmed + Stride || n > sent)
                throw new Exception("invalid snapshot receipt");
            confirmed = n;
            return true;
        }
        if (e.Code != 1) return false;
        int nPieces = Math.Min(Group, count - received);
        if (e.Sender != 1 || nPieces <= 0 || e.CustomData is not object[] batch || batch.Length != World.Order.Length * nPieces)
            throw new Exception("invalid building snapshot");
        for (int i = 0; i < batch.Length; i++)
        {
            var next = new EventData { Code = World.Order[i % World.Order.Length] };
            next.Parameters.Add(next.SenderKey, e.Sender);
            next.Parameters.Add(next.CustomDataKey, batch[i]);
            world.Receive(next, inPump && i == 0);
        }
        received += nPieces;
        if (received % Stride == 0)
            client.OpRaiseEvent(Applied, received, new RaiseEventArgs { TargetActors = new[] { 1 } }, SendOptions.SendReliable);
        return true;
    }
}
