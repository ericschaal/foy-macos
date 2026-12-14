using System;
using System.IO;
using UnityEngine;
using UnityEngine.Rendering;
using UnityEngine.Rendering.PostProcessing;
using AA = UnityEngine.Rendering.PostProcessing.PostProcessLayer.Antialiasing;

namespace Renderer
{
    public sealed partial class IslandView
    {
#pragma warning disable CS0649 // Unity populates these fields from StreamingAssets/camera.json.
        [Serializable]
        sealed class Daylight
        {
            public float hour, latitude, longitude, utc;
            public float directionalLightIntensity, ambientIntensity, skyReflectionIntensity;
            public Color directionalLightColor, ambientSkyColor, ambientEquatorColor, ambientGroundColor;
        }

        [Serializable]
        sealed class CameraProfile
        {
            public float nearClipPlane, farClipPlane, fieldOfView;
            public int cullingMask, renderingPath, volumeLayer, smaaQuality;
            public bool allowHDR, allowMSAA, forceIntoRenderTexture, useOcclusionCulling;
            public bool stopNaNPropagation, finalBlitToCameraTarget, fogEnabled, fogExcludeSkybox;
            public bool fxaaFastMode, fxaaKeepAlpha;
            public string resourcesKey, resourceName;
            public Daylight daylight;
            public ViewerQuality[] qualityPresets;
        }
#pragma warning restore CS0649

        CameraProfile profile;
        PostProcessLayer post;
        AA presetAA;
        bool supportsTemporal;
        int jitterIndex = -1;
        int consecutiveJitters;

        void ChooseTemporal(bool enabled)
        {
            if (enabled && !supportsTemporal)
            {
                if (automated) throw new InvalidOperationException("Temporal AA unavailable");
                enabled = false;
            }
            post.antialiasingMode = enabled ? AA.TemporalAntialiasing : presetAA;
            // The layer creates its post-process bundles in OnEnable.
            if (post.isActiveAndEnabled) post.ResetHistory();
            jitterIndex = -1;
            consecutiveJitters = 0;
        }

        bool Temporal => post && post.antialiasingMode == AA.TemporalAntialiasing;
        string AAName => Temporal ? "TAA" : presetAA == AA.FastApproximateAntialiasing ? "FXAA" :
                         presetAA == AA.SubpixelMorphologicalAntialiasing ? "SMAA" : presetAA.ToString();

        void ObserveAA()
        {
            if (!Temporal || !post.isActiveAndEnabled) return;
            var taa = post.temporalAntialiasing;
            var flags = DepthTextureMode.Depth | DepthTextureMode.MotionVectors;
            bool active = RuntimeUtilities.IsTemporalAntialiasingActive(post) &&
                          (post.cameraDepthFlags & flags) == flags && taa.jitter.sqrMagnitude > 0;
            consecutiveJitters = active && taa.sampleIndex == (jitterIndex + 1) % 8 ? consecutiveJitters + 1 : 0;
            jitterIndex = taa.sampleIndex;
        }

        void ConfigureCamera()
        {
            string path = Path.Combine(Application.streamingAssetsPath, "camera.json");
            profile = JsonUtility.FromJson<CameraProfile>(File.ReadAllText(path));
            if (profile?.daylight == null || profile.nearClipPlane <= 0 ||
                profile.farClipPlane <= profile.nearClipPlane || profile.volumeLayer == 0)
                throw new InvalidDataException("Invalid viewer camera profile");

            ConfigureViewerQuality();
            eye.nearClipPlane = profile.nearClipPlane;
            eye.farClipPlane = profile.farClipPlane;
            eye.fieldOfView = profile.fieldOfView;
            eye.cullingMask = profile.cullingMask;
            eye.renderingPath = (RenderingPath)profile.renderingPath;
            eye.allowHDR = profile.allowHDR;
            eye.allowMSAA = profile.allowMSAA;
            eye.forceIntoRenderTexture = profile.forceIntoRenderTexture;
            eye.useOcclusionCulling = profile.useOcclusionCulling;
            eye.depthTextureMode |= DepthTextureMode.Depth;

            var resources = Resources.Load<PostProcessResources>(profile.resourcesKey);
            if (!resources)
                foreach (var candidate in Resources.FindObjectsOfTypeAll<PostProcessResources>())
                    if (candidate.name == profile.resourceName)
                    {
                        resources = candidate;
                        break;
                    }
            if (!resources)
                throw new InvalidDataException("Missing camera post-processing resources");

            // Initialize while the camera is inactive. OnEnable then registers the
            // built-in pipeline's command buffers and the volumes in each scene.
            var layer = post = eye.gameObject.AddComponent<PostProcessLayer>();
            layer.Init(resources);
            layer.volumeTrigger = eye.transform;
            layer.volumeLayer = profile.volumeLayer;
            layer.stopNaNPropagation = profile.stopNaNPropagation;
            layer.finalBlitToCameraTarget = profile.finalBlitToCameraTarget;
            layer.fog.enabled = profile.fogEnabled;
            layer.fog.excludeSkybox = profile.fogExcludeSkybox;
            layer.fastApproximateAntialiasing.fastMode = profile.fxaaFastMode;
            layer.fastApproximateAntialiasing.keepAlpha = profile.fxaaKeepAlpha;
            layer.subpixelMorphologicalAntialiasing.quality =
                (SubpixelMorphologicalAntialiasing.Quality)profile.smaaQuality;
            // The High preset starts at 16 GB with 1 GB reporting tolerance.
            // Use the lighter single pass on machines with less unified memory.
            presetAA = lowMemory ? AA.FastApproximateAntialiasing : (AA)quality.antialiasingMode;
            var temporalShader = resources.shaders.temporalAntialiasing;
            supportsTemporal = temporalShader && temporalShader.isSupported &&
                               temporalShader.passCount >= 2 && layer.temporalAntialiasing.IsSupported();
            ChooseTemporal(!automated || Environment.GetEnvironmentVariable("FOY_VIEWER_TEMPORAL") == "1");
            Debug.Log($"Viewer camera aa={layer.antialiasingMode} hdr={eye.allowHDR} mask={eye.cullingMask:X8} volume_mask={profile.volumeLayer:X8}");
        }

        void ConfigureDaylight(Light sun, Cubemap sky)
        {
            // Match AzureTimeController's simple solar rotation and the gameplay
            // camera's TrilightAmbient, keeping the viewer's static sky cubemap.
            var light = profile.daylight;
            sun.transform.localRotation = Quaternion.Euler(0, light.longitude, -light.latitude)
                * Quaternion.Euler((light.hour + light.utc) * 15f - 90f, 180f, 0);
            sun.color = light.directionalLightColor;
            sun.intensity = light.directionalLightIntensity;
            sun.shadows = LightShadows.Soft;
            RenderSettings.ambientMode = AmbientMode.Trilight;
            RenderSettings.ambientIntensity = light.ambientIntensity;
            RenderSettings.ambientSkyColor = light.ambientSkyColor;
            RenderSettings.ambientEquatorColor = light.ambientEquatorColor;
            RenderSettings.ambientGroundColor = light.ambientGroundColor;
            RenderSettings.defaultReflectionMode = DefaultReflectionMode.Custom;
            RenderSettings.customReflectionTexture = sky;
            RenderSettings.reflectionIntensity = light.skyReflectionIntensity;

            if (!automated) return;
            int global = 0, local = 0, effects = 0;
            foreach (var volume in FindObjectsByType<PostProcessVolume>(FindObjectsSortMode.None))
            {
                if (!volume.isActiveAndEnabled || volume.weight <= 0 || !volume.sharedProfile ||
                    (profile.volumeLayer & (1 << volume.gameObject.layer)) == 0) continue;
                if (volume.isGlobal) ++global;
                else ++local;
                foreach (var effect in volume.sharedProfile.settings)
                    if (effect && effect.active && effect.enabled.value) ++effects;
            }
            Debug.Log($"Viewer daylight solar_hour={light.hour:F3} global_volumes={global} local_volumes={local} enabled_effects={effects}");
        }
    }
}
