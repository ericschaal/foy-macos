// Stand-ins for exercising the actual guard and target lifetime without Unity.
using System;

namespace UnityEngine.Rendering.PostProcessing
{
    enum TextureDimension { Tex2D, Tex2DArray }
    enum RenderTextureMemoryless { None, Color }
    enum RenderTextureFormat { ARGBHalf, ARGB32 }
    enum FilterMode { Bilinear, Point }
    enum TextureWrapMode { Clamp, Repeat }
    class Resource { public static implicit operator bool(Resource o) => o != null; }
    class RenderTexture : Resource
    {
        public TextureDimension dimension;
        public RenderTextureMemoryless memoryless, memorylessMode;
        public bool useMipMap, useDynamicScale, enableRandomWrite;
        public int width = 1280, height = 720, graphicsFormat = 48, volumeDepth = 1, msaaSamples = 1, antiAliasing = 1;
        public RenderTextureFormat format;
        public FilterMode filterMode;
        public TextureWrapMode wrapModeU, wrapModeV;
        public bool created = true;
        public bool IsCreated() => created;
    }
    class ShaderTagId
    {
        public readonly string name;
        public ShaderTagId(string value) { name = value; }
        public static bool operator ==(ShaderTagId a, ShaderTagId b) => a.name == b.name;
        public static bool operator !=(ShaderTagId a, ShaderTagId b) => !(a == b);
        public override bool Equals(object o) => o is ShaderTagId id && this == id;
        public override int GetHashCode() => name.GetHashCode();
    }
    class Shader : Resource
    {
        public int subshaderCount = 1;
        public string value = "float4-v1";
        public ShaderTagId FindSubshaderTagValue(int i, ShaderTagId tag) =>
            new ShaderTagId(i == 0 && tag.name == "UnityPortIdenticalColorTargets" ? value : "");
    }
    readonly struct RenderTargetIdentifier
    {
        public readonly object id;
        public RenderTargetIdentifier(object target) { id = target; }
        public static implicit operator RenderTargetIdentifier(int i) => new RenderTargetIdentifier(i);
        public static bool operator ==(RenderTargetIdentifier a, RenderTargetIdentifier b) => Equals(a.id, b.id);
        public static bool operator !=(RenderTargetIdentifier a, RenderTargetIdentifier b) => !(a == b);
        public override bool Equals(object o) => o is RenderTargetIdentifier r && this == r;
        public override int GetHashCode() => id.GetHashCode();
    }
    class PostProcessRenderContext
    {
        public RenderTargetIdentifier source = 3, destination = 7;
        public int command = 1, sourceFormat = 48, allocations, numberOfEyes = 1;
        public bool stereoActive, allowDynamicResolution;
        public PostProcessRenderContext camera => this;
        public RenderTexture descriptor = new RenderTexture();
        public RenderTexture GetDescriptor(int _, int format) => descriptor;
        public void GetScreenSpaceTemporaryRT(int cmd, int id, int depth, int format) { ++allocations; }
    }
    public static partial class RuntimeUtilities
    {
        internal static bool scriptableRenderPipelineActive;
        internal static string mode = "taa-shared";
        internal static string LocalAntialiasing() => mode;
    }
    public sealed partial class PostProcessLayer
    {
        enum Antialiasing { TemporalAntialiasing, Other }
        Antialiasing m_LocalAA;
        bool m_HasLocalAA = true;
        PostProcessLayer temporalAntialiasing => this;
        PostProcessLayer m_TargetPool => this;
        RenderTexture history = new RenderTexture();
        int Get() => 23;
        void Render(PostProcessRenderContext c) { Check(c.destination == 23 && c.allocations == 1); }
        RenderTexture RenderTargets(PostProcessRenderContext c, int id)
        {
            Check(c.destination == id && c.allocations == 0);
            if (!history) c.GetScreenSpaceTemporaryRT(0, id, 0, 0);
            return history;
        }
        static int passed;
        static void Check(bool success)
        {
            if (!success) throw new Exception("Target assertion " + (passed + 1));
            ++passed;
        }
        static void Main()
        {
            var c = new PostProcessRenderContext();
            var shader = new Shader();
            var read = new RenderTexture();
            var write = new RenderTexture();
            bool Share() => RuntimeUtilities.CanShareColor(c, shader, read, write);
            Check(Share());
            Check(!RuntimeUtilities.CanShareColor(c, null, read, write));
            Check(!RuntimeUtilities.CanShareColor(c, shader, read, read));
            Check(!RuntimeUtilities.CanShareColor(c, shader, read, null));
            c.source = new RenderTargetIdentifier(write);
            Check(!Share());
            c.source = new RenderTargetIdentifier(read);
            Check(!Share());
            c.source = 3;
            foreach (var bad in new[] {
                new RenderTexture { graphicsFormat = 2 }, new RenderTexture { width = 1024 },
                new RenderTexture { height = 721 }, new RenderTexture { created = false }
            }) Check(!RuntimeUtilities.CanShareColor(c, shader, bad, write));
            shader.subshaderCount = 2;
            Check(!Share());
            shader.subshaderCount = 1;
            shader.value = "";
            Check(!Share());
            shader.value = "float4-v1";
            foreach (var bad in new[] {
                new RenderTexture { graphicsFormat = 2 }, new RenderTexture { width = 1024 },
                new RenderTexture { height = 721 }, new RenderTexture { msaaSamples = 4 },
                new RenderTexture { volumeDepth = 2 }, new RenderTexture { useDynamicScale = true },
                new RenderTexture { dimension = TextureDimension.Tex2DArray },
                new RenderTexture { useMipMap = true }, new RenderTexture { enableRandomWrite = true },
                new RenderTexture { memoryless = RenderTextureMemoryless.Color }
            }) { c.descriptor = bad; Check(!Share()); }
            c.descriptor = new RenderTexture();
            foreach (var bad in new[] {
                new RenderTexture { format = RenderTextureFormat.ARGB32 }, new RenderTexture { antiAliasing = 2 },
                new RenderTexture { useMipMap = true }, new RenderTexture { useDynamicScale = true },
                new RenderTexture { dimension = TextureDimension.Tex2DArray },
                new RenderTexture { memorylessMode = RenderTextureMemoryless.Color },
                new RenderTexture { volumeDepth = 2 }, new RenderTexture { enableRandomWrite = true },
                new RenderTexture { created = false }, new RenderTexture { filterMode = FilterMode.Point },
                new RenderTexture { wrapModeU = TextureWrapMode.Repeat },
                new RenderTexture { wrapModeV = TextureWrapMode.Repeat }
            }) { write = bad; Check(!Share()); }
            var layer = new PostProcessLayer();
            Check(layer.RenderTemporal(c) == -1 && c.allocations == 0 && c.source.id == layer.history && c.destination == 7);
            void Fallback()
            {
                c.allocations = 0;
                c.source = 3;
                Check(layer.RenderTemporal(c) == 23 && c.allocations == 1 && c.source == 23 && c.destination == 7);
            }
            layer.m_HasLocalAA = false; Fallback();
            layer.m_HasLocalAA = true;
            RuntimeUtilities.mode = "taa"; Fallback();
            RuntimeUtilities.mode = "game"; Fallback();
            RuntimeUtilities.mode = "taa-shared";
            layer.m_LocalAA = Antialiasing.Other; Fallback();
            layer.m_LocalAA = Antialiasing.TemporalAntialiasing;
            RuntimeUtilities.scriptableRenderPipelineActive = true; Fallback();
            RuntimeUtilities.scriptableRenderPipelineActive = false;
            c.stereoActive = true; Fallback();
            c.stereoActive = false;
            c.numberOfEyes = 2; Fallback();
            c.numberOfEyes = 1;
            c.allowDynamicResolution = true; Fallback();
            c.allowDynamicResolution = false;
            layer.history = null; Fallback();
            Console.WriteLine(passed);
        }
    }
}
