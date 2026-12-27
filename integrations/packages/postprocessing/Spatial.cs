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
                // Let Unity suspend and resume the component with its GameObject.
                if (m_Spatial && gameObject.activeInHierarchy) m_Spatial.enabled = false;
                return;
            }

            // Append the resolve after the game's other image effects, before the overlay UI.
            if (!m_Spatial) m_Spatial = gameObject.AddComponent<Spatial>();
            m_Spatial.Prepare(m_CurrentContext);
        }
    }

    [DefaultExecutionOrder(1000)]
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
        SelectionTargets m_Selection;

        static bool AtScale(float scale) =>
            ScalableBufferManager.widthScaleFactor == scale && ScalableBufferManager.heightScaleFactor == scale;

        void OnEnable()
        {
            // Reserve the scale before Update, when other effects allocate depth attachments.
            var camera = GetComponent<Camera>();
            if (m_Unavailable || !GetComponent<PostProcessLayer>().isActiveAndEnabled ||
                !camera.isActiveAndEnabled || camera.targetTexture ||
                camera.allowDynamicResolution || !AtScale(1f))
            {
                enabled = false;
                return;
            }
            m_Camera = camera;
            ScalableBufferManager.ResizeBuffers(Scale, Scale);
        }

        internal void Prepare(PostProcessRenderContext context)
        {
            if (!enabled && !m_Unavailable) enabled = true;
            if (m_Input) context.SetScreenSize(m_Input.width, m_Input.height);
        }

        void LateUpdate()
        {
            var camera = m_Camera;
            if (!camera || !camera.isActiveAndEnabled || camera.targetTexture ||
                camera.allowDynamicResolution || !AtScale(Scale))
            {
                enabled = false;
                return;
            }

            int width = camera.pixelWidth, height = camera.pixelHeight;
            if (m_Output && m_Output.width == width && m_Output.height == height && m_Input.IsCreated())
                return;
            ReleaseTargets();
            try
            {
                m_Input = new RenderTexture(camera.scaledPixelWidth, camera.scaledPixelHeight, 24,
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
                m_Selection = SelectionTargets.Bind(camera, m_Input);
                Debug.Log($"MetalFX Spatial: {m_Input.width}x{m_Input.height} -> {m_Output.width}x{m_Output.height}");
            }
            catch (Exception error)
            {
                Fallback(error.Message);
            }
        }

        void Fallback(string reason)
        {
            m_Unavailable = true;
            enabled = false;
            Debug.LogWarning("MetalFX Spatial unavailable, using the in-game resolution. " + reason);
        }

        internal void BeginRender()
        {
            // Bind after reflection culling but before Crest sizes its underwater copy.
            if (!m_Input) return;
            if (m_Camera.targetTexture || !AtScale(Scale))
            {
                enabled = false;
                return;
            }
            m_Camera.targetTexture = m_Input;
            // Some effects mark their masks as scalable even on a fixed-size camera.
            ScalableBufferManager.ResizeBuffers(1f, 1f);
        }

        void OnPreRender()
        {
            // Selection must finish recording its own commands first.
            if (m_Input && m_Camera.targetTexture == m_Input) m_Selection?.Record();
        }

        void OnRenderImage(RenderTexture source, RenderTexture destination)
        {
            Graphics.Blit(source, destination);
            if (!m_Input || m_Camera.targetTexture != m_Input) return;
            if (destination != m_Input)
            {
                Fallback("Another image effect follows the scaler.");
                return;
            }

            // Release the camera target before presenting to the native backbuffer.
            m_Camera.targetTexture = null;
            if (AtScale(1f)) ScalableBufferManager.ResizeBuffers(Scale, Scale);
            Graphics.ExecuteCommandBuffer(m_Commands);
            Graphics.Blit(m_Output, (RenderTexture)null);
            RenderTexture.active = destination;
        }

        void OnDisable()
        {
            if (m_Camera)
            {
                if (m_Input && m_Camera.targetTexture == m_Input) m_Camera.targetTexture = null;
                if (AtScale(Scale)) ScalableBufferManager.ResizeBuffers(1f, 1f);
                m_Camera = null;
            }
            ReleaseTargets();
        }

        void ReleaseTargets()
        {
            m_Selection?.Restore();
            m_Selection = null;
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
            m_Input = null;
            m_Output = null;
        }
    }
}
