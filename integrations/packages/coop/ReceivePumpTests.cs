// Compile with ReceivePump.cs in the port's Mono fixture, without starting Unity.
using System;
using FoyCoop;
using Model.Entities;
using PhoGa;
using UnityEngine;

namespace FoyCoop
{
    class RestCheck : MonoBehaviour {}
    class BedExit : MonoBehaviour {}
    class SceneSender
    {
        public void Drained(double now) {}
        public static double RequestUntil;
        public double CatchUpUntil => RequestUntil;
        public static FakeClient Bound;
        public static SceneSender Bind(SceneSender sender, FakeClient client)
        {
            Bound = client;
            return sender ?? new SceneSender();
        }
    }
}

namespace UnityEngine
{
    public class Vector3 {}
    public class Quaternion {}
    class Rigidbody
    {
        public Vector3 position;
        public Quaternion rotation;
    }

    public class MonoBehaviour
    {
        public bool enabled = true;
        protected static void DontDestroyOnLoad(GameObject root) {}
    }
    public class GameObject
    {
        public GameObject(string name) {}
        public static ReceivePump Pump;
        public void AddComponent<T>() where T : MonoBehaviour, new() => Pump = new T() as ReceivePump;
    }
    enum RuntimeInitializeLoadType { BeforeSceneLoad }
    class RuntimeInitializeOnLoadMethodAttribute : Attribute
    {
        public RuntimeInitializeOnLoadMethodAttribute(RuntimeInitializeLoadType type) {}
    }
    static class Time { public static double realtimeSinceStartupAsDouble; }
    static class Debug
    {
        public static string Last;
        public static void Log(string message) => Last = message;
        public static void LogWarning(string message) => Last = message;
    }
}

namespace Model
{
    static class InteractionManager { public static bool InteractionEnabled = true; }
}

namespace Model.Entities
{
    class RaftMotorBehaviour
    {
        public static RaftMotorBehaviour Active;
        public readonly Rigidbody Body = new Rigidbody();
        public readonly RaftSyncer Sync = new RaftSyncer();
        public T GetComponent<T>() where T : class => Sync as T;
    }
}

namespace Common.Islander
{
    class LoadManager
    {
        public static LoadManager Instance;
        public bool IsTransitionInProgress;
    }
}

namespace PhoGa
{
    class RaftSyncer
    {
        public int Snaps;
        public void SyncHardPosition() => Snaps++;
    }

    static class SpawnedPlayersRegistry
    {
        public static bool Spawned;
        public static bool IsSpawned(int actor) => actor == 1 && Spawned;
    }

    class PhotonNetworkManager
    {
        public static PhotonNetworkManager Instance;
        public bool isActiveAndEnabled = true;
        public FakeClient Client;
    }
    class FakeRoom { public int PlayerCount = 2; }

    class FakeClient
    {
        public bool InRoom;
        public FakeClient LocalPlayer => this;
        public int ActorNumber => 1;
        public FakeRoom CurrentRoom = new FakeRoom();
        public FakeClient RealtimePeer => this;
        public int QueuedIncomingCommands, Calls;
        public Action OnDispatch;
        public bool DispatchIncomingCommands()
        {
            Calls++;
            OnDispatch?.Invoke();
            return OnDispatch != null;
        }
    }
}

class ReceivePumpTests
{
    static void Check(bool ok, string step)
    {
        if (!ok) throw new Exception(step);
    }

    static void Main()
    {
        ReceivePump.Boot();
        var pump = GameObject.Pump;
        ReceivePump.Boot();
        Check(GameObject.Pump == pump, "duplicate pump");
        pump.LateUpdate();
        var manager = PhotonNetworkManager.Instance = new PhotonNetworkManager();
        pump.LateUpdate();
        var client = manager.Client = new FakeClient();
        pump.LateUpdate();
        client.InRoom = true;
        pump.LateUpdate();
        SpawnedPlayersRegistry.Spawned = true;
        manager.isActiveAndEnabled = false;
        pump.LateUpdate();
        Check(client.Calls == 0 && pump.enabled, "inactive manager, lobby or before spawn");
        manager.isActiveAndEnabled = true;

        void Tick(string step, Action callback, int calls)
        {
            client.OnDispatch = callback;
            client.Calls = 0;
            pump.LateUpdate();
            Check(client.Calls == calls, step);
        }
        Tick("no loader", () => {}, 0);
        var loader = Common.Islander.LoadManager.Instance = new Common.Islander.LoadManager();
        loader.IsTransitionInProgress = true;
        Tick("spawned during restore", () => {}, 0);
        Check(SceneSender.Bound == client, "order scene sends during restore");
        loader.IsTransitionInProgress = false;
        client.CurrentRoom.PlayerCount = 1;
        Tick("host alone", () => {}, 0);
        client.CurrentRoom.PlayerCount = 2;
        Tick("empty queue", null, 1);
        Tick("unsequenced work and per-frame cap", () => {}, 3);
        client.QueuedIncomingCommands = 7;
        Tick("slow callback", () => Time.realtimeSinceStartupAsDouble += 0.002, 1);
        Tick("changed room", () => client.CurrentRoom = new FakeRoom(), 1);
        Tick("leave room", () => client.InRoom = false, 1);
        pump.LateUpdate();
        Check(Debug.Last.Contains("extra=6 peakQueued=7 budgetHits=1"), "room summary");
        client.InRoom = true;
        Tick("start travel", () => loader.IsTransitionInProgress = true, 1);
        loader.IsTransitionInProgress = false;
        Tick("guest left", () => client.CurrentRoom.PlayerCount = 1, 1);
        client.CurrentRoom.PlayerCount = 2;
        Tick("scene change", () => SpawnedPlayersRegistry.Spawned = false, 1);
        Tick("loading", () => {}, 0);
        SpawnedPlayersRegistry.Spawned = true;
        Tick("replaced client", () => manager.Client = new FakeClient(), 1);
        manager.Client = client;
        Tick("disabled manager", () => manager.isActiveAndEnabled = false, 1);
        manager.isActiveAndEnabled = true;
        client.QueuedIncomingCommands = 250;
        Tick("backlog without an interaction", () => {}, 3);
        SceneSender.RequestUntil = Time.realtimeSinceStartupAsDouble + 1;
        Tick("bounded interaction catch-up", () => {}, 31);
        Tick("catch-up keeps the time budget", () => Time.realtimeSinceStartupAsDouble += .002, 1);
        Tick("catch-up stops during scene change", () => loader.IsTransitionInProgress = true, 1);
        loader.IsTransitionInProgress = false;
        client.QueuedIncomingCommands = 5;
        Tick("catch-up limited by backlog", () => {}, 5);
        Time.realtimeSinceStartupAsDouble += 1;
        Tick("catch-up expires", () => {}, 3);
        client.QueuedIncomingCommands = 0;
        var raft = RaftMotorBehaviour.Active = new RaftMotorBehaviour();
        pump.Update();
        raft.Body.position = new Vector3();
        Tick("sailing", null, 1);
        Model.InteractionManager.InteractionEnabled = false;
        raft.Body.position = new Vector3();
        pump.Update();
        Tick("ordinary physics before Update", null, 1);
        Check(raft.Sync.Snaps == 0, "ordinary motion must not snap");
        pump.Update();
        raft.Body.position = new Vector3();
        raft.Body.rotation = new Quaternion();
        Tick("dock warp", () => Check(raft.Sync.Snaps == 1, "sync before dispatch"), 3);
        pump.Update();
        Tick("stationary after docking", null, 1);
        Check(raft.Sync.Snaps == 1, "only one sync for a warp");
        pump.Update();
        raft.Body.rotation = new Quaternion();
        Tick("rotation-only docking", null, 1);
        Check(raft.Sync.Snaps == 2, "sync dock heading without translation");
        pump.Update();
        raft.Body.position = new Vector3();
        loader.IsTransitionInProgress = true;
        Tick("region travel", null, 0);
        loader.IsTransitionInProgress = false;
        pump.Update();
        RaftMotorBehaviour.Active = null;
        raft.Body.position = new Vector3();
        Tick("released helm", null, 1);
        Check(raft.Sync.Snaps == 2, "ignore loads and released helms");
        Tick("callback failure", () => throw new Exception("sensitive"), 1);
        Check(!pump.enabled && !Debug.Last.Contains("sensitive"), "disable only the pump on error");
        Console.WriteLine("FoY receive pump checks passed");
    }
}
