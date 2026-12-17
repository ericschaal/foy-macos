// Optional, read-only rendering settings for Unity's built-in pipeline.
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
            if (requested == "taa" || requested == "taa-shared")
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
        static bool s_Prewarm;

        internal static string LocalAntialiasing()
        {
            if (s_LocalAA == null)
            {
                s_LocalAA = Application.platform == RuntimePlatform.OSXPlayer
                    ? ReadLocalAntialiasing(Application.dataPath) : "game";
                if (Application.platform == RuntimePlatform.OSXPlayer) BeginWarmup(Application.dataPath);
            }
            return s_LocalAA;
        }

        static DirectoryInfo GameBundle(string dataPath)
        {
            var bundle = new DirectoryInfo(dataPath);
            while (bundle != null && !bundle.Name.EndsWith(".app", StringComparison.OrdinalIgnoreCase))
                bundle = bundle.Parent;
            return bundle;
        }

        static string ReadLocalAntialiasing(string dataPath)
        {
            try
            {
                var bundle = GameBundle(dataPath);
                if (bundle == null || bundle.Parent == null)
                    return "game";
                var file = new FileInfo(Path.Combine(bundle.Parent.FullName, "unity-port-fixes.json"));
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
            // Version and AA are required. Validate both optional Boolean
            // flags, including escaped keys. The native entry owns hang reports.
            const string space = @"[ \t\r\n]*";
            const string word = @"""(?:[a-z_-]|\\u[0-9a-fA-F]{4}){2,12}""";
            const string member = "(" + word + ")" + space + ":" + space + "(1|true|false|" + word + ")";
            const string optional = "(?:," + space + member + space + ")?";
            const string schema = @"\A" + space + @"\{" + space + member + space +
                                  "," + space + member + space + optional + optional + @"\}" + space + @"\z";
            var fields = Regex.Match(json, schema);
            if (!fields.Success)
                return "game";

            bool version = false, reports = false;
            bool? warm = null;
            string mode = null;
            for (int i = 1; i < fields.Groups.Count && fields.Groups[i].Success; i += 2)
            {
                string key = Regex.Unescape(fields.Groups[i].Value.Trim('"'));
                string value = fields.Groups[i + 1].Value;
                if (key == "version" && !version && value == "1")
                    version = true;
                else if (key == "aa" && mode == null && value[0] == '"')
                    mode = Regex.Unescape(value.Trim('"'));
                else if (key == "prewarm" && warm == null && (value == "true" || value == "false"))
                    warm = value == "true";
                else if (key == "hang_reports" && !reports && (value == "true" || value == "false"))
                    reports = true;
                else
                    return "game";
            }
            if (!version || !(mode == "game" || mode == "taa" || mode == "taa-shared" ||
                              mode == "fxaa" || mode == "smaa" || mode == "off"))
                return "game";
            s_Prewarm = warm == true;
            return mode;
        }
    }
}
