// Isolated player tests using the public Unity APIs. No game code is loaded.
using System;
using System.Collections;
using System.IO;
using UnityEngine;

namespace Renderer
{
    public sealed partial class IslandView
    {
        static int ProbeRead(Mesh mesh)
        {
            if (!mesh.isReadable || mesh.subMeshCount == 0) return 0;
            Mesh clone = Instantiate(mesh);
            try
            {
                var triangles = clone.GetTriangles(0);
                foreach (var index in triangles)
                    if (index < 0 || index >= mesh.vertexCount) return 0;
                return clone.vertices.Length == mesh.vertexCount ? triangles.Length : 0;
            }
            finally { Destroy(clone); }
        }

        static int ProbeCollider(Mesh mesh, GameObject root)
        {
            root.transform.localScale = new Vector3(1, 1.5f, 1);
            var child = new GameObject("Rotated collider");
            child.transform.SetParent(root.transform, false);
            child.transform.localRotation = Quaternion.Euler(0, 0, 20);
            MeshCollider collider = child.AddComponent<MeshCollider>();
            collider.sharedMesh = mesh;
            Physics.SyncTransforms();
            Bounds bounds = collider.bounds;
            if (!collider.sharedMesh || !(bounds.extents.sqrMagnitude > 0)) return 0;
            float distance = bounds.extents.magnitude * 2;
            Vector3[] axes = { Vector3.right, Vector3.up, Vector3.forward };
            for (int i = 0; i < axes.Length; ++i)
            {
                Vector3 u = Vector3.Scale(axes[(i+1)%3], bounds.extents);
                Vector3 v = Vector3.Scale(axes[(i+2)%3], bounds.extents);
                for (int k = 0; k < 2; ++k)
                {
                    Vector3 direction = k == 0 ? axes[i] : -axes[i];
                    for (int a = -4; a <= 4; ++a)
                        for (int b = -4; b <= 4; ++b)
                        {
                            Vector3 point = bounds.center + u * (.21f*a) + v * (.21f*b);
                            var ray = new Ray(point - distance * direction, direction);
                            if (collider.Raycast(ray, out var hit, 2 * distance) && hit.distance > 0) return 1;
                        }
                }
            }
            return 0;
        }

        static int ProbeCloth(Mesh mesh, GameObject root)
        {
            var skin = root.AddComponent<SkinnedMeshRenderer>();
            skin.sharedMesh = mesh;
            skin.updateWhenOffscreen = true;
            var cloth = root.AddComponent<Cloth>();
            Vector3[] points = cloth.vertices;
            if (points == null || points.Length > mesh.vertexCount) return 0;
            foreach (var point in points)
                if (!float.IsFinite(point.sqrMagnitude)) return 0;
            return points.Length;
        }

        static int ProbeParticle(Mesh mesh, GameObject root)
        {
            var system = root.AddComponent<ParticleSystem>();
            system.Stop(true, ParticleSystemStopBehavior.StopEmittingAndClear);
            var shape = system.shape;
            shape.enabled = true;
            shape.shapeType = ParticleSystemShapeType.Mesh;
            shape.mesh = mesh;
            system.Emit(16);
            var particles = new ParticleSystem.Particle[16];
            int count = system.GetParticles(particles);
            for (int i = 0; i < count; ++i)
                if (!float.IsFinite(particles[i].position.sqrMagnitude)) return 0;
            return count == particles.Length ? count : 0;
        }

        IEnumerator CheckMeshes()
        {
            string path = Path.Combine(Application.streamingAssetsPath, "mesh-cases.tsv");
            if (!File.Exists(path))
            {
                Debug.LogError("Missing mesh case inventory");
                yield break;
            }
            int total = 0, changes = 0, passed = 0;
            foreach (string line in File.ReadAllLines(path))
            {
                string[] fields = line.Split('\t');
                var mesh = Resources.Load<Mesh>(fields[0]);
                int expected = int.Parse(fields[1], Inv);
                bool ok = mesh && mesh.vertexCount == expected && expected > 0;
                ++total;
                if (fields[3] == "1") ++changes;
                foreach (string role in fields[2].Split(','))
                {
                    var root = new GameObject("Mesh validation");
                    root.transform.position = new Vector3(0, -1000, 0);
                    int result = 0;
                    try
                    {
                        if (mesh)
                        {
                            if (role == "read") result = ProbeRead(mesh);
                            if (role == "collider") result = ProbeCollider(mesh, root);
                            if (role == "cloth") result = ProbeCloth(mesh, root);
                            if (role == "particle") result = ProbeParticle(mesh, root);
                        }
                    }
                    catch (Exception ex) { Debug.LogException(ex); }
                    finally
                    {
                        root.SetActive(false);
                        Destroy(root);
                    }
                    Debug.Log($"MeshCheck key={fields[0]} role={role} changed={fields[3]} expected={expected} vertices={mesh?.vertexCount} result={result}");
                    ok &= result > 0;
                }
                if (ok) ++passed;
                else Debug.LogError($"Mesh validation failed for {fields[0]}");
                if (total % 8 == 0) yield return null;
            }
            Debug.Log($"MeshChecks total={total} passed={passed} converted={changes}");
            if (total == 0 || passed != total) Debug.LogError("Incomplete mesh validation");
        }
    }
}
