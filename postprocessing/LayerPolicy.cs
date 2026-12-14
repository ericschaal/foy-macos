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
                if (!file.Exists || file.Length == 0 || file.Length > 16384)
                    return "game";
                return ParseLocalAntialiasing(File.ReadAllText(file.FullName, new UTF8Encoding(false, true)));
            }
            catch (Exception)
            {
                // A missing, unreadable or malformed optional file leaves the player unchanged.
                return "game";
            }
        }

        // Consume a bounded JSON document with only the package's existing dependencies.
        // Match.NextMatch starts where the previous token ended. Unknown values may be nested.
        static bool TakeToken(ref Match token, string expected)
        {
            if (!token.Success || token.Groups[1].Value != expected)
                return false;
            token = token.NextMatch();
            return true;
        }

        static bool SkipValue(ref Match token, int depth)
        {
            if (!token.Success || depth > 16)
                return false;
            string first = token.Groups[1].Value;
            if (first != "{" && first != "[")
            {
                token = token.NextMatch();
                return first != "}" && first != "]" && first != "," && first != ":";
            }
            string end = first == "{" ? "}" : "]";
            token = token.NextMatch();
            if (TakeToken(ref token, end))
                return true;
            do
            {
                if (first == "{")
                {
                    if (!token.Success || token.Groups[1].Value[0] != '"')
                        return false;
                    token = token.NextMatch();
                    if (!TakeToken(ref token, ":"))
                        return false;
                }
                if (!SkipValue(ref token, depth + 1))
                    return false;
            }
            while (TakeToken(ref token, ","));
            return TakeToken(ref token, end);
        }

        static string ParseLocalAntialiasing(string json)
        {
            var token = Regex.Match(json, @"\G[ \t\r\n]*(""(?:[^""\\\x00-\x1f]|\\(?:[""\\/bfnrt]|u[0-9a-fA-F]{4}))*""|-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?|true|false|null|[{}:,\[\]])[ \t\r\n]*");
            if (!TakeToken(ref token, "{"))
                return "game";
            bool version = false;
            string choice = null;
            do
            {
                if (!token.Success || token.Groups[1].Value[0] != '"')
                    return "game";
                string key = Regex.Unescape(token.Groups[1].Value);
                token = token.NextMatch();
                if (!TakeToken(ref token, ":") || !token.Success)
                    return "game";
                if (key == "\"version\"")
                {
                    if (version || token.Groups[1].Value != "1")
                        return "game";
                    version = true;
                }
                if (key == "\"aa\"")
                {
                    if (choice != null || token.Groups[1].Value[0] != '"')
                        return "game";
                    string value = token.Groups[1].Value;
                    choice = Regex.Unescape(value.Substring(1, value.Length - 2));
                }
                if (!SkipValue(ref token, 0))
                    return "game";
            }
            while (TakeToken(ref token, ","));
            if (!version || !token.Success || token.Groups[1].Value != "}" ||
                token.Index + token.Length != json.Length)
                return "game";
            return choice == "off" || choice == "taa" || choice == "fxaa" || choice == "smaa"
                ? choice : "game";
        }
    }
}
