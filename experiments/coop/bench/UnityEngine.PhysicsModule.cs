namespace UnityEngine;

public class Collider : Component {}
public struct RaycastHit {}

public class Rigidbody : Component
{
    public bool isKinematic { get; set; }
    public bool useGravity { get; set; } = true;
    public Vector3 position { get; set; }
    public Quaternion rotation { get; set; } = Quaternion.identity;
    public Vector3 velocity { get; set; }
    public Vector3 angularVelocity { get; set; }
    bool sleeping;
    public bool IsSleeping() => sleeping;
    public void Sleep() => sleeping = true;
    public void WakeUp() => sleeping = false;
}
