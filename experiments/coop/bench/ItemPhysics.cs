// Independent Unity players on the same impaired loopback link as the console tests.
using System;
using System.Collections;
using System.Collections.Generic;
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
    [DefaultExecutionOrder(1000)]
    public sealed class ItemPhysics : MonoBehaviour
    {
        const int Early = 1401, Late = 1402, Bottom = 1403, Top = 1404;
        const int Floor = 1888, OtherFloor = 1889, Unrelated = 1890;
        const int NewOwner = 2;
        const byte Phase = 198;
        const string RoomName = "item-physics";

        [Serializable]
        sealed class Result
        {
            public bool host, patched, floorFirst = true, sleptInAir, landingReceived;
            public int owner;
            public long resends;
            public float earlyY, lateY, gap, minY = 1, topY, bottomY, dropSeconds;
        }

        readonly Result result = new Result();
        RealtimeClient client;
        SceneTransfer scene;
        NetworkObjectManager world;
        PhotonEventManager events;
        BoxCollider floor, otherFloor;
        readonly HashSet<int> requested = new(), settled = new();
        bool unrelated, removing, dropConfirmed, demolition, split;
        float lastPlank, firstFloor;
        string work;

        public static void Boot()
        {
            var root = new GameObject("item physics");
            DontDestroyOnLoad(root);
            root.AddComponent<ItemPhysics>();
        }

        internal static void Check(bool ok, string step)
        {
            if (ok) return;
            Application.Quit(1); // Photon callbacks run outside the test coroutine.
            throw new Exception(step);
        }

        void Update()
        {
            client.DispatchIncomingCommands();
            client.SendOutgoingCommands();
        }

        void LateUpdate() => scene?.EndPass();

        void FixedUpdate()
        {
            if (world == null || result.owner != 0) return;
            Record(Early);
            Record(Late);
            Record(Top);
            Record(Bottom);
        }

        void Record(int id)
        {
            if (world.NetworkObjects.TryGetValue(id, out var item))
                result.minY = Mathf.Min(result.minY, item.GetComponent<Rigidbody>().position.y);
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
        void Plank(int id, Vector3 position, int owner = 1)
        {
            var item = Place(id, position, owner);
            var go = item.gameObject;
            go.SetActive(false);
            go.AddComponent<InventoryItemComponent>();
            go.GetComponent<Entity>().enabled = false;
            go.SetActive(true);
            var shape = new GameObject("plank collider");
            shape.transform.SetParent(go.transform, false);
            shape.AddComponent<BoxCollider>().size = new Vector3(.30f, .070014f, 2f);
            var body = go.AddComponent<Rigidbody>();
            body.drag = body.angularDrag = 1f;
            body.collisionDetectionMode = CollisionDetectionMode.ContinuousDynamic;
            body.interpolation = RigidbodyInterpolation.Interpolate;
            go.AddComponent<OwnerSyncer>();
            go.AddComponent<PositionSyncer>();
        }

        SyncedObject Item(int id) => world.NetworkObjects[id];

        void Building(int id, Vector3 position)
        {
            var support = Place(id, position);
            support.gameObject.SetActive(false);
            var building = support.gameObject.AddComponent<BuildingComponent>();
            // ReInitRuntime puts a new, incomplete building on the ghost layer until its online sync.
            building.BuildingStatus = result.host ? BuildingStatus.Online : BuildingStatus.Construction;
            support.GetComponent<Entity>().enabled = false;
            support.gameObject.AddComponent<BuildingSyncer>();
            if (scene != null) support.gameObject.AddComponent<BuildingResourceContainerSyncer>();
            var shape = new GameObject("HOUSE_T1_FLOOR").AddComponent<BoxCollider>();
            shape.transform.SetParent(support.transform, false);
            shape.gameObject.layer = 30;
            shape.center = new Vector3(0, -.1325464f, 0);
            shape.size = new Vector3(4, .325943f, 4);
            shape.enabled = result.host;
            if (id == Floor) floor = shape;
            if (id == OtherFloor) otherFloor = shape;
            if (id == Unrelated)
            {
                var trigger = shape.gameObject.AddComponent<BoxCollider>();
                trigger.isTrigger = true;
                trigger.center = new Vector3(-6.75f, 0, 0);
            }
            support.gameObject.SetActive(true);
        }

        void SpawnPlayers()
        {
            foreach (int id in client.CurrentRoom.Players.Keys) SpawnedPlayersRegistry.AddSpawnedPlayer(id);
        }

        void Scene(int pieces)
        {
            // Bind the live SDK client without starting the production Steam/Photon connection loop.
            var service = new GameObject("fixture client");
            service.SetActive(false);
            var manager = scene == null ? service.AddComponent<PhotonNetworkManager>() :
                scene.Activate(gameObject, service, result.host);
            typeof(PhotonNetworkManager).GetProperty("Instance").SetValue(null, manager);
            typeof(PhotonNetworkManager).GetProperty("Client").SetValue(manager, client);
            CoopGame.SetCoopGameState(result.host ? CoopGame.CoopGameStateType.hostRoom : CoopGame.CoopGameStateType.joinRoom);
            if (scene == null) SpawnPlayers();
            events = gameObject.AddComponent<PhotonEventManager>();
            events.Initialize(client);
            // Only guests need a prefab substitute. Keep the host on the game's normal callback path.
            if (!result.host) client.RemoveCallbackTarget(events);
            client.EventReceived += Receive;
            world = gameObject.AddComponent<NetworkObjectManager>();
            world.NetworkObjectOwnerManager.enabled = false; // Exercise both transfer times deterministically.
            Place(1, new Vector3(18, 0, 0), 1).name = "host";
            foreach (int id in client.CurrentRoom.Players.Keys)
                if (id != 1) Place(id, Vector3.zero, id).name = "guest";

            var terrain = new GameObject("terrain").AddComponent<BoxCollider>();
            terrain.center = new Vector3(6, -3.1f, 0);
            terrain.size = new Vector3(15, .2f, 15);
            if (demolition || split)
            {
                if (split && client.LocalPlayer.ActorNumber == 3) return;
                Building(Floor, new Vector3(6, 0, 0));
                floor.enabled = true;
                Item(Floor).GetComponent<BuildingComponent>().BuildingStatus = BuildingStatus.Online;
                Plank(Late, new Vector3(4.7f, .067f, 0), NewOwner);
                if (split && result.host) Fill(pieces);
                return;
            }
            if (!result.host) return;

            Building(Floor, new Vector3(6, 0, 0));
            Building(OtherFloor, new Vector3(6, 0, 4.5f));
            Building(Unrelated, new Vector3(11, 0, 0));
            // The grant has to flush a different floor from the regular scene stream.
            Plank(Early, new Vector3(4.7f, .067f, 4.5f));
            Plank(Late, new Vector3(4.7f, .067f, 0));
            // The upper plank is closer to the guest than the lower one.
            Plank(Bottom, new Vector3(4.25f, .067f, 0));
            Plank(Top, new Vector3(4.22f, .14f, 0));
            Fill(30);
            if (scene != null)
                for (int id = 3030; id < 3000 + pieces - 7; id++)
                    Scenery(id, new Vector3(30 + 5 * (id % 20), 0, 30 + 5 * ((id - 3030) / 20)));
        }

        void Scenery(int id, Vector3 position)
        {
            // 194 distant buildings plus the three near the planks.
            if (id >= 3030 && id < 3030 + 194) Building(id, position);
            else Place(id, position).gameObject.AddComponent<Rigidbody>().useGravity = false;
        }

        void Fill(int count)
        {
            // The sender ranks buildings only within its nearest 30 candidates.
            for (int i = 0; i < count; i++)
                Place(3000 + i, new Vector3(5 + i * .75f / count, 0, 0)).gameObject.AddComponent<Rigidbody>().useGravity = false;
        }

        void Receive(EventData e)
        {
            if (scene != null && scene.Receive(e)) return;
            if (split && e.Sender == 3)
            {
                if (e.Code == Phase) { removing = true; return; }
                if (!result.host && e.Code == NetworkEventIds.AskForObjectsOnScene)
                {
                    events.OnEvent(e);
                    Check(requested.Add(3), "duplicate request to plank owner");
                    return;
                }
            }
            if (demolition && e.Sender == NewOwner)
            {
                if (e.Code == Phase) { removing = true; return; }
                if (e.Code == NetworkEventIds.SyncTransformFixed && e.CustomData is object[] data &&
                    (int)data[0] == Late && ((Vector3)data[1]).y < -2.9f) result.landingReceived = true;
            }
            if (removing && e.Sender == NewOwner && e.Code == NetworkEventIds.SyncTransformFixed &&
                (int)((object[])e.CustomData)[0] == Early) dropConfirmed = true;
            if (result.host)
            {
                if (e.Code == (scene?.Request ?? NetworkEventIds.AskForObjectsOnScene))
                    Check(requested.Add(e.Sender), "duplicate request");
                if (e.Code == Phase) Check(settled.Add(e.Sender), "duplicate receipt");
                return;
            }
            if (e.Code == Phase) { removing = true; return; }
            if (e.Code == NetworkEventIds.CreateObjectEvent)
            {
                var data = (object[])e.CustomData;
                int id = (int)data[0];
                if (split && id >= 3000) Place(id, (Vector3)data[3], (int)data[1]);
                if (scene != null && id >= 3000)
                {
                    Check(id < 3000 + scene.Pieces - 7, "unexpected scenery");
                    Scenery(id, (Vector3)data[3]);
                }
                if (id == Early || id == Late || id == Top || id == Bottom)
                {
                    Check((int)data[1] == (split ? NewOwner : 1), "wrong initial owner");
                    var support = id == Early ? otherFloor : floor;
                    result.floorFirst &= support != null && support.enabled &&
                        (id != Top || world.NetworkObjects.ContainsKey(Bottom));
                    Check(!world.NetworkObjects.ContainsKey(id), "duplicate plank");
                    Plank(id, (Vector3)data[3], (int)data[1]);
                    lastPlank = Time.time;
                }
                if (id == Floor || id == OtherFloor)
                {
                    Check(!world.NetworkObjects.ContainsKey(id), "duplicate floor");
                    Building(id, (Vector3)data[3]);
                }
                if (id == Unrelated)
                {
                    Check(floor != null && floor.enabled && otherFloor != null && otherFloor.enabled &&
                          lastPlank != 0, "unrelated floor promoted");
                    if (scene != null) Building(id, (Vector3)data[3]);
                    unrelated = true;
                }
                return;
            }
            if (e.Code == NetworkEventIds.BuildingStatusChanged)
            {
                int id = (int)((object[])e.CustomData)[0];
                if (!world.NetworkObjects.ContainsKey(id)) return;
                events.OnEvent(e);
                Check(Item(id).GetComponent<BuildingComponent>().BuildingStatus == BuildingStatus.Online,
                    "missing building status");
                if (firstFloor == 0) firstFloor = Time.time;
                Item(id).GetComponentInChildren<BoxCollider>().enabled = true;
                return;
            }
            if (scene != null || e.Code == NetworkEventIds.SyncTransform ||
                e.Code == NetworkEventIds.SyncTransformFixed || e.Code == NetworkEventIds.MakeReceiverOwnerEvent ||
                e.Code == NetworkEventIds.OwnershipSetEvent || e.Code == NetworkEventIds.AskToBeOwner)
                events.OnEvent(e);
        }

        IEnumerator Demolish()
        {
            var item = Item(Late);
            var body = item.GetComponent<Rigidbody>();
            result.owner = item.OwnerId;
            result.earlyY = body.position.y;
            if (item.IsOwner)
            {
                // Remove support just before a normal check, after the three-second rest period.
                var sync = item.GetComponent<PositionSyncer>();
                float Read(string name) => (float)typeof(PositionSyncer)
                    .GetField(name, BindingFlags.Instance | BindingFlags.NonPublic).GetValue(sync);
                do
                {
                    yield return null;
                    result.gap = Read("nextTimeCheckMin") - Time.time;
                } while (Read("ownerStillSince") < 0 || Time.time - Read("ownerStillSince") < 3.2f ||
                    result.gap < .19f || result.gap > .25f);
                Check(body.IsSleeping(), "plank never settled on the floor");
                removing = true;
                events.RaiseEventToSpawned(Phase, 1, SendOptions.SendReliable, ReceiverGroup.Others);
            }
            while (!removing) yield return null;
            floor.enabled = false;
            float start = Time.time;
            while (Time.time - start < 5f)
            {
                yield return null;
                result.lateY = body.position.y;
                if (result.lateY < .025f && result.lateY > -2.90f && body.IsSleeping())
                    result.sleptInAir = true;
            }
        }

        IEnumerator SplitOwners(int actor)
        {
            if (actor == 3)
            {
                events.RaiseEventToActors(NetworkEventIds.AskForObjectsOnScene, actor,
                    new[] { 1, NewOwner }, SendOptions.SendReliable);
                while (firstFloor == 0 || lastPlank == 0 || !Item(Late).IsOwner) yield return null;
                result.gap = firstFloor - lastPlank;
                yield return new WaitForSeconds(3);
                removing = true;
                events.RaiseEventToSpawned(Phase, actor, SendOptions.SendReliable, ReceiverGroup.Others);
            }
            else if (actor == NewOwner)
            {
                Check(Item(Late).GetComponent<Rigidbody>().IsSleeping(), "plank must start settled");
                while (!requested.Contains(3)) yield return null;
                Item(Late).TransferOwnership(3);
            }
            while (!removing) yield return null;
            var body = Item(Late).GetComponent<Rigidbody>();
            result.owner = Item(Late).OwnerId;
            result.earlyY = body.position.y;
            if (actor == 3) Item(Late).GetComponent<PositionSyncer>().SyncHardIfNeeded();
            floor.enabled = false;
            yield return new WaitForSeconds(4);
            result.lateY = body.position.y;
        }

        // Exercise the real bed release without starting the player camera, UI or save systems.
        static IEnumerator BedExits()
        {
            const BindingFlags hidden = BindingFlags.Instance | BindingFlags.NonPublic;
            var body = new GameObject("sleeper");
            body.SetActive(false);
            var player = body.AddComponent<Game.PlayerController>();
            var motor = body.AddComponent<PhysicsMotor>();
            motor.myRigidbody = body.AddComponent<Rigidbody>();
            motor.centerHeight = 2;
            typeof(Game.PlayerController).GetField("_physicsMotor", hidden).SetValue(player, motor);
            typeof(Game.PlayerController).GetProperty("Transform").SetValue(player, body.transform);
            typeof(Game.PlayerController).GetProperty("Instance").SetValue(null, player);

            var bed = new GameObject("bed").AddComponent<SleepingPlaceBehaviour>();
            bed.enabled = false;
            var view = new GameObject("view").AddComponent<RestViewPointSettings>();
            view.transform.SetParent(bed.transform);
            view.transform.SetPositionAndRotation(Vector3.up * .424f, Quaternion.Euler(0, 90, 0));
            var pivot = new GameObject("pivot").transform;
            pivot.SetParent(view.transform);
            typeof(SleepingPlaceBehaviour).GetField("_playerRoot", hidden).SetValue(bed, pivot);
            typeof(SleepingPlaceBehaviour).GetField("_restViewPoint", hidden).SetValue(bed, view.transform);
            var roof = new GameObject("slope").AddComponent<BoxCollider>();
            roof.gameObject.layer = 30;
            roof.size = new Vector3(4, .5f, 5.657f);
            roof.gameObject.SetActive(false);
            var id = roof.gameObject.AddComponent<IdComponent>();
            roof.GetComponent<Entity>().enabled = false;
            roof.gameObject.SetActive(true);
            var normal = view.ExitPosition;
            foreach (var (roofId, height, blocked) in new[] {
                ("HOUSE_T1_ROOF_45", 2.95f, true), ("HOUSE_T2_ROOF_45", 2.95f, true),
                ("HOUSE_T1_ROOF_45", 6f, false), ("HOUSE_T1_ROOF", 2.95f, false) })
            {
                id.Value = roofId;
                roof.transform.SetPositionAndRotation(Vector3.up * height, Quaternion.Euler(-45, 0, 0));
                Physics.SyncTransforms();
                var entry = Vector3.forward + (roofId == "HOUSE_T2_ROOF_45" ? Vector3.right : Vector3.zero);
                body.transform.position = entry;
                player.SetFollow(pivot);
                typeof(SleepingPlaceBehaviour).GetField("_isResting", hidden).SetValue(bed, true);
                typeof(SleepingPlaceBehaviour).GetProperty("Current").SetValue(null, bed);
                body.transform.position = Vector3.down;
                yield return null;
                bed.FinishRest();
                Check(player.Position == (blocked ? entry : normal), $"wrong bed exit under {roofId} at {height} m");
                yield return null;
                Check(view.ExitPosition == normal && !player.FollowPivot, "bed exit not restored");
            }
            typeof(Game.PlayerController).GetProperty("Instance").SetValue(null, null);
            DestroyImmediate(roof.gameObject);
            DestroyImmediate(bed.gameObject);
            DestroyImmediate(body);
        }

        IEnumerator Test()
        {
            var args = Environment.GetCommandLineArgs();
            int first = Array.IndexOf(args, "-bench") + 1;
            work = args[first];
            result.host = args[first + 1] == "host";
            result.patched = bool.Parse(args[first + 2]);
            int players = int.Parse(args[first + 3]);
            Application.targetFrameRate = int.Parse(args[first + 4]);
            demolition = args[first + 5] == "demolition";
            split = args[first + 5] == "split";
            if (args[first + 5] == "scene")
            {
                Check(result.patched, "expected a patched player");
                scene = new SceneTransfer(args[first + 9] == "packed", int.Parse(args[first + 6]));
            }
            client = scene ?? new RealtimeClient();
            if (result.patched) ReceivePump.Boot();
            if (result.patched && args[first + 5] == "items")
            {
                var beds = BedExits();
                while (beds.MoveNext()) yield return beds.Current;
            }

            CustomTypesProject.Register();
            typeof(RealtimeClient).Assembly.GetType("Photon.Realtime.CustomTypesUnity", true)
                .GetMethod("Register", BindingFlags.Static | BindingFlags.Public | BindingFlags.NonPublic)
                .Invoke(null, null);
            Check(client.ConnectUsingSettings(new AppSettings {
                Server = "127.0.0.1", FixedRegion = "eu", AppIdRealtime = "00000000-0000-4000-8000-000000000001",
                AppVersion = "master_1861", Protocol = ConnectionProtocol.Udp, EnableProtocolFallback = false
            }), "connect");
            while (client.State != ClientState.ConnectedToMasterServer) yield return null;
            var enter = new EnterRoomArgs { RoomName = RoomName };
            Check(result.host ? client.OpCreateRoom(enter) : client.OpJoinRoom(enter), "enter room");
            while (!client.InRoom) yield return null;
            Debug.Log("JOINED");
            while (client.CurrentRoom.PlayerCount != players) yield return null;
            int actor = client.LocalPlayer.ActorNumber;
            Check(args[first + 1] == (actor == 1 ? "host" : $"guest{actor - 1}"), "unexpected actors");
            Scene(int.Parse(args[first + 6]));
            yield return new WaitForSeconds(1.5f);
            if (result.host && result.patched)
            {
                // Rebinding must leave exactly one live game receiver.
                var pump = FindObjectOfType<ReceivePump>();
                pump.enabled = false;
                pump.enabled = true;
                yield return null;
            }
            // Keep the host's first BuildingSyncer.Update broadcasts out of the measured join.
            if (scene != null) SpawnPlayers();
            Debug.Log("ARMED");
            Check(Console.ReadLine() == "START", "start signal");
            var trial = demolition ? Demolish() : split ? SplitOwners(actor) : Join(actor, players);
            while (trial.MoveNext()) yield return trial.Current;
            result.resends = client.RealtimePeer.Stats.UdpReliableCommandsResent;
            scene?.Report();
            Debug.Log("PEER " + JsonUtility.ToJson(result));
            Debug.Log("DONE");
            while (!File.Exists(Path.Combine(work, "leave"))) yield return null;
            client.Disconnect();
        }

        IEnumerator Join(int actor, int players)
        {
            if (result.host)
            {
                foreach (int id in new[] { Early, Late, Bottom, Top })
                    Check(Item(id).GetComponent<Rigidbody>().IsSleeping(), "planks must start settled");
                if (scene != null && scene.Request != NetworkEventIds.AskForObjectsOnScene) scene.Spawn(events);
                while (requested.Count != players - 1) yield return null;
                Item(Early).TransferOwnership(NewOwner);
                while (settled.Count != players - 1) yield return null;
            }
            else
            {
                if (scene != null && scene.Request != NetworkEventIds.AskForObjectsOnScene)
                    while (!scene.CanRequest) yield return null;
                scene?.StartTimer();
                events.RaiseEventToActor(NetworkEventIds.AskForObjectsOnScene, actor, 1, SendOptions.SendReliable);
                while (!unrelated) yield return null;
                result.gap = firstFloor - lastPlank;
                if (actor == NewOwner)
                {
                    Check(Item(Early).IsOwner && !Item(Late).IsOwner, "missed early handoff");
                    scene?.BeginInteraction();
                    Item(Late).AskOwnership(true);
                }
                while (Item(Early).OwnerId != NewOwner || Item(Late).OwnerId != NewOwner) yield return null;
                if (actor == NewOwner) scene?.EndInteraction();
                while (scene != null && !scene.Ready()) yield return null;
                yield return new WaitForSeconds(2.5f);
                events.RaiseEventToActor(Phase, actor, 1, SendOptions.SendReliable);
            }

            yield return new WaitForSeconds(.5f);
            result.owner = Item(Early).OwnerId;
            Check(Item(Late).OwnerId == result.owner, "split authority");
            result.earlyY = Item(Early).GetComponent<Rigidbody>().position.y;
            result.lateY = Item(Late).GetComponent<Rigidbody>().position.y;
            result.topY = Item(Top).GetComponent<Rigidbody>().position.y;
            result.bottomY = Item(Bottom).GetComponent<Rigidbody>().position.y;
            // Removing a floor and dropping a carried item must still move both replicas.
            if (result.host)
            {
                removing = true;
                events.RaiseEventToSpawned(Phase, 1, SendOptions.SendReliable, ReceiverGroup.Others);
            }
            while (!removing) yield return null;
            if (actor == NewOwner)
            {
                // Start demolition on a full sync boundary. Stock can sleep a moving body mid-fall
                // if its first position check lands within 50 cm of the removed support.
                Item(Late).GetComponent<PositionSyncer>().SyncHardIfNeeded();
                var body = Item(Early).GetComponent<Rigidbody>();
                body.position = new Vector3(2, 1, 0);
                body.WakeUp();
            }
            floor.enabled = false;
            // Wait for the owner's reliable resting update and for both bodies to stay on the ground.
            var early = Item(Early).GetComponent<Rigidbody>();
            var late = Item(Late).GetComponent<Rigidbody>();
            var landed = new Vector3(2, -2.965f, 0);
            float start = Time.time, stableSince = start;
            while (Time.time - stableSince < .5f)
            {
                yield return null;
                bool grounded = Vector3.Distance(early.position, landed) < .1f &&
                    Mathf.Abs(late.position.y - landed.y) < .04f;
                if (!grounded || (actor != NewOwner && !dropConfirmed)) stableSince = Time.time;
                if (Time.time - start >= 10)
                    throw new Exception($"drop failed at {early.position}, {late.position}, confirmed={dropConfirmed}");
            }
            result.dropSeconds = Time.time - start;
        }
    }
}
