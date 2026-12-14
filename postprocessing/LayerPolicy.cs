// Optional, read-only AA selection for Unity's built-in rendering pipeline.
using System;
using System.IO;
using System.Text;
using System.Text.RegularExpressions;

namespace UnityEngine.Rendering.PostProcessing
{
    public sealed partial class PostProcessLayer
    {
        [NonSerialized] bool m_HasLocalAA;
        [NonSerialized] Antialiasing m_LocalAA;

        internal Antialiasing EffectiveAntialiasing()
        {
            return m_HasLocalAA ? m_LocalAA : antialiasingMode;
        }

        void SetAntialiasing(PostProcessRenderContext context)
        {
            bool hadOverride = m_HasLocalAA;
            var previous = EffectiveAntialiasing();
            m_HasLocalAA = TryLocalAntialiasing(context.camera, out m_LocalAA);
            context.antialiasing = EffectiveAntialiasing();
            if ((hadOverride || m_HasLocalAA) && temporalAntialiasing != null &&
                (previous == Antialiasing.TemporalAntialiasing) !=
                (context.antialiasing == Antialiasing.TemporalAntialiasing))
                temporalAntialiasing.ResetHistory();
        }

        bool TryLocalAntialiasing(Camera camera, out Antialiasing mode)
        {
            mode = Antialiasing.None;
            var requested = RuntimeUtilities.LocalAntialiasing();
            if (requested == "game" || !isActiveAndEnabled || !camera || camera != m_Camera ||
                !camera.isActiveAndEnabled || camera.cameraType != CameraType.Game || camera.orthographic ||
                camera.stereoEnabled || camera.targetTexture || camera.rect != new Rect(0, 0, 1, 1) ||
                !m_Resources || m_Resources.shaders == null || temporalAntialiasing == null)
                return false;

            var shaders = m_Resources.shaders;
            var temporal = shaders.temporalAntialiasing;
            if (!temporal || !temporal.isSupported || temporal.passCount < 2)
                return false;
            if (requested == "off")
                return true;
            if (requested == "taa")
            {
                mode = Antialiasing.TemporalAntialiasing;
                return temporalAntialiasing.IsSupported();
            }
            if (!shaders.finalPass || !shaders.finalPass.isSupported)
                return false;
            if (requested == "fxaa")
            {
                mode = Antialiasing.FastApproximateAntialiasing;
                return fastApproximateAntialiasing != null;
            }
            var smaa = shaders.subpixelMorphologicalAntialiasing;
            mode = Antialiasing.SubpixelMorphologicalAntialiasing;
            return requested == "smaa" && smaa && smaa.isSupported && smaa.passCount >= 7 &&
                m_Resources.smaaLuts != null && m_Resources.smaaLuts.area && m_Resources.smaaLuts.search &&
                subpixelMorphologicalAntialiasing != null && subpixelMorphologicalAntialiasing.IsSupported();
        }
    }

    public static partial class RuntimeUtilities
    {
        static string s_LocalAA;

        internal static string LocalAntialiasing()
        {
            if (s_LocalAA == null)
                s_LocalAA = Application.platform == RuntimePlatform.OSXPlayer
                    ? ReadLocalAntialiasing(Application.dataPath) : "game";
            return s_LocalAA;
        }

        static string ReadLocalAntialiasing(string dataPath)
        {
            try
            {
                var bundle = new DirectoryInfo(dataPath);
                while (bundle != null && !bundle.Name.EndsWith(".app", StringComparison.OrdinalIgnoreCase))
                    bundle = bundle.Parent;
                if (bundle == null || bundle.Parent == null)
                    return "game";
                var file = new FileInfo(Path.Combine(bundle.Parent.FullName, "foy-fixes.json"));
                const int limit = 4096;
                if (!file.Exists || file.Length == 0 || file.Length > limit ||
                    (file.Attributes & FileAttributes.ReparsePoint) != 0)
                    return "game";
                using (var reader = new BinaryReader(file.OpenRead()))
                {
                    // Bound the read even if the file grows. Decode bytes directly so a
                    // BOM cannot silently switch encodings or disappear before parsing.
                    var bytes = reader.ReadBytes(limit + 1);
                    if (bytes.Length > limit)
                        return "game";
                    return ParseLocalAntialiasing(new UTF8Encoding(false, true).GetString(bytes));
                }
            }
            catch (Exception)
            {
                // A missing, unreadable or malformed optional file leaves the player unchanged.
                return "game";
            }
        }

        static string ParseLocalAntialiasing(string json)
        {
            // Exactly two fields, in either order. The only possible JSON values
            // are the integer 1 and a short word. Only Unicode escapes can
            // represent a letter, so decode them after validating each token.
            const string space = @"[ \t\r\n]*";
            const string word = @"""((?:[a-z]|\\u[0-9a-fA-F]{4}){2,7})""";
            const string member = word + space + ":" + space + "(?:1|" + word + ")";
            const string schema = @"\A" + space + @"\{" + space + member + space +
                                  "," + space + member + space + @"\}" + space + @"\z";
            var fields = Regex.Match(json, schema);
            if (!fields.Success)
                return "game";

            bool version = false;
            string mode = null;
            for (int i = 1; i <= 3; i += 2)
            {
                string key = Regex.Unescape(fields.Groups[i].Value);
                var value = fields.Groups[i + 1];
                if (key == "version" && !value.Success)
                    version = true;
                else if (key == "aa" && value.Success)
                    mode = Regex.Unescape(value.Value);
                else
                    return "game";
            }
            return version && (mode == "taa" || mode == "fxaa" || mode == "smaa" || mode == "off")
                ? mode : "game";
        }
    }
}
