using System;
using System.Collections;
using System.Collections.Generic;
using System.Linq;
using System.Reflection;
using PhoGa;
using UnityEngine;

namespace FoyCoop
{
    // Use the game's own create and initialization code. Its ownership and support flushes
    // remove pending IDs independently, so both paths must share its per-actor tables.
    sealed class SceneQueue
    {
        const BindingFlags Hidden = BindingFlags.Static | BindingFlags.NonPublic;
        static readonly Type Scene = typeof(NetworkSceneManager);
        static readonly FieldInfo Pending = Scene.GetField("objectsForPlayerToSend", Hidden);
        static readonly FieldInfo Seen = Scene.GetField("sentOrIgnoredObjectIdsByTarget", Hidden);
        static readonly int[] Priority = Scene.GetField("PrioritySceneIds", Hidden)?.GetValue(null) as int[];

        static T Bind<T>(string name) where T : Delegate =>
            Scene.GetMethod(name, Hidden) is MethodInfo m ? (T)Delegate.CreateDelegate(typeof(T), m, false) : null;

        static readonly Func<SyncedObject, Vector3, float> Distance = Bind<Func<SyncedObject, Vector3, float>>("GetBoostedDistanceSqr");
        static readonly Func<SyncedObject, int> Tier = Bind<Func<SyncedObject, int>>("GetSendPriorityTier");
        delegate int CreatePrefab(SyncedObject item, string name, int owner, int id, Vector3 position, Quaternion rotation, int actor);
        static readonly CreatePrefab Prefab = Bind<CreatePrefab>("SendCreateObject");
        static readonly Func<int, int, int, int> Initialize = Bind<Func<int, int, int, int>>("SendCreateSceneObject");
        static readonly Func<SyncedObject, SyncedObject, int, int> Child =
            Bind<Func<SyncedObject, SyncedObject, int, int>>("SendChildObject");
        static readonly Func<int, IEnumerator> Native = Bind<Func<int, IEnumerator>>("SendSortedObjectsCoroutine");

        public static bool Available => Pending?.FieldType == typeof(Dictionary<int, List<SyncedObject>>) &&
            Seen?.FieldType == typeof(Dictionary<int, HashSet<int>>) && Priority != null && Distance != null &&
            Tier != null && Prefab != null && Initialize != null && Child != null && Native != null;

        readonly Dictionary<int, List<SyncedObject>> pending;
        readonly Dictionary<int, HashSet<int>> seen;
        readonly List<SyncedObject> objects;
        readonly HashSet<int> sent = new();
        readonly NetworkObjectManager world;
        readonly int actor, host;
        readonly IEnumerator stream;
        IEnumerator children;

        public SceneQueue(int actor, int host)
        {
            this.actor = actor;
            this.host = host;
            world = NetworkObjectManager.Instance;
            pending = (Dictionary<int, List<SyncedObject>>)Pending.GetValue(null);
            seen = (Dictionary<int, HashSet<int>>)Seen.GetValue(null);
            if (pending.ContainsKey(actor) || seen.ContainsKey(actor))
                throw new InvalidOperationException("scene request already active");
            objects = world.NetworkObjects.Values.Where(o => o != null && o.OwnerId == host).ToList();
            // The native immediate-send path may remove entries at any time between frames.
            stream = Select(objects.ToArray());
            pending.Add(actor, objects);
            seen.Add(actor, sent);
        }

        public bool Active => world != null && world == NetworkObjectManager.Instance &&
            pending.TryGetValue(actor, out var queue) && queue == objects &&
            seen.TryGetValue(actor, out var ids) && ids == sent;

        bool Live(SyncedObject obj) => obj != null && obj.gameObject != null && !obj.isChild &&
            !sent.Contains(obj.NetworkId) && obj.OwnerId == host &&
            world.NetworkObjects.TryGetValue(obj.NetworkId, out var current) && current == obj;

        IEnumerator Select(SyncedObject[] snapshot)
        {
            foreach (int id in Priority)
                if (world.NetworkObjects.TryGetValue(id, out var obj) && Live(obj) &&
                    obj.GetComponent<NetworkSceneId>()?.Id == id)
                    yield return obj;

            // Reuse a distance ordering until the requester moves 30 m. Score a bounded
            // slice at a time instead of rescanning every remaining object every 30 sends.
            var ranked = new SortedSet<(float distance, int index)>();
            var group = new List<(int tier, int order, int index)>(30);
            while (true)
            {
                var origin = world.NetworkObjects[actor].transform.position;
                ranked.Clear();
                for (int i = 0; i < snapshot.Length; i++)
                {
                    var item = snapshot[i];
                    if (Live(item)) ranked.Add((Distance(item, origin), i));
                    if ((i + 1) % 64 == 0) yield return null;
                }
                while (ranked.Count != 0)
                {
                    group.Clear();
                    while (group.Count < 30 && ranked.Count != 0)
                    {
                        var next = ranked.Min;
                        ranked.Remove(next);
                        if (Live(snapshot[next.index]))
                            group.Add((Tier(snapshot[next.index]), group.Count, next.index));
                    }
                    group.Sort();
                    foreach (var entry in group) yield return snapshot[entry.index];
                    if ((world.NetworkObjects[actor].transform.position - origin).sqrMagnitude >= 900f) break;
                }
                if (ranked.Count == 0) yield break;
            }
        }

        public bool Step()
        {
            if (!world.NetworkObjects.TryGetValue(actor, out var avatar) || avatar == null) return true;
            if (children != null && children.MoveNext()) return true;
            children = null;
            if (!stream.MoveNext())
            {
                Cancel();
                return false;
            }
            if (!(stream.Current is SyncedObject obj) || !Live(obj) || obj.GetComponent<EcoEntityContainer>() != null)
                return true;
            var scene = obj.GetComponent<NetworkSceneId>();
            if (scene != null) Initialize(scene.Id, host, actor);
            else
            {
                string name = NetworkUtility.ExtractFromBraces(obj.name);
                if (name.Length == 0) return true;
                Prefab(obj, name, host, obj.NetworkId, obj.transform.position, obj.transform.rotation, actor);
            }
            sent.Add(obj.NetworkId);
            if (obj.isParent) children = Children(obj);
            return true;
        }

        IEnumerator Children(SyncedObject parent)
        {
            if (parent == null) yield break;
            foreach (var child in parent.GetComponentsInChildren<SyncedObject>(true))
            {
                if (parent == null) yield break;
                if (child == null || child == parent || !child.isChild || child.NetworkId <= 0 ||
                    !sent.Add(child.NetworkId)) continue;
                Child(parent, child, actor);
                yield return new WaitForSeconds(.01f);
            }
        }

        public void Cancel()
        {
            if (pending.TryGetValue(actor, out var queue) && queue == objects) pending.Remove(actor);
            if (seen.TryGetValue(actor, out var ids) && ids == sent) seen.Remove(actor);
        }

        public void Resume()
        {
            if (Active) world.StartCoroutine(Remaining());
            else Cancel();
        }

        IEnumerator Remaining()
        {
            if (children != null) yield return children;
            if (!Active) yield break;
            objects.RemoveAll(obj => obj == null || sent.Contains(obj.NetworkId));
            yield return Native(actor);
        }
    }
}
