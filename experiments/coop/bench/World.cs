using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;
using System.Text.Json;
using PhoGa;
using Photon.Client;
using Photon.Realtime;
using UnityEngine;

sealed class World
{
    internal static readonly byte[] Order = { 1, 22, 23, 24, 26, 28, 31 };
    readonly int count;
    readonly bool adaptive;
    int totalWaits;
    int extraBuildings;
    readonly object[] snapshot;
    Removals scene;
    readonly int[] waits;
    readonly List<(byte code, object[] data)> events = new();
    readonly HashSet<int> ids = new();
    readonly List<int> movements = new();
    readonly List<long> motionTimes = new();
    Motion motor;
    readonly List<long> stamps = new();
    Building current;
    int motionSent;
    float lastDistance = -1;
    public bool Complete { get; private set; }
    public bool Creating => ids.Count > 0 && ids.Count < count;
    public bool SnapshotReceived => scene.Received;

    public World(bool host, int pieces, int rows, bool adaptive)
    {
        count = pieces;
        this.adaptive = adaptive;
        if (host)
        {
            snapshot = rows == 0 ? null : Pacing.Removals(rows);
            if (adaptive) return;
            waits = count == 0 ? Array.Empty<int>() : Pacing.Waits(count, (code, data) => events.Add((code, data)));
            totalWaits = waits.Sum();
            if (events.Count != Order.Length * count) throw new Exception("incomplete host stream");
        }
        else if (rows > 0) scene = new Removals(rows);
    }

    static RaiseEventArgs Guests(Peer client) => new RaiseEventArgs {
        TargetActors = client.CurrentRoom.Players.Keys.Where(a => a != client.LocalPlayer.ActorNumber).ToArray()
    };

    public void SendSnapshot(Peer client)
    {
        client.OpRaiseEvent(153, snapshot, Guests(client), NetworkConstants.ReliableSequencedSendOptions);
    }

    public void Reload(int rows)
    {
        scene.Unload();
        scene = new Removals(rows);
    }

    public void Send(Peer client, Action tick)
    {
        var others = Guests(client);
        void Send(byte code, object data, SendOptions options)
        {
            client.OpRaiseEvent(code, data, others, options);
        }
        client.Observe = code => {
            if (Order.Contains(code)) stamps.Add(Environment.TickCount64);
        };
        var reliable = NetworkConstants.ReliableSequencedSendOptions;
        if (snapshot != null) SendSnapshot(client);
        var timer = Stopwatch.StartNew();
        int due = 0, index = 0;
        void Move()
        {
            if (timer.ElapsedMilliseconds >= motionSent * 200)
            {
                motionTimes.Add(Environment.TickCount64);
                Send(5, Motion.Sample(motionSent++), NetworkConstants.UnreliableUnsequencedSendOptions);
            }
        }
        if (adaptive)
        {
            totalWaits = Pacing.SendLive(client, count, () => { Move(); tick(); });
        }
        // Fixed replay uses the same coroutine output without changing pace in response to RTT.
        else while (index < count || (count == 0 && timer.ElapsedMilliseconds < 2000))
        {
            Move();
            if (index < count && timer.ElapsedMilliseconds >= due)
            {
                for (int j = 0; j < Order.Length; j++)
                {
                    var item = events[index * Order.Length + j];
                    Send(item.code, item.data, reliable);
                }
                due += waits[index++] * 13;
            }
            tick();
        }
        Send(56, motionSent, reliable);
    }

    public void Receive(EventData evt, bool inPump)
    {
        if (evt.Code > 202) return;
        if (evt.Sender != 1) throw new Exception("unexpected sender " + evt.Sender);
        if (evt.Code == 153 && scene != null && !Complete && stamps.Count == 0)
        {
            scene.Receive(evt);
            return;
        }
        if (evt.Code == 5)
        {
            motionTimes.Add(Environment.TickCount64);
            motor ??= new Motion();
            movements.Add(motor.Receive(evt));
            return;
        }
        if (Complete || (scene != null && !scene.Received)) throw new Exception("world ordering");
        if (evt.Code == 56)
        {
            if (stamps.Count != count * Order.Length || ids.Count != count) throw new Exception("missing update");
            motionSent = (int)evt.CustomData;
            Complete = true;
            return;
        }
        if (evt.Code != Order[stamps.Count % Order.Length])
            throw new Exception($"unexpected event {evt.Code} at {stamps.Count}");
        if (inPump) extraBuildings++;
        stamps.Add(Environment.TickCount64);
        if (evt.Code == 1)
        {
            var create = (object[])evt.CustomData;
            int id = (int)create[0];
            float distance = ((Vector3)create[3]).x;
            if (!ids.Add(id) || id < 10000 || id >= 10000 + count || (int)create[1] != 1
                || distance <= lastDistance) throw new Exception("unexpected create");
            lastDistance = distance;
            current = new Building(id);
        }
        else current.Receive(evt);
    }

    public void Report()
    {
        if (movements.Any(id => id < 0 || id >= motionSent) || movements.Distinct().Count() != movements.Count)
            throw new Exception("invalid or duplicate movement ID");
        // Compare host and guest uptime on the same Mac. No timestamps enter the building payloads.
        Console.WriteLine("WORLD " + JsonSerializer.Serialize(new {
            stamps, extraBuildings, motionSent, motionTimes, movements, waits = totalWaits, scans = scene?.Scans,
            pongs = Pacing.Replies, lastRttMs = Pacing.LastRttMs
        }));
    }
}
