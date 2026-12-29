using System.Reflection;
using Game;
using Model.Entities;
using UnityEngine;

namespace FoyCoop
{
    [DefaultExecutionOrder(-100)]
    sealed class BedExit : MonoBehaviour
    {
        const int Buildings = 1 << 30;
        const BindingFlags Hidden = BindingFlags.Instance | BindingFlags.NonPublic;
        static readonly FieldInfo Follow = typeof(PlayerController).GetField("_followLocomotion", Hidden);
        static readonly FieldInfo Offset = typeof(RestViewPointSettings).GetField("_exitOffset", Hidden);
        SleepingPlaceBehaviour bed;
        RestViewPointSettings view;
        Vector3 original;

        void LateUpdate()
        {
            var current = SleepingPlaceBehaviour.Current;
            if (ReferenceEquals(current, bed)) return;
            Restore();
            bed = current;
            if (bed == null || Offset?.FieldType != typeof(Vector3)) return;
            var player = PlayerController.Instance;
            if (player == null || Follow?.GetValue(player) is not FollowLocomotion motion ||
                motion.TransitionDuration <= 0 || !motion.Pivot) return;
            var point = motion.Pivot.GetComponentInParent<RestViewPointSettings>();
            if (point == null || point.GetComponentInParent<SleepingPlaceBehaviour>() != bed) return;

            // The standing motor probes for ground from two metres above the bed exit.
            var feet = point.ExitPosition;
            foreach (var hit in Physics.OverlapCapsule(feet, feet + Vector3.up * 2f, player.Radius,
                         Buildings, QueryTriggerInteraction.Ignore))
            {
                var id = hit.GetComponentInParent<IdComponent>()?.Value;
                if (id != "HOUSE_T1_ROOF_45" && id != "HOUSE_T2_ROOF_45") continue;
                // Let FinishRest release the player at the spot they stood on before lying down.
                original = (Vector3)Offset.GetValue(point);
                Offset.SetValue(point, point.transform.InverseTransformPoint(motion.StartPosition));
                view = point;
                break;
            }
        }

        void OnDisable() => Restore();

        void Restore()
        {
            if (view != null) Offset.SetValue(view, original);
            view = null;
            bed = null;
        }
    }
}
