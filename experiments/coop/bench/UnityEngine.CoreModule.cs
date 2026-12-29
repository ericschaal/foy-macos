// Minimal Unity lifecycle for the console test. There is no scene, UI or game loop.
using System;
using System.Collections;
using System.Collections.Generic;
using System.Linq;

namespace UnityEngine
{
    public class Object
    {
        public static bool operator ==(Object a, Object b) => ReferenceEquals(a, b);
        public static bool operator !=(Object a, Object b) => !ReferenceEquals(a, b);
        public static implicit operator bool(Object a) => a != null;
        public static void DontDestroyOnLoad(Object a) {}
        public string name { get; set; }
        public static readonly List<Object> Loaded = new();
        public static readonly List<Object> Removed = new();
        public static void Destroy(Object a)
        {
            // Photon releases its own component on disconnect, independently of scene removals.
            if (a is Component && a.GetType().FullName == "Photon.Realtime.ConnectionHandler") return;
            if (a is not GameObject) throw new Exception("Unexpected object kind");
            Removed.Add(a);
        }
        public static int ScanCount;
        public static T[] FindObjectsOfType<T>(bool includeInactive)
        {
            if (typeof(T).Name != "NetworkSceneId" || !includeInactive) throw new Exception("Unexpected search");
            ScanCount++;
            return Loaded.Cast<T>().ToArray();
        }
        public static T[] FindObjectsOfType<T>() => Array.Empty<T>();
        public override bool Equals(object obj) => ReferenceEquals(this, obj);
        public override int GetHashCode() => base.GetHashCode();
        public int GetInstanceID() => GetHashCode();
        public HideFlags hideFlags { get; set; }
    }

    public enum HideFlags { None }
    public class Component : Object
    {
        public T GetComponent<T>() => gameObject == null ? default(T) : gameObject.GetComponent<T>();
        public GameObject gameObject { get; set; }
        public Transform transform => gameObject.transform;
        public T[] GetComponents<T>() => gameObject.GetComponents<T>();
        public T[] GetComponentsInChildren<T>(bool includeInactive) => gameObject.Subtree<T>().ToArray();
        public void GetComponentsInChildren<T>(bool includeInactive, List<T> results)
        {
            results.Clear();
            results.AddRange(gameObject.Subtree<T>());
        }
    }
    public class Behaviour : Component
    {
        public bool enabled { get; set; } = true;
        public bool isActiveAndEnabled => enabled;
    }
    public class YieldInstruction {}
    public class WaitForSeconds : YieldInstruction
    {
        public readonly float Seconds;
        public WaitForSeconds(float seconds) => Seconds = seconds;
    }
    public class Coroutine : YieldInstruction {}
    public class MonoBehaviour : Behaviour
    {
        public IEnumerator Routine;
        public Coroutine StartCoroutine(IEnumerator routine)
        {
            Routine = routine;
            return new Coroutine();
        }
    }

    public class Transform : Component
    {
        public Vector3 position { get; set; }
        public Quaternion rotation { get; set; } = Quaternion.identity;
    }
    public class GameObject : Object
    {
        readonly Dictionary<Type, Component> components = new();
        public static GameObject Pump;
        public GameObject(string name) { if (name == "FoY co-op receive pump") Pump = this; }
        public GameObject(string name, params Type[] types) { foreach (var t in types) Add(t); }
        public Transform transform { get; } = new Transform();
        public readonly List<GameObject> Children = new();
        public T[] GetComponents<T>() => components.Values.OfType<T>().ToArray();
        internal IEnumerable<T> Subtree<T>() =>
            components.Values.OfType<T>().Concat(Children.SelectMany(c => c.Subtree<T>()));
        Component Add(Type t)
        {
            var c = (Component)Activator.CreateInstance(t);
            c.gameObject = this;
            return components[t] = c;
        }
        public T AddComponent<T>() => (T)(object)Add(typeof(T));
        public T GetComponent<T>()
        {
            foreach (var c in components.Values) if (c is T result) return result;
            return default(T);
        }
        public bool activeInHierarchy => true;
    }

    public enum NetworkReachability { NotReachable, ReachableViaCarrierDataNetwork, ReachableViaLocalAreaNetwork }
    public static class Application
    {
        public static bool isPlaying => true;
        public static NetworkReachability internetReachability => NetworkReachability.ReachableViaLocalAreaNetwork;
    }
    public enum RuntimeInitializeLoadType { BeforeSceneLoad = 1 }
    public class RuntimeInitializeOnLoadMethodAttribute : Attribute
    {
        public RuntimeInitializeOnLoadMethodAttribute(RuntimeInitializeLoadType t) {}
    }
    public static class Time
    {
        public static float time { get; set; }
        public static float unscaledTime => time;
        public static double ClockOffset;
        public static double realtimeSinceStartupAsDouble => ClockOffset +
            System.Diagnostics.Stopwatch.GetTimestamp() / (double)System.Diagnostics.Stopwatch.Frequency;
        public static float realtimeSinceStartup => time;
    }
    public static class Debug
    {
        public static void Log(object value) => Console.Error.WriteLine(value);
        public static void LogWarning(object value) => Log(value);
        public static void LogWarning(object value, Object context) => Log(value);
        public static void LogError(object value) => Log(value);
        public static void LogError(object value, Object context) => Log(value);
    }
    public struct Vector3
    {
        public float x, y, z;
        public static Vector3 one => new Vector3 { x = 1, y = 1, z = 1 };
        public static Vector3 operator *(Vector3 v, float n) =>
            new Vector3 { x = v.x * n, y = v.y * n, z = v.z * n };
        public static Vector3 zero => default;
        public static bool operator ==(Vector3 a, Vector3 b) => (a - b).sqrMagnitude < 1e-10f;
        public static bool operator !=(Vector3 a, Vector3 b) => !(a == b);
        public override bool Equals(object obj) => obj is Vector3 v && x == v.x && y == v.y && z == v.z;
        public override int GetHashCode() => HashCode.Combine(x, y, z);
        public static Vector3 operator -(Vector3 a, Vector3 b) =>
            new Vector3 { x = a.x - b.x, y = a.y - b.y, z = a.z - b.z };
        public float sqrMagnitude => x * x + y * y + z * z;
        public static float Distance(Vector3 a, Vector3 b) => MathF.Sqrt((a - b).sqrMagnitude);
    }
    public struct Vector2 { public float x, y; }
    public struct Quaternion
    {
        public float x, y, z, w;
        public static Quaternion identity => new Quaternion { w = 1 };
        public static bool operator ==(Quaternion a, Quaternion b) =>
            a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w > 1f - 1e-6f;
        public static bool operator !=(Quaternion a, Quaternion b) => !(a == b);
        public override bool Equals(object obj) => obj is Quaternion q && x == q.x && y == q.y && z == q.z && w == q.w;
        public override int GetHashCode() => HashCode.Combine(x, y, z, w);
        public static Quaternion Euler(Vector3 v) => Euler(v.x, v.y, v.z);
        public static Quaternion Euler(float x, float y, float z)
        {
            // Unity applies Z, X, Y, matching roll, pitch, yaw in System.Numerics.
            const float radians = MathF.PI / 180;
            var q = System.Numerics.Quaternion.CreateFromYawPitchRoll(y * radians, x * radians, z * radians);
            return new Quaternion { x = q.X, y = q.Y, z = q.Z, w = q.W };
        }
    }

    public static class Mathf
    {
        public static int Max(int a, int b) => Math.Max(a, b);
        public static float Max(float a, float b) => Math.Max(a, b);
        public static int Min(int a, int b) => Math.Min(a, b);
        public static float Min(float a, float b) => Math.Min(a, b);
        public static int Clamp(int x, int a, int b) => Math.Clamp(x, a, b);
        public static float Exp(float n) => MathF.Exp(n);
        public static float Clamp01(float n) => Math.Clamp(n, 0f, 1f);
        public static float Sqrt(float n) => MathF.Sqrt(n);
        public static int RoundToInt(float n) => (int)MathF.Round(n);
        public static float Ceil(float n) => MathF.Ceiling(n);
        public static float Clamp(float n, float min, float max) => Math.Clamp(n, min, max);
    }

    public struct Color
    {
        public float r, g, b, a;
        public Color(float r, float g, float b, float a) => (this.r, this.g, this.b, this.a) = (r, g, b, a);
    }
}

namespace UnityEngine.SceneManagement { public struct Scene {} }
