using System;
using System.Collections;
using System.Collections.Generic;
using System.Linq;
using System.Reflection;
using PhoGa;
using UnityEngine;

namespace FoyCoop
{
    // Bind once to the pinned game. Ownership transfers, supporting floors and parent
    // flushes must see exactly the same queues as the scene sender.
    sealed class SceneQueue
    {
        const BindingFlags Hidden = BindingFlags.Static | BindingFlags.NonPublic;
        static readonly Type Scene = typeof(NetworkSceneManager);
        static readonly FieldInfo Pending = Scene.GetField("objectsForPlayerToSend", Hidden);
        static readonly FieldInfo Seen = Scene.GetField("sentOrIgnoredObjectIdsByTarget", Hidden);
        static readonly MethodInfo Prioritize = Scene.GetMethod("ExtractPriorityObjects", Hidden);
        static readonly MethodInfo Send = Scene.GetMethod("SendPriorityThenSortedObjectsCoroutine", Hidden);
        public static bool Available => Pending?.FieldType == typeof(Dictionary<int, List<SyncedObject>>) &&
            Seen?.FieldType == typeof(Dictionary<int, HashSet<int>>) && Prioritize != null && Send != null;

        readonly Dictionary<int, List<SyncedObject>> pending;
        readonly Dictionary<int, HashSet<int>> seen;
        readonly List<SyncedObject> objects;
        readonly HashSet<int> sent = new();
        readonly NetworkObjectManager world;
        readonly int actor;
        readonly IEnumerator stream;
        IEnumerator phase;

        public SceneQueue(int actor, int host)
        {
            this.actor = actor;
            world = NetworkObjectManager.Instance;
            pending = (Dictionary<int, List<SyncedObject>>)Pending.GetValue(null);
            seen = (Dictionary<int, HashSet<int>>)Seen.GetValue(null);
            if (pending.ContainsKey(actor) || seen.ContainsKey(actor))
                throw new InvalidOperationException("scene request already active");
            objects = world.NetworkObjects.Values.Where(o => o != null && o.OwnerId == host && o.gameObject != null).ToList();
            var priority = Prioritize.Invoke(null, new object[] { objects });
            stream = (IEnumerator)Send.Invoke(null, new object[] { actor, priority });
            pending.Add(actor, objects);
            seen.Add(actor, sent);
        }

        public bool Active => world != null && world == NetworkObjectManager.Instance &&
            pending.TryGetValue(actor, out var queue) && queue == objects &&
            seen.TryGetValue(actor, out var ids) && ids == sent;

        public bool Step()
        {
            while (phase == null || !phase.MoveNext())
            {
                if (!stream.MoveNext()) return false;
                phase = (IEnumerator)stream.Current;
            }
            return true;
        }

        public void Cancel()
        {
            if (pending.TryGetValue(actor, out var queue) && queue == objects) pending.Remove(actor);
            if (seen.TryGetValue(actor, out var ids) && ids == sent) seen.Remove(actor);
        }

        // If a guest stops acknowledging batches, resume native delays at the next unsent object.
        public void Resume()
        {
            if (Active) world.StartCoroutine(Remaining());
            else Cancel();
        }

        IEnumerator Remaining()
        {
            if (phase != null) yield return phase;
            yield return stream;
        }
    }
}
