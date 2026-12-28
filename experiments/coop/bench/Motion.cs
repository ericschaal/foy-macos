using System;
using System.Reflection;
using PhoGa;
using Photon.Client;
using UnityEngine;

sealed class Motion
{
    const int Id = 1;
    readonly PhysicsMotorSyncer sync;

    public Motion()
    {
        var go = new GameObject("remote motor");
        var item = go.AddComponent<SyncedObject>();
        item.NetworkId = Id;
        item.OwnerId = 1;
        sync = go.AddComponent<PhysicsMotorSyncer>();
        sync.motorToSync = go.AddComponent<PhysicsMotor>();
    }

    // At 5 Hz, each metre of travel identifies one sample without adding a wire field.
    public static object[] Sample(int seq) => new object[] {
        Id, new Vector3 { x = seq }, Vector3.zero, new Vector3 { x = 1 }, new Vector3 { x = 5 }, 5f
    };

    public int Receive(EventData e)
    {
        Vector3 Desired(string name) => (Vector3)typeof(PhysicsMotorSyncer)
            .GetField(name, BindingFlags.Instance | BindingFlags.NonPublic).GetValue(sync);
        var data = (object[])e.CustomData;
        if (e.Code != 5 || (int)data[0] != Id || !sync.ReceiveEvent(e, data))
            throw new InvalidOperationException("movement event rejected");
        float x = Desired("desiredPos").x;
        if (x != ((Vector3)data[1]).x || x != (int)x || x < 0 || Desired("desiredInput").x != 1
            || Desired("desiredVelo").x != 5 || sync.motorToSync.moverSpeed != 5)
            throw new InvalidOperationException("incorrect decoded movement");
        return (int)x;
    }

    delegate void Smooth(float dt, float strength, float target, ref Vector3 error, ref Vector3 move);

    public static void Check()
    {
        _ = new FixtureClient(local: 2);
        var motion = new Motion();
        var e = new EventData { Code = 5 };
        e.Parameters.Add(e.CustomDataKey, Sample(7));
        if (motion.Receive(e) != 7 || motion.sync.ReceiveEvent(e, new object[] { Id }))
            throw new InvalidOperationException("movement decoder");
        var data = (object[])e.CustomData;
        // Turning players send Euler angles in degrees. Check the game's decoded pose.
        data[2] = new Vector3 { x = 90, y = 180, z = 90 };
        motion.Receive(e);
        var rotation = (Quaternion)typeof(PhysicsMotorSyncer)
            .GetField("desiredRot", BindingFlags.Instance | BindingFlags.NonPublic).GetValue(motion.sync);
        if (!(MathF.Abs(rotation.x - .5f) < 1e-5f && MathF.Abs(rotation.y - .5f) < 1e-5f
            && MathF.Abs(rotation.z + .5f) < 1e-5f && MathF.Abs(rotation.w - .5f) < 1e-5f))
            throw new InvalidOperationException("movement rotation");
        FixtureClient.Unbind();

        var smooth = typeof(RemoteRigidbodyShifterForceTorque)
            .GetMethod("SmoothingExponential", BindingFlags.Static | BindingFlags.NonPublic).CreateDelegate<Smooth>();
        Vector3 once = Vector3.one, twice = once, step = default;
        smooth(0.04f, 10, 1, ref once, ref step);
        if (once.x <= 0 || once.x >= 1 || MathF.Abs(once.x + step.x - 1) > 1e-6f)
            throw new InvalidOperationException("movement correction");
        smooth(0.02f, 10, 1, ref twice, ref step);
        smooth(0.02f, 10, 1, ref twice, ref step);
        if (MathF.Abs(once.x - twice.x) > 1e-6f) throw new InvalidOperationException("movement time step");
        Console.WriteLine("Movement decoder and exponential smoothing passed.");
    }
}
