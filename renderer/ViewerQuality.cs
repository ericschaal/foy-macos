using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.CompilerServices;
using GPUInstancer;
using UnityEngine;

namespace Renderer
{
    public sealed partial class IslandView
    {
#pragma warning disable CS0649 // Filled by JsonUtility from the extracted graphics settings.
        [Serializable]
        sealed class ViewerQuality
        {
            public string name;
            public bool lowMemory, detailShadows;
            public int mipLimit, anisotropy, shadowResolution, antialiasingMode;
            public float shadowDistance, detailDistanceScale;
        }
#pragma warning restore CS0649

        ViewerQuality quality;

        void ConfigureViewerQuality()
        {
            quality = Array.Find(profile.qualityPresets ?? Array.Empty<ViewerQuality>(),
                                 p => p != null && p.lowMemory == lowMemory);
            if (quality == null || string.IsNullOrEmpty(quality.name) || quality.mipLimit < 0 ||
                quality.shadowDistance < 0 || quality.detailDistanceScale < 0)
                throw new InvalidDataException("Invalid viewer quality preset");

            QualitySettings.shadowDistance = quality.shadowDistance;
            QualitySettings.shadowResolution = (ShadowResolution)quality.shadowResolution;
            QualitySettings.anisotropicFiltering = (AnisotropicFiltering)quality.anisotropy;
            QualitySettings.globalTextureMipmapLimit = quality.mipLimit;
            Shader.SetGlobalFloat("_MegaMipLevelBias", QualitySettings.globalTextureMipmapLimit);
            Debug.Log($"Viewer quality preset={quality.name} mip={QualitySettings.globalTextureMipmapLimit} anisotropy={QualitySettings.anisotropicFiltering} shadows={QualitySettings.shadowDistance} resolution={QualitySettings.shadowResolution}");
        }

        sealed class DetailDefaults
        {
            public readonly float distance;
            public readonly bool shadows;

            public DetailDefaults(GPUInstancerDetailPrototype detail)
            {
                distance = detail.maxDistance;
                shadows = detail.isShadowCasting;
            }
        }

        // A prototype can survive a scene change. Use its authored distance on
        // every visit without keeping the previous island's assets resident.
        readonly ConditionalWeakTable<GPUInstancerDetailPrototype, DetailDefaults> detailDefaults = new();

        void ApplyViewerFoliage()
        {
            var details = new HashSet<GPUInstancerDetailPrototype>();
            var managers = FindObjectsByType<GPUInstancerDetailManager>(FindObjectsInactive.Include, FindObjectsSortMode.None);
            foreach (var manager in managers)
            {
                if (manager.prototypeList == null) continue;
                foreach (var item in manager.prototypeList)
                {
                    if (!(item is GPUInstancerDetailPrototype detail) || !detail || !details.Add(detail)) continue;
                    var original = detailDefaults.GetValue(detail, d => new DetailDefaults(d));
                    detail.maxDistance = original.distance * quality.detailDistanceScale;
                    detail.isShadowCasting = original.shadows && quality.detailShadows;
                }
            }
            Debug.Log($"Viewer foliage managers={managers.Length} prototypes={details.Count} distance_scale={quality.detailDistanceScale} detail_shadows={quality.detailShadows}");
        }
    }
}
