// Two independent Unity players on the same impaired loopback link as the console tests.
using System;
using System.Collections;
using System.IO;
using System.Reflection;
using FoyCoop;
using Model.Entities;
using PhoGa;
using Photon.Client;
using Photon.Realtime;
using UnityEngine;

namespace Bench
{
    public sealed class ItemPhysics : MonoBehaviour
    {
        const int Early = 1401, Late = 1402, Floor = 1888;
        const byte Settled = 197;
        const string RoomName = "item-physics";

        [Serializable]
        sealed class Result
        {
            public bool host, patched;
            public int owner;
            public long resends;
            public float earlyY, lateY, gap;
        }

        readonly Result result = new Result();
        readonly RealtimeClient client = new RealtimeClient();
        NetworkObjectManager world;
        PhotonEventManager events;
        BoxCollider floor;
        bool requested, settled;
        float lastPlank;
        string work;

        public static void Boot()
        {
            var root = new GameObject("item physics");
            DontDestroyOnLoad(root);
            root.AddComponent<ItemPhysics>();
        }

        static void Check(bool ok, string step)
        {
            if (!ok) throw new Exception(step);
        }

        void Update()
        {
            client.DispatchIncomingCommands();
            client.SendOutgoingCommands();
        }

        IEnumerator Start()
        {
            var run = Test();
            while (true)
            {
                try
                {
                    if (!run.MoveNext()) break;
                }
                catch (Exception e)
                {
                    Debug.LogException(e);
                    Application.Quit(1);
                    yield break;
                }
                yield return run.Current;
            }
            Application.Quit(0);
        }

        SyncedObject Place(int id, Vector3 position, int owner = 1)
        {
            var go = new GameObject(id == Floor ? "{floor}" : "{fixture}");
            go.transform.position = position;
            var item = go.AddComponent<SyncedObject>();
            item.CleanDestroy = true;
            world.RegisterObject(item, id, owner);
            return item;
        }

        // RES_WOOD_PLANK, lying flat. No item database, view, or save lifecycle.
        void Plank(int id, Vector3 position)
        {
            var item = Place(id, position);
            var go = item.gameObject;
            go.SetActive(false);
            go.AddComponent<InventoryItemComponent>();
            go.GetComponent<Entity>().enabled = false;
            go.SetActive(true);
            go.AddComponent<BoxCollider>().size = new Vector3(.30f, .070014f, 2f);
            var body = go.AddComponent<Rigidbody>();
            body.drag = body.angularDrag = 1f;
            body.collisionDetectionMode = CollisionDetectionMode.ContinuousDynamic;
            body.interpolation = RigidbodyInterpolation.Interpolate;
            go.AddComponent<OwnerSyncer>();
            go.AddComponent<PositionSyncer>();
        }

        SyncedObject Item(int id) => world.NetworkObjects[id];

        void Scene()
        {
            // Bind the live SDK client without starting the production Steam/Photon connection loop.
            var service = new GameObject("fixture client");
            service.SetActive(false);
            var manager = service.AddComponent<PhotonNetworkManager>();
            typeof(PhotonNetworkManager).GetProperty("Instance").SetValue(null, manager);
            typeof(PhotonNetworkManager).GetProperty("Client").SetValue(manager, client);
            CoopGame.SetCoopGameState(result.host ? CoopGame.CoopGameStateType.hostRoom : CoopGame.CoopGameStateType.joinRoom);
            SpawnedPlayersRegistry.AddSpawnedPlayer(1);
            SpawnedPlayersRegistry.AddSpawnedPlayer(2);
            events = gameObject.AddComponent<PhotonEventManager>();
            events.Initialize(client);
            client.RemoveCallbackTarget(events);
            client.EventReceived += Receive;
            world = gameObject.AddComponent<NetworkObjectManager>();
            world.NetworkObjectOwnerManager.enabled = false; // Exercise both transfer times deterministically.
            Place(1, new Vector3(18, 0, 0), 1).name = "host";
            Place(2, Vector3.zero, 2).name = "guest";

            var terrain = new GameObject("terrain").AddComponent<BoxCollider>();
            terrain.center = new Vector3(6, -3.1f, 0);
            terrain.size = new Vector3(15, .2f, 15);
            floor = new GameObject("HOUSE_T1_FLOOR").AddComponent<BoxCollider>();
            floor.gameObject.layer = 30;
            floor.center = new Vector3(6, -.1325464f, 0);
            floor.size = new Vector3(4, .325943f, 4);
            floor.enabled = result.host;
            if (!result.host) return;

            var support = Place(Floor, new Vector3(6, 0, 0));
            support.gameObject.SetActive(false);
            support.gameObject.AddComponent<BuildingComponent>().BuildingStatus = BuildingStatus.Online;
            support.GetComponent<Entity>().enabled = false;
            support.gameObject.SetActive(true);
            Plank(Early, new Vector3(4.7f, .067f, 0));
            Plank(Late, new Vector3(4.25f, .067f, 0));
            // The sender ranks buildings only within its nearest 30 candidates.
            for (int i = 0; i < 30; i++)
                Place(3000 + i, new Vector3(5 + i * .025f, 0, 0)).gameObject.AddComponent<Rigidbody>().useGravity = false;
        }

        void Receive(EventData e)
        {
            if (e.Code == Settled) { settled = true; return; }
            if (e.Code == NetworkEventIds.CreateObjectEvent)
            {
                var data = (object[])e.CustomData;
                int id = (int)data[0];
                if (id == Early || id == Late)
                {
                    Check(!floor.enabled && (int)data[1] == 1, "wrong initial owner or loaded floor");
                    Plank(id, (Vector3)data[3]);
                    lastPlank = Time.time;
                }
                if (id == Floor)
                {
                    result.gap = Time.time - lastPlank;
                    floor.enabled = true;
                }
                return;
            }
            if (e.Code == NetworkEventIds.AskForObjectsOnScene) requested = true;
            if (e.Code == NetworkEventIds.AskForObjectsOnScene || e.Code == NetworkEventIds.SyncTransform ||
                e.Code == NetworkEventIds.SyncTransformFixed || e.Code == NetworkEventIds.MakeReceiverOwnerEvent ||
                e.Code == NetworkEventIds.OwnershipSetEvent || e.Code == NetworkEventIds.AskToBeOwner)
                events.OnEvent(e);
        }

        IEnumerator Test()
        {
            var args = Environment.GetCommandLineArgs();
            int first = Array.IndexOf(args, "-bench") + 1;
            work = args[first];
            result.host = args[first + 1] == "host";
            result.patched = bool.Parse(args[first + 2]);
            Application.targetFrameRate = int.Parse(args[first + 4]);
            if (result.patched) ReceivePump.Boot();

            CustomTypesProject.Register();
            typeof(RealtimeClient).Assembly.GetType("Photon.Realtime.CustomTypesUnity", true)
                .GetMethod("Register", BindingFlags.Static | BindingFlags.Public | BindingFlags.NonPublic)
                .Invoke(null, null);
            Check(client.ConnectUsingSettings(new AppSettings {
                Server = "127.0.0.1", FixedRegion = "eu", AppIdRealtime = "00000000-0000-4000-8000-000000000001",
                AppVersion = "Coop_1854", Protocol = ConnectionProtocol.Udp, EnableProtocolFallback = false
            }), "connect");
            while (client.State != ClientState.ConnectedToMasterServer) yield return null;
            var enter = new EnterRoomArgs { RoomName = RoomName };
            Check(result.host ? client.OpCreateRoom(enter) : client.OpJoinRoom(enter), "enter room");
            while (!client.InRoom) yield return null;
            Debug.Log("JOINED");
            while (client.CurrentRoom.PlayerCount != 2) yield return null;
            Check(client.LocalPlayer.ActorNumber == (result.host ? 1 : 2), "unexpected actors");
            Scene();
            yield return new WaitForSeconds(1.5f);
            Debug.Log("ARMED");
            Check(Console.ReadLine() == "START", "start signal");
            if (result.host)
            {
                Check(Item(Early).GetComponent<Rigidbody>().IsSleeping() &&
                      Item(Late).GetComponent<Rigidbody>().IsSleeping(), "planks must start settled");
                while (!requested) yield return null;
                Item(Early).TransferOwnership(2);
                while (!settled) yield return null;
            }
            else
            {
                events.RaiseEventToActor(NetworkEventIds.AskForObjectsOnScene, 2, 1, SendOptions.SendReliable);
                while (!floor.enabled) yield return null;
                Check(Item(Early).IsOwner && !Item(Late).IsOwner, "missed early handoff");
                Item(Late).AskOwnership(true);
                while (!Item(Late).IsOwner) yield return null;
                yield return new WaitForSeconds(2.5f);
                events.RaiseEventToActor(Settled, 2, 1, SendOptions.SendReliable);
            }

            yield return new WaitForSeconds(.5f);
            result.owner = Item(Early).OwnerId;
            Check(Item(Late).OwnerId == result.owner, "split authority");
            result.earlyY = Item(Early).GetComponent<Rigidbody>().position.y;
            result.lateY = Item(Late).GetComponent<Rigidbody>().position.y;
            result.resends = client.RealtimePeer.Stats.UdpReliableCommandsResent;
            Debug.Log("PEER " + JsonUtility.ToJson(result));
            Debug.Log("DONE");
            while (!File.Exists(Path.Combine(work, "leave"))) yield return null;
            client.Disconnect();
        }
    }
}
