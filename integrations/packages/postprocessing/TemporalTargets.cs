// Optional shared color output for the built-in, single-camera TAA path.
namespace UnityEngine.Rendering.PostProcessing
{
    public sealed partial class PostProcessLayer
    {
        int RenderTemporal(PostProcessRenderContext context)
        {
            int target = m_TargetPool.Get();
            var destination = context.destination;
            RenderTexture shared = null;
            if (m_HasLocalAA && m_LocalAA == Antialiasing.TemporalAntialiasing &&
                RuntimeUtilities.LocalAntialiasing() == "taa-shared" &&
                !RuntimeUtilities.scriptableRenderPipelineActive && !context.stereoActive &&
                context.numberOfEyes == 1 && !context.camera.allowDynamicResolution)
            {
                // Reserve the logical ID. Allocate the temporary only on fallback.
                context.destination = target;
                shared = temporalAntialiasing.RenderTargets(context, target);
            }
            else
            {
                context.GetScreenSpaceTemporaryRT(context.command, target, 0, context.sourceFormat);
                context.destination = target;
                temporalAntialiasing.Render(context);
            }
            context.source = shared ? new RenderTargetIdentifier(shared) : context.destination;
            context.destination = destination;
            // History stays owned by the solver across frames. No temporary to release.
            return shared ? -1 : target;
        }
    }

    public static partial class RuntimeUtilities
    {
        internal static bool CanShareColor(PostProcessRenderContext context, Shader shader,
                                           RenderTexture read, RenderTexture write)
        {
            if (!shader || shader.subshaderCount != 1 || !read || !write || read == write ||
                !read.IsCreated() || !write.IsCreated() ||
                context.source == new RenderTargetIdentifier(read) ||
                context.source == new RenderTargetIdentifier(write) ||
                shader.FindSubshaderTagValue(0, new ShaderTagId("UnityPortIdenticalColorTargets")) !=
                    new ShaderTagId("float4-v1"))
                return false;

            // Check the actual write texture after history creation or resize.
            // A preset change can leave history in a different format at the same size.
            var expected = context.GetDescriptor(0, context.sourceFormat);
            return expected.dimension == TextureDimension.Tex2D && expected.volumeDepth == 1 &&
                expected.msaaSamples == 1 && !expected.useDynamicScale && !expected.useMipMap &&
                expected.memoryless == RenderTextureMemoryless.None && !expected.enableRandomWrite &&
                read.graphicsFormat == expected.graphicsFormat &&
                read.width == expected.width && read.height == expected.height &&
                write.format == RenderTextureFormat.ARGBHalf && write.graphicsFormat == expected.graphicsFormat &&
                write.width == expected.width && write.height == expected.height &&
                write.dimension == expected.dimension && write.antiAliasing == 1 && !write.useMipMap &&
                write.volumeDepth == 1 && !write.enableRandomWrite &&
                !write.useDynamicScale && write.memorylessMode == RenderTextureMemoryless.None &&
                write.filterMode == FilterMode.Bilinear && write.wrapModeU == TextureWrapMode.Clamp &&
                write.wrapModeV == TextureWrapMode.Clamp;
        }
    }
}
