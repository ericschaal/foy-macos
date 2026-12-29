using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;
using System.Reflection;
using PhoGa;
using Photon.Client;
using Photon.Realtime;

// Keep the game and Photon room logic, capture sends at the transport boundary.
sealed class FixtureClient : RealtimeClient
{
    public readonly List<(byte Code, object Data, int[] Targets, SendOptions Options)> Sent = new();

    public FixtureClient(int local = 1, int count = 2)
    {
        CurrentRoom = new Room("fixture", new RoomOptions(), isOffline: true);
        ChangeLocalID(local);
        for (int id = 1; id <= count; id++)
            if (id != local) AddPeer(id);
        CurrentRoom.CustomProperties["haid"] = 1;
        typeof(Room).GetProperty("MasterClientId").SetValue(CurrentRoom, 1);
        State = ClientState.Joined;
        var manager = new PhotonNetworkManager();
        typeof(PhotonNetworkManager).GetProperty("Instance").SetValue(null, manager);
        typeof(PhotonNetworkManager).GetProperty("Client").SetValue(manager, this);
        Bind(this);
    }

    public void AddPeer(int id) => CurrentRoom.AddPlayer(CreatePlayer("peer", id, false, null));

    public static void Bind(RealtimeClient client)
    {
        if (PhotonNetworkManager.Instance?.Client != client || !client.InRoom)
            throw new InvalidOperationException("Bind requires a joined game client");
        CoopGame.SetCoopGameState(client.LocalPlayer.IsMasterClient ?
            CoopGame.CoopGameStateType.hostRoom : CoopGame.CoopGameStateType.joinRoom);
        SpawnedPlayersRegistry.Clear();
        foreach (int id in client.CurrentRoom.Players.Keys) SpawnedPlayersRegistry.AddSpawnedPlayer(id);
        PhotonEventManager.eventReceivers.Clear();
        var events = new PhotonEventManager();
        typeof(PhotonEventManager).GetProperty("Instance").SetValue(null, events);
        events.Initialize(client);
    }

    public static void Unbind()
    {
        SpawnedPlayersRegistry.Clear();
        PhotonEventManager.eventReceivers.Clear();
        CoopGame.ResetCoop();
        typeof(PhotonEventManager).GetProperty("Instance").SetValue(null, null);
        typeof(PhotonNetworkManager).GetProperty("Instance").SetValue(null, null);
        typeof(NetworkObjectManager).GetProperty("Instance").SetValue(null, null);
        UnityEngine.Time.time = 0;
    }

    public static void Deliver(byte code, int sender, object payload, RealtimeClient client = null)
    {
        var e = new EventData { Code = code };
        e.Parameters.Add(e.SenderKey, sender);
        e.Parameters.Add(e.CustomDataKey, payload);
        if (client == null) PhotonEventManager.Instance.OnEvent(e);
        else client.OnEvent(e);
    }

    public static (FoyCoop.ReceivePump, Action) StartPump()
    {
        FoyCoop.ReceivePump.Boot();
        var pump = UnityEngine.GameObject.Pump.GetComponent<FoyCoop.ReceivePump>();
        return (pump, typeof(FoyCoop.ReceivePump).GetMethod("LateUpdate", BindingFlags.NonPublic | BindingFlags.Instance)
            .CreateDelegate<Action>(pump));
    }

    public override bool OpRaiseEvent(byte code, object data, RaiseEventArgs args, SendOptions options)
    {
        // The game reuses its payload arrays immediately after sending.
        Sent.Add((code, data is Array a ? a.Clone() : data, args.TargetActors, options));
        return true;
    }
}

// Two real SDK peers, each running in its own process. Reliable phase markers
// keep the player actions ordered independently of the link's latency.
sealed class Exchange : IDisposable
{
    const byte Marker = 197;
    readonly RealtimeClient client;
    readonly Action tick;
    readonly Stopwatch clock = Stopwatch.StartNew();
    readonly Dictionary<byte, int> sent = PhotonEventManager.GetSentEventCountsByCode();
    readonly Dictionary<byte, int> received = PhotonEventManager.GetReceivedEventCountsByCode();
    int phase;

    public int Other { get; }
    public int HostId => client.CurrentRoom.MasterClientId;
    public bool Host => client.LocalPlayer.IsMasterClient;
    public long ElapsedMs => clock.ElapsedMilliseconds;

    public Exchange(RealtimeClient client, Action tick)
    {
        FixtureClient.Bind(client);
        this.client = client;
        this.tick = tick;
        Other = client.CurrentRoom.Players.Keys.Single(id => id != client.LocalPlayer.ActorNumber);
        client.EventReceived += Observe;
        UnityEngine.Time.time = 10;
    }

    public void Dispose() => client.EventReceived -= Observe;

    public int Sent(byte code) => PhotonEventManager.GetSentEventCountsByCode().GetValueOrDefault(code)
        - sent.GetValueOrDefault(code);
    public int Received(byte code) => PhotonEventManager.GetReceivedEventCountsByCode().GetValueOrDefault(code)
        - received.GetValueOrDefault(code);

    void Observe(EventData e)
    {
        if (e.Code == Marker && e.Sender == Other) phase = (int)e.CustomData;
    }

    public void Signal(int n)
    {
        if (!client.OpRaiseEvent(Marker, n, new RaiseEventArgs { TargetActors = new[] { Other } },
            SendOptions.SendReliable))
            throw new InvalidOperationException($"Could not send phase {n}");
    }

    public void Until(Func<bool> done, string step)
    {
        while (!done())
        {
            if (!client.InRoom || ElapsedMs >= 20000)
                throw new TimeoutException($"Waiting for {step}, phase {phase}, state {client.State}");
            UnityEngine.Time.time = 10 + (float)clock.Elapsed.TotalSeconds;
            tick();
        }
    }

    public void Await(int n) => Until(() => phase == n, $"phase {n}");

    public void Wait(int delayMs)
    {
        long end = ElapsedMs + delayMs;
        Until(() => ElapsedMs >= end, "delay");
    }
}
