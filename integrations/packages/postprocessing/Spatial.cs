using System;
using System.Runtime.InteropServices;

namespace UnityEngine.Rendering.PostProcessing
{
    public sealed partial class PostProcessLayer
    {
        [NonSerialized] Spatial m_Spatial;

        void SetSpatial(bool active)
        {
            if (!active)
            {
                if (m_Spatial) m_Spatial.enabled = false;
                return;
            }

            // Append the resolve after the game's other image effects, before the overlay UI.
            if (!m_Spatial) m_Spatial = gameObject.AddComponent<Spatial>();
            m_Spatial.Prepare(m_Camera);
        }
    }

    sealed class Spatial : MonoBehaviour
    {
        const float Scale = 0.75f;

        [DllImport("UnityPortMetalFX")]
        static extern IntPtr CreateSpatialScaler(IntPtr input, int width, int height,
            out IntPtr output, out IntPtr callback);

        Camera m_Camera;
        RenderTexture m_Input;
        Texture2D m_Output;
        CommandBuffer m_Commands;
        IntPtr m_Scaler, m_Callback;
        bool m_Unavailable;

        static bool AtScale(float scale) =>
            ScalableBufferManager.widthScaleFactor == scale && ScalableBufferManager.heightScaleFactor == scale;

        internal void Prepare(Camera camera)
        {
            if (m_Unavailable) return;
            if (m_Camera)
            {
                if (!AtScale(Scale) || !camera.allowDynamicResolution)
                {
                    enabled = false;
                    return;
                }
                if (m_Output.width == camera.pixelWidth && m_Output.height == camera.pixelHeight &&
                    m_Input.IsCreated())
                    return;
                ReleaseTargets();
            }
            else
            {
                // Dynamic scale is global. Leave an existing owner alone.
                if (camera.allowDynamicResolution || !AtScale(1f))
                {
                    enabled = false;
                    return;
                }
                enabled = true;
                m_Camera = camera;
                camera.allowDynamicResolution = true;
                ScalableBufferManager.ResizeBuffers(Scale, Scale);
            }

            try
            {
                int width = camera.pixelWidth, height = camera.pixelHeight;
                m_Input = new RenderTexture(camera.scaledPixelWidth, camera.scaledPixelHeight, 0,
                    RenderTextureFormat.ARGB32, RenderTextureReadWrite.sRGB) { name = "MetalFX input" };
                if (!m_Input.Create()) throw new InvalidOperationException("Cannot create MetalFX input");
                m_Commands = new CommandBuffer { name = "MetalFX Spatial" };
                m_Scaler = CreateSpatialScaler(m_Input.GetNativeTexturePtr(), width, height,
                    out var output, out m_Callback);
                if (m_Scaler == IntPtr.Zero)
                    throw new InvalidOperationException("Unsupported device or texture format.");
                m_Output = Texture2D.CreateExternalTexture(width, height, TextureFormat.RGBA32,
                    false, !m_Input.sRGB, output);
                if (!m_Output) throw new InvalidOperationException("Cannot wrap MetalFX output");
                m_Commands.IssuePluginEventAndData(m_Callback, 0, m_Scaler);
                Debug.Log($"MetalFX Spatial: {m_Input.width}x{m_Input.height} -> {m_Output.width}x{m_Output.height}");
            }
            catch (Exception error)
            {
                m_Unavailable = true;
                enabled = false;
                Debug.LogWarning("MetalFX Spatial unavailable, using the in-game resolution. " + error.Message);
            }
        }

        void OnRenderImage(RenderTexture source, RenderTexture destination)
        {
            if (m_Scaler == IntPtr.Zero || destination)
            {
                Graphics.Blit(source, destination);
                return;
            }
            Graphics.Blit(source, m_Input);
            Graphics.ExecuteCommandBuffer(m_Commands);
            Graphics.Blit(m_Output, destination);
        }

        void LateUpdate()
        {
            if (!m_Camera || !m_Camera.isActiveAndEnabled) enabled = false;
        }

        void OnDisable()
        {
            if (m_Camera)
            {
                m_Camera.allowDynamicResolution = false;
                if (AtScale(Scale)) ScalableBufferManager.ResizeBuffers(1f, 1f);
                m_Camera = null;
            }
            ReleaseTargets();
        }

        void ReleaseTargets()
        {
            if (m_Scaler != IntPtr.Zero)
            {
                m_Commands.Clear();
                m_Commands.IssuePluginEventAndData(m_Callback, 1, m_Scaler);
                Graphics.ExecuteCommandBuffer(m_Commands);
                m_Scaler = IntPtr.Zero;
            }
            m_Commands?.Dispose();
            m_Commands = null;
            if (m_Input) Destroy(m_Input);
            if (m_Output) Destroy(m_Output);
        }
    }
}
