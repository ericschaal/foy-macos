// Each peer has a separate process, event dispatcher, room cache and Unity stand-in.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Text.Json;
using System.Threading;
using PhoGa;
using Photon.Client;
using Photon.Realtime;
using Table = Photon.Client.PhotonHashtable;

try
{
    if (args[0] == "logic")
    {
        switch (args[1])
        {
            case "pacing": Pacing.Check(); SceneChecks.Run(); break;
            case "building": Building.Check(); break;
            case "motion": Motion.Check(); break;
            case "ownership": Ownership.Check(); break;
            case "inventory": Inventory.Check(); break;
            case "removals": Removals.Check(220); Removals.Check(2000); break;
            default: throw new ArgumentException("unknown check");
        }
        return;
    }

    bool host = args[0] == "host";
    bool patched = bool.Parse(args[1]);
    int players = int.Parse(args[2]), fps = int.Parse(args[3]);
    bool transfer = args[4] == "ownership";
    bool inventory = args[4] == "inventory";
    bool stalled = args[4] == "stalled";
    bool probe = stalled || args[4] is "joining" or "restore";
    bool snapshot = args[8] == "packed";
    bool adaptive = args[4] == "adaptive" || probe;
    Ownership.Joining joining = null;
    bool rejoin = args[4] == "rejoin";
    int newActor = 0;
    int pieces = int.Parse(args[5]), rows = int.Parse(args[6]);
    int timeout = int.Parse(args[7]);
    var replay = transfer || inventory ? null : new World(host, pieces, rows, adaptive);
    var client = new Peer { NickName = host && probe ? Ownership.Joining.HostName : args[0] };
    if (snapshot) client.Stream = new Snapshot(client, pieces);
    var lobby = new TypedLobby("defaultLobby", LobbyType.Default);
    var clock = Stopwatch.StartNew();
    var receipts = new HashSet<int>();
    var costs = new List<double>();
    var extra = 0;
    var peak = 0;
    var peakOut = 0;
    double period = host ? 6.5 : 1000.0 / fps;
    double next = 0;
    bool track = false, inPump = false;
    Action receive = null;
    FoyCoop.ReceivePump pump = null;

    void Require(bool ok, string step)
    {
        if (!ok) throw new Exception($"{client.NickName}: {step} ({client.State}, {client.DisconnectedCause})");
    }

    void Tick()
    {
        double start = clock.Elapsed.TotalMilliseconds;
        var peer = client.RealtimePeer;
        if (track) joining?.Frame(replay);
        if (track) peak = Math.Max(peak, peer.QueuedIncomingCommands);
        // Let the first building arrive, then hold gameplay callbacks while Photon still sends ACKs.
        if (!(track && stalled && joining.WaitingForSpawn && replay.Creating))
            client.DispatchIncomingCommands();
        client.SendOutgoingCommands();
        if (receive != null)
        {
            inPump = true;
            receive();
            inPump = false;
            Require(pump.enabled, "receive pump disabled");
        }
        double now = clock.Elapsed.TotalMilliseconds;
        if (track)
        {
            Require(client.InRoom, "left during workload");
            costs.Add(now - start);
            peakOut = Math.Max(peakOut, peer.QueuedOutgoingCommands);
        }
        if (next == 0 || next < now - period) next = now;
        next += period;
        int delay = (int)(next - now);
        if (delay > 0) Thread.Sleep(delay);
    }

    void Until(string step, Func<bool> done, int seconds = 15)
    {
        long end = clock.ElapsedMilliseconds + 1000L * seconds;
        while (!done())
        {
            Require(client.State != ClientState.Disconnected && clock.ElapsedMilliseconds < end, step);
            Tick();
        }
    }

    try
    {
        var settings = new AppSettings {
            Server = "127.0.0.1", FixedRegion = "eu", AppIdRealtime = "00000000-0000-4000-8000-000000000001",
            AppVersion = "master_1861", Protocol = ConnectionProtocol.Udp, EnableProtocolFallback = false
        };
        CustomTypesProject.Register();
        typeof(RealtimeClient).Assembly.GetType("Photon.Realtime.CustomTypesUnity", true)
            .GetMethod("Register", BindingFlags.Static | BindingFlags.Public | BindingFlags.NonPublic)
            .Invoke(null, null);
        client.AddCallbackTarget(client);
        client.EventReceived += e => {
            if (track && inPump) extra++;
            if (rejoin && host && e.Code == 55) newActor = e.Sender;
            if (joining != null && e.Code is 6 or 7 or 8)
            {
                joining.Receive(e);
                return;
            }
            if (adaptive && e.Code is 164 or 165) return;
            if (snapshot && client.Stream.Receive(e, replay, inPump)) return;
            if (e.Code == 57 && host) Require(receipts.Add(e.Sender), "duplicate receipt");
            if (!host && replay != null) replay.Receive(e, inPump);
        };
        Require(client.SerializationProtocol == SerializationProtocol.GpBinaryV18, "serialization");
        Require(client.ConnectUsingSettings(settings), "connection");
        Until("master", () => client.State == ClientState.ConnectedToMasterServer);
        Require(client.OpJoinLobby(lobby), "join lobby");
        Until("lobby", () => client.State == ClientState.JoinedLobby);
        if (host)
        {
            Require(client.OpCreateRoom(new EnterRoomArgs {
                RoomName = "foy-test-ABCD23", Lobby = lobby, RoomOptions = new RoomOptions {
                    IsVisible = true, IsOpen = true, MaxPlayers = CoopGame.MaxPlayersPerRoom,
                    CustomRoomProperties = new Table {
                        {"pub",false}, {"cpg",false}, {"rc","ABCD23"}, {"hn",client.NickName},
                        {"hirm",true}, {"cs","TestScene"}, {"wmd",1}, {"haid",1}, {"hir",true}
                    },
                    CustomRoomPropertiesForLobby = new[] { "pub", "cpg", "rc", "hn", "hirm" }
                }
            }), "create room");
            Until("host join", () => client.InRoom);
        }
        else
        {
            RoomInfo info = null;
            Until("game code lookup", () => RoomListHelper.TryGetRoomByCode(" abcd23 ", out info));
            Require(info.IsOpen && info.MaxPlayers == 4 && Equals(info.CustomProperties["pub"], false)
                && Equals(info.CustomProperties["hirm"], true), "metadata");
            Require(client.OpJoinRoom(new EnterRoomArgs { RoomName = info.Name }), "guest join");
            Until("guest join", () => client.InRoom);
        }
        Console.WriteLine("JOINED");
        Until("roster", () => client.CurrentRoom.PlayerCount == players);
        Require(Equals(client.CurrentRoom.CustomProperties["haid"], client.CurrentRoom.MasterClientId)
            && client.LocalPlayer.IsMasterClient == host, "unexpected host");
        var manager = new PhotonNetworkManager();
        typeof(PhotonNetworkManager).GetProperty("Instance").SetValue(null, manager);
        typeof(PhotonNetworkManager).GetProperty("Client").SetValue(manager, client);
        foreach (int id in client.CurrentRoom.Players.Keys) SpawnedPlayersRegistry.AddSpawnedPlayer(id);
        if (adaptive) Pacing.AttachLive(client);
        if (patched)
        {
            var loader = new Common.Islander.LoadManager();
            typeof(Common.Islander.LoadManager).GetField("_instance", BindingFlags.Static | BindingFlags.NonPublic)
                .SetValue(null, loader);
            Require(Common.Islander.LoadManager.Instance == loader && !loader.IsTransitionInProgress, "loader");
            (pump, receive) = FixtureClient.StartPump();
        }

        // The parent enables faults only once the game server has all participants.
        Console.WriteLine("ARMED");
        Require(Console.ReadLine() == "START", "missing start");
        if (rejoin)
        {
            // Drop the guest's connection after a snapshot, then make a fresh connection.
            int first = client.CurrentRoom.Players.Keys.Single(id => id != 1);
            if (host)
            {
                replay.SendSnapshot(client);
                Until("first guest departure", () => client.CurrentRoom.PlayerCount == 1, 30);
                Console.WriteLine("DEPARTED");
                Until("second guest", () => newActor != 0, 30);
            }
            else
            {
                Until("first snapshot", () => replay.SnapshotReceived);
                var name = client.CurrentRoom.Name;
                SpawnedPlayersRegistry.Clear();
                client.Disconnect();
                Until("intentional disconnect", () => client.State == ClientState.Disconnected);
                Require(client.DisconnectedCause == DisconnectCause.DisconnectByClientLogic, "unexpected disconnect");
                Console.WriteLine("DEPARTED");
                Require(Console.ReadLine() == "REJOIN", "room still occupied");
                replay.Reload(rows);
                Require(client.ConnectUsingSettings(settings), "reconnect");
                Until("new connection", () => client.State == ClientState.ConnectedToMasterServer);
                Require(client.OpJoinRoom(new EnterRoomArgs { RoomName = name }), "rejoin");
                Until("rejoined", () => client.InRoom && client.CurrentRoom.PlayerCount == 2
                    && !client.CurrentRoom.Players.ContainsKey(first), 30);
                newActor = client.LocalPlayer.ActorNumber;
                client.OpRaiseEvent(55, 1, new RaiseEventArgs { Receivers = ReceiverGroup.MasterClient },
                    NetworkConstants.ReliableSequencedSendOptions);
            }
            Require(newActor != first && !client.CurrentRoom.Players.ContainsKey(first)
                && client.CurrentRoom.Players.ContainsKey(newActor), "stale actor on rejoin");
            SpawnedPlayersRegistry.Clear();
            foreach (int id in client.CurrentRoom.Players.Keys) SpawnedPlayersRegistry.AddSpawnedPlayer(id);
        }
        var stats = client.RealtimePeer.Stats;
        var before = stats.ToSnapshot();
        if (probe) joining = new Ownership.Joining(client, stalled || args[4] == "restore");
        track = true;
        if (transfer) Ownership.Wire(client, Tick);
        else if (inventory) Inventory.Wire(client, Tick);
        else if (host) replay.Send(client, Tick);
        else
        {
            Until("ordered reliable stream", () => replay.Complete, timeout);
            // The last unreliable movement can legitimately trail the reliable end marker.
            long until = clock.ElapsedMilliseconds + 750;
            Until("drain", () => clock.ElapsedMilliseconds >= until);
            if (joining != null)
            {
                joining.AfterDrain();
                Until("both items usable", () => joining.Done);
            }
        }
        if (host) Until("receipts", () => receipts.Count == players - 1 && (joining == null || joining.Done), timeout);
        else
        {
            Require(client.OpRaiseEvent(57, 1, new RaiseEventArgs { Receivers = ReceiverGroup.MasterClient },
                NetworkConstants.ReliableSequencedSendOptions), "receipt");
            Tick();
        }
        track = false;
        client.Stream?.Check(host);
        joining?.Report();
        costs.Sort();
        Console.WriteLine("PEER " + JsonSerializer.Serialize(new {
            patched, extra, peak, peakOut, pending = client.Stream?.Peak, peakSends = client.Stream?.PeakSends,
            slowTicks = costs.Count(t => t > 1),
            ticks = costs.Count, p99TickMs = costs[(costs.Count * 99 - 1) / 100],
            worstTickMs = costs.Last(), sentBytes = stats.BytesOut - before.BytesOut,
            packets = stats.PackagesOut - before.PackagesOut, fragments = stats.UdpFragmentsOut - before.UdpFragmentsOut,
            resends = stats.UdpReliableCommandsResent - before.UdpReliableCommandsResent
        }));
        Console.WriteLine("DONE");
        Until("stop", () => File.Exists("leave"), timeout);
        if (host) Until("guest exits", () => client.CurrentRoom.PlayerCount == 1);
        else
        {
            Require(client.OpLeaveRoom(false), "leave");
            Until("return to master", () => client.State == ClientState.ConnectedToMasterServer);
        }
        replay?.Report();
    }
    finally { client.Disconnect(); }
}
catch (Exception error)
{
    Console.Error.WriteLine(error);
    Environment.ExitCode = 1;
}

sealed class Peer : RealtimeClient, ILobbyCallbacks
{
    public Snapshot Stream;
    public Action<byte> Observe;
    public override bool OpRaiseEvent(byte code, object data, RaiseEventArgs args, SendOptions options)
    {
        Observe?.Invoke(code);
        if (Stream != null && Stream.Capture(ref code, ref data, args, options)) return true;
        var stats = Stream != null && code == 1 ? RealtimePeer.Stats : null;
        int fragments = stats?.UdpFragmentsOut ?? 0;
        if (!base.OpRaiseEvent(code, data, args, options)) throw new Exception("enqueue failed " + code);
        if (stats != null && stats.UdpFragmentsOut != fragments) throw new Exception("fragmented snapshot");
        Stream?.Sent();
        return true;
    }

    public void OnJoinedLobby() => RoomListHelper.OnJoinedLobby();
    public void OnLeftLobby() {}
    public void OnRoomListUpdate(List<RoomInfo> updates) => RoomListHelper.OnRoomListUpdate(this, updates);
    public void OnLobbyStatisticsUpdate(List<TypedLobbyInfo> stats) {}
}
