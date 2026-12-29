using System;
using System.Collections.Generic;
using Model.Entities;
using Photon.Client;
using UnityEngine;
using static PhoGa.NetworkEventIds;

namespace FoyCoop
{
    // Use Photon's typed values directly. A packet is a list of creates and their initial
    // building fields, never a container for arbitrary RPCs or a second deserializer.
    sealed class ScenePacket
    {
        const int Capacity = 960;
        const int MaxEvents = 36;
        const int MaxCreates = 12;
        readonly List<byte> codes = new(MaxEvents);
        readonly List<object> rows = new(MaxEvents);
        readonly Protocol wire = new Protocol18();
        int creates, bytes, currentId;
        byte previous;

        public int Count => codes.Count;
        public bool Full => creates >= MaxCreates || bytes >= 768 || Count >= MaxEvents - 6;
        public object[] Pack(int ticket, int sequence) =>
            new object[] { ticket, sequence, codes.ToArray(), rows.ToArray() };

        // A separate inventory or machine sync can split a create from its building status.
        // Only the last creation on this ticket can start an update in the next packet.
        void Remember(byte code, int id)
        {
            previous = code is CreateObjectEvent or InitSceneObjectEvent ? code : (byte)0;
            currentId = previous == 0 ? 0 : id;
        }

        public void Clear(bool sent)
        {
            codes.Clear();
            rows.Clear();
            creates = bytes = 0;
            Remember(sent ? previous : (byte)0, currentId);
        }

        static bool Finite(float n) => !float.IsInfinity(n) && !float.IsNaN(n);

        static bool Create(object[] data, int id, int host, bool prefab)
        {
            int n = prefab ? 5 : 2;
            if (data.Length < n || data.Length > n + 2 || !(data[1] is int owner) || owner != host) return false;
            if (prefab && (!(data[2] is string name) || name.Length is 0 or > 160 ||
                !(data[3] is Vector3 v) || !Finite(v.x) || !Finite(v.y) || !Finite(v.z) ||
                !(data[4] is Quaternion q) || !Finite(q.x) || !Finite(q.y) || !Finite(q.z) || !Finite(q.w)))
                return false;
            if (data.Length > n && data[n] is CGUID) n++;
            return data.Length == n || (data.Length == n + 1 && data[n] is int[] support &&
                support.Length == 2 && support[0] > 0 && support[0] != id && support[1] > 0 && support[1] != host);
        }

        static bool Placement(object field) => field is int or PlacementStatus &&
            Enum.IsDefined(typeof(PlacementStatus), field);

        static int Width(byte code, object[] data, int host, int current, byte last)
        {
            if (data.Length == 0 || !(data[0] is int id) || id <= 0) return 0;
            if (code is CreateObjectEvent or InitSceneObjectEvent)
                return Create(data, id, host, code == CreateObjectEvent) ? data.Length : 0;
            if (id != current) return 0;
            // BuildingSyncer reuses a ten-slot array. Only these prefixes are part of each update.
            return code switch
            {
                BuildingStatusChanged when last is CreateObjectEvent or InitSceneObjectEvent &&
                    data.Length >= 2 && data[1] is int or BuildingStatus &&
                    Enum.IsDefined(typeof(BuildingStatus), data[1]) => 2,
                BuildingPlacementStatusChanged when last == BuildingStatusChanged &&
                    data.Length >= 3 && Placement(data[1]) && Placement(data[2]) => 3,
                BuildingProgressChanged when last == BuildingPlacementStatusChanged &&
                    data.Length >= 2 && data[1] is float progress && Finite(progress) => 2,
                BuildingFlagsChanged when last == BuildingProgressChanged && data.Length >= 6 &&
                    data[1] is bool && data[2] is bool && data[3] is bool && data[4] is bool && data[5] is bool => 6,
                BuildingStructuralUpdate when last == BuildingFlagsChanged => 1,
                BuildingResourceContainerChanged when last == BuildingStructuralUpdate &&
                    data.Length == 2 && data[1] is object[] empty && empty.Length == 1 &&
                    empty[0] is int count && count == 0 => 2,
                _ => 0
            };
        }

        public bool Add(byte code, object[] data, int host)
        {
            bool create = code is CreateObjectEvent or InitSceneObjectEvent;
            if (Count >= MaxEvents || (create && creates >= MaxCreates)) return false;
            int width = Width(code, data, host, currentId, previous);
            if (width == 0) return false;
            var copy = new object[width];
            Array.Copy(data, copy, width);
            // Reserve 32 bytes for the outer arrays and two maximum-width integers.
            int size = 1 + wire.Serialize(copy).Length;
            if (bytes + size + 32 >= Capacity) return false;
            bytes += size;
            if (create) creates++;
            currentId = (int)copy[0];
            previous = code;
            rows.Add(copy);
            codes.Add(code);
            return true;
        }

        public bool Valid(object[] packet, int host, int ticket, int sequence)
        {
            if (packet.Length != 4 || !(packet[0] is int key) || key != ticket ||
                !(packet[1] is int index) || index != sequence || !(packet[2] is byte[] kinds) ||
                kinds.Length is 0 or > MaxEvents || !(packet[3] is object[] data) || data.Length != kinds.Length)
                return false;

            int id = currentId, count = 0;
            byte last = previous;
            for (int i = 0; i < kinds.Length; i++)
            {
                byte code = kinds[i];
                if (!(data[i] is object[] row) || row.Length == 0 ||
                    Width(code, row, host, id, last) != row.Length) return false;
                id = (int)row[0];
                if (code is CreateObjectEvent or InitSceneObjectEvent)
                {
                    if (++count > MaxCreates) return false;
                    for (int j = 0; j < i; j++)
                        if ((int)((object[])data[j])[0] == id) return false;
                }
                last = code;
            }
            // Only measure a bounded set of known values. No untrusted nested decoding.
            if (wire.Serialize(packet).Length >= Capacity) return false;
            Remember(last, id);
            return true;
        }
    }
}
