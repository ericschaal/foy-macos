using System;
using System.Collections.Generic;
using System.Linq.Expressions;
using System.Reflection;
using PhoGa;
using UnityEngine;

namespace FoyCoop
{
    // The owner checks displacement in Update. A newly falling item can be well
    // inside the 50 cm network threshold and still carry three seconds of rest.
    [DefaultExecutionOrder(-100)]
    sealed class RestCheck : MonoBehaviour
    {
        const BindingFlags Instance = BindingFlags.Instance | BindingFlags.NonPublic;
        static readonly object Moving = -1f;
        Func<PositionSyncer, float> nextCheck;
        FieldInfo registered, stillSince;

        void Awake()
        {
            try
            {
                registered = typeof(PositionSyncerManager).GetField("positionSyncers", Instance);
                stillSince = typeof(PositionSyncer).GetField("ownerStillSince", Instance);
                if (registered?.FieldType != typeof(List<PositionSyncer>) || stillSince?.FieldType != typeof(float))
                    throw new MissingFieldException();
                // Reading the due time via GetValue would box a float per object per frame.
                var sync = Expression.Parameter(typeof(PositionSyncer));
                nextCheck = Expression.Lambda<Func<PositionSyncer, float>>(
                    Expression.Field(sync, "nextTimeCheckMin"), sync).Compile();
            }
            catch (Exception e)
            {
                enabled = false;
                Debug.LogWarning("[FoyCoop] Motion check disabled after " + e.GetType().Name);
            }
        }

        void Update()
        {
            var manager = PositionSyncerManager.Instance;
            if (manager == null || !manager.isActiveAndEnabled || !PhotonNetworkManager.IsInRoom) return;
            float now = Time.time;
            foreach (var sync in (List<PositionSyncer>)registered.GetValue(manager))
            {
                if (now < nextCheck(sync)) continue;
                // Remote syncers never advance this timer. Skip them before touching Unity physics.
                var item = sync.mySyncedObject;
                if (item == null || !item.IsOwner) continue;
                var body = sync.GetComponent<Rigidbody>();
                if (body == null || body.IsSleeping() || body.isKinematic || !body.useGravity ||
                    body.velocity.sqrMagnitude * .5f <= body.sleepThreshold) continue;
                if (SceneSender.Loose(item)) stillSince.SetValue(sync, Moving);
            }
        }
    }
}
