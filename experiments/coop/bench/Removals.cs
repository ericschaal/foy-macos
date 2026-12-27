using System;
using System.Collections.Generic;
using System.Linq;
using System.Reflection;
using PhoGa;
using Photon.Client;
using UnityEngine;
using Obj = UnityEngine.Object;

// Only the Unity object lifetime is simulated. The game resolves and removes the IDs.
sealed class Removals
{
    const int First = 2000;
    readonly int count;
    readonly HashSet<GameObject> targets = new();
    readonly HashSet<int> controls = new();
    public bool Received { get; private set; }
    public int Scans { get; private set; }

    public Removals(int rows, bool mixed = false)
    {
        count = rows;
        typeof(NetworkObjectManager).GetProperty("Instance").SetValue(null, new NetworkObjectManager());
        var idField = typeof(NetworkSceneId).GetField("id", BindingFlags.Instance | BindingFlags.NonPublic);
        void Add(int id, bool register, bool remove)
        {
            var obj = new GameObject("synthetic");
            var entry = obj.AddComponent<NetworkSceneId>();
            idField.SetValue(entry, id);
            if (register) NetworkSceneId.RegisterIfMissing(entry);
            if (remove) targets.Add(obj);
            else controls.Add(id);
            Obj.Loaded.Add(entry);
        }
        Add(First - 1, true, false);
        Add(First + rows, false, false);
        for (int i = 0; i < rows; ++i)
            if (!mixed || i % 4 < 2)
                Add(First + i, !mixed || i % 4 == 0, true);
    }

    public void Receive(EventData evt, bool repeat = false)
    {
        var rows = (object[])evt.CustomData;
        if (Received != repeat || evt.Code != 153 || rows.Length != count)
            throw new Exception("missing or duplicate removal snapshot");
        for (int i = 0; i < count; ++i)
        {
            var row = (object[])rows[i];
            if (row.Length != 2 || (int)row[0] != First + i || ((Vector3)row[1]).x != i)
                throw new Exception("removal payload changed");
        }
        int before = Obj.ScanCount;
        if (!NetworkEventHandlerObjects.TryHandleEvent(evt)) throw new Exception("removal rejected");
        Scans = Obj.ScanCount - before;
        if (targets.Count != Obj.Removed.Count || !targets.SetEquals(Obj.Removed.Cast<GameObject>()))
            throw new Exception("incorrect or repeated removal");
        if (targets.Count == count && Scans != 0) throw new Exception("unexpected registry miss");
        foreach (var target in targets) Finish(target.GetComponent<NetworkSceneId>());
        targets.Clear();
        Obj.Removed.Clear();
        if (Obj.Loaded.Count != controls.Count || !controls.SetEquals(Obj.Loaded.Cast<NetworkSceneId>().Select(e => e.Id)))
            throw new Exception("unrelated scene object removed");
        Received = true;
    }

    static void Finish(NetworkSceneId entry)
    {
        typeof(NetworkSceneId).GetMethod("OnDestroy", BindingFlags.NonPublic | BindingFlags.Instance)
            .Invoke(entry, null);
        Obj.Loaded.Remove(entry);
        if (NetworkSceneId.TryGet(entry.Id, out _)) throw new Exception("stale scene ID");
    }

    public void Unload()
    {
        foreach (var entry in Obj.Loaded.Cast<NetworkSceneId>().ToArray()) Finish(entry);
    }

    public static void Check(int rows)
    {
        var snapshot = new EventData { Code = 153 };
        snapshot.Parameters.Add(snapshot.CustomDataKey, Pacing.Removals(rows));
        foreach (bool mixed in new[] { false, true })
        {
            var scene = new Removals(rows, mixed);
            int expected = scene.targets.Count;
            scene.Receive(snapshot);
            int first = scene.Scans;
            scene.Receive(snapshot, true);
            Console.WriteLine($"removals rows={rows} removed={expected} controls=2 scans={first} repeatScans={scene.Scans}");
            scene.Unload();
        }
    }
}
