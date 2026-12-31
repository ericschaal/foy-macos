using System.Collections.Generic;
using Common.Islander;
using Model;
using Model.Entities;
using UnityEngine;

namespace FoyAutoLights
{
    public sealed class AutoLights : MonoBehaviour
    {
        static bool installed;
        readonly HashSet<long> handled = new();
        bool? night;
        double nextCheck;

        [RuntimeInitializeOnLoadMethod(RuntimeInitializeLoadType.BeforeSceneLoad)]
        public static void Boot()
        {
            if (installed) return;
            installed = true;
            var root = new GameObject("FoY automatic lights");
            DontDestroyOnLoad(root);
            root.AddComponent<AutoLights>();
            Debug.Log("[FoyAutoLights] Enabled");
        }

        internal void LateUpdate()
        {
            var clock = GameSceneManager.GameWasLoaded && GameManagerAdapter.Alive
                ? GameManagerAdapter.Instance.TimeSystem : null;
            if (clock == null || !clock.IsInit || clock.TransitionPause || LoadManager.RestoringFromSave)
            {
                night = null;
                return;
            }

            bool dark = !clock.LightDayTime();
            double now = Time.realtimeSinceStartupAsDouble;
            // Catch dawn and dusk even during sleep. Check for new lamps once a second.
            if (night != dark)
            {
                night = dark;
                handled.Clear();
            }
            else if (now < nextCheck) return;
            nextCheck = now + 1;

            foreach (var lamp in CampfireBehavior.Instances)
            {
                if (lamp == null || lamp.FuelType != FuelType.OilFuel || !lamp.Time.IsOnline) continue;
                var entity = lamp.Owner;
                // Fixed scene lights include the temple maze and Iron Island.
                if (entity.IsPersistent && lamp.GetComponentInParent<ArkComponent>() == null) continue;
                if (GameManagerAdapter.IsCoopMode)
                {
                    var sync = lamp.SyncedObject;
                    if (sync == null || !sync.ready || !sync.IsOwner) continue;
                }

                long id = entity.EntityRuntimeUniqueId;
                if (dark && lamp.Fuel <= 0)
                {
                    handled.Remove(id);
                    continue;
                }
                // Leave manual switches and weather extinguishes alone until the next change.
                if (!handled.Add(id) || lamp.IsOn == dark) continue;
                if (dark) lamp.TurnOn();
                else lamp.TurnOff();
            }
        }
    }
}
