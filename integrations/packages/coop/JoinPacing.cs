using System;
using System.Collections;
using System.Reflection;
using System.Runtime.CompilerServices;
using PhoGa;
using Photon.Client;
using UnityEngine;

namespace FoyCoop
{
    // One flow per game session. Start over if the same actor joins a new scene.
    sealed class JoinPacing
    {
        static readonly FieldInfo Sessions = typeof(ReliableQueueDelayManager)
            .GetField("stateByTargetPlayer", BindingFlags.NonPublic | BindingFlags.Instance);
        static readonly FieldInfo Wait = Sessions?.FieldType.GetGenericArguments()[1].GetField("CurrentWaitMultiplier");
        readonly ConditionalWeakTable<object, Flow> flows = new();
        double lastDrain = double.NegativeInfinity;

        public void Drained(double now) => lastDrain = now;

        public object[] Send(byte code, int actor, object[] data, PhotonPeer peer)
        {
            if (code == NetworkEventIds.JoinSyncPingRequestEvent)
                Ping(actor, data, peer);
            else if (data.Length == 2 && Time.realtimeSinceStartupAsDouble - lastDrain > .05)
            {
                // A ping normally leads a burst. Only report pressure that survives between frames.
                int queued = peer.QueuedIncomingCommands;
                if (queued > 0) return new object[] { data[0], data[1], (byte)Math.Min(255, queued) };
            }
            return data;
        }

        static object Session(int actor)
        {
            var manager = ReliableQueueDelayManager.Instance;
            return manager == null ? null : ((IDictionary)Sessions.GetValue(manager))[actor];
        }

        public void Reply(int actor, object data)
        {
            if (data is object[] reply && reply.Length >= 2 && reply[0] is int sequence && reply[1] is float sent &&
                Session(actor) is object session && flows.TryGetValue(session, out var flow) &&
                flow.Sequence == sequence && flow.Sent == sent && !flow.Answered)
            {
                flow.Answered = true;
                flow.Clear = reply.Length == 2;
            }
        }

        void Ping(int actor, object[] ping, PhotonPeer peer)
        {
            if (ping.Length != 2 || !(ping[0] is int sequence) || !(ping[1] is float sent) ||
                !(Session(actor) is object session)) return;
            var flow = flows.GetOrCreateValue(session);
            int retries = peer.Stats.UdpReliableCommandsResent;
            if (flow.Answered && ReliableQueueDelayManager.TryGetLastRttMsForTarget(actor, out int ms))
            {
                flow.Minimum = Math.Min(flow.Minimum, ms);
                // The game backs off on a 50 ms spike, but its three-sample average can
                // forget the spike before it observes an equally large improvement.
                if (flow.Clear && retries == flow.Retries && peer.QueuedOutgoingCommands == 0 &&
                    ms - flow.Minimum < 50)
                {
                    if (++flow.Healthy >= 2)
                    {
                        var manager = ReliableQueueDelayManager.Instance;
                        int current = (int)Wait.GetValue(session);
                        int reduced = Math.Max(manager.MinWait, current - manager.WaitStepPerUpdate);
                        if (reduced < current) Wait.SetValue(session, reduced);
                        flow.Healthy = 0;
                    }
                }
                else flow.Healthy = 0;
            }
            else flow.Healthy = 0;
            flow.Sequence = sequence;
            flow.Sent = sent;
            flow.Retries = retries;
            flow.Answered = flow.Clear = false;
        }

        sealed class Flow
        {
            public int Minimum = int.MaxValue;
            public int Sequence, Retries, Healthy;
            public float Sent;
            public bool Answered, Clear;
        }
    }
}
