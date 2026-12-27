// Optional, read-only rendering settings for Unity's built-in pipeline.
using System;
using System.IO;
using System.Text;
using System.Text.RegularExpressions;

namespace UnityEngine.Rendering.PostProcessing
{
    public sealed partial class PostProcessLayer
    {
        void ConfigureRendering(PostProcessRenderContext context)
        {
            // Keep the game's selection intact while preventing temporal jitter on transparent shaders.
            context.antialiasing = antialiasingMode == Antialiasing.TemporalAntialiasing
                ? Antialiasing.None : antialiasingMode;

            var camera = context.camera;
            SetSpatial(RuntimeUtilities.MetalFXEnabled() && isActiveAndEnabled && camera && camera == m_Camera &&
                camera.isActiveAndEnabled && camera.cameraType == CameraType.Game && !camera.orthographic &&
                !camera.stereoEnabled && !camera.targetTexture && camera.rect == new Rect(0, 0, 1, 1) &&
                !Application.isBatchMode && !RuntimeUtilities.scriptableRenderPipelineActive &&
                !finalBlitToCameraTarget && camera.targetDisplay == 0 && camera.CompareTag("MainCamera"));
        }
    }

    public static partial class RuntimeUtilities
    {
        static bool? s_MetalFX;

        internal static bool MetalFXEnabled()
        {
            if (s_MetalFX.HasValue) return s_MetalFX.Value;

            s_MetalFX = false;
            if (Application.platform == RuntimePlatform.OSXPlayer)
            {
                var settings = ReadSettings(Application.dataPath);
                s_MetalFX = settings.metalfx;
                BeginWarmup(Application.dataPath, settings.prewarm);
            }
            return s_MetalFX.Value;
        }

        static DirectoryInfo GameBundle(string dataPath)
        {
            var bundle = new DirectoryInfo(dataPath);
            while (bundle != null && !bundle.Name.EndsWith(".app", StringComparison.OrdinalIgnoreCase))
                bundle = bundle.Parent;
            return bundle;
        }

        static (bool metalfx, bool prewarm) ReadSettings(string dataPath)
        {
            try
            {
                var bundle = GameBundle(dataPath);
                if (bundle == null || bundle.Parent == null)
                    return default;
                var file = new FileInfo(Path.Combine(bundle.Parent.FullName, "unity-port-fixes.json"));
                const int limit = 4096;
                if (!file.Exists || file.Length == 0 || file.Length > limit ||
                    (file.Attributes & FileAttributes.ReparsePoint) != 0)
                    return default;
                using (var reader = new BinaryReader(file.OpenRead()))
                {
                    // Bound the read even if the file grows. Decode bytes directly so a
                    // BOM cannot silently switch encodings or disappear before parsing.
                    var bytes = reader.ReadBytes(limit + 1);
                    if (bytes.Length > limit)
                        return default;
                    return ParseSettings(new UTF8Encoding(false, true).GetString(bytes));
                }
            }
            catch (Exception)
            {
                // A missing, unreadable or malformed optional file leaves the player unchanged.
                return default;
            }
        }

        static (bool metalfx, bool prewarm) ParseSettings(string json)
        {
            // One required version and up to three Boolean switches. Reject duplicate or unknown keys.
            const string space = @"[ \t\r\n]*";
            const string key = @"""((?:[a-z_]|\\u[0-9a-fA-F]{4}){7,12})""";
            const string member = key + space + ":" + space + "(2|true|false)" + space;
            const string optional = "(?:," + space + member + ")?";
            const string schema = @"\A" + space + @"\{" + space + member +
                                  optional + optional + optional + @"\}" + space + @"\z";
            var fields = Regex.Match(json, schema);
            if (!fields.Success)
                return default;

            bool version = false, reports = false;
            bool? metalfx = null, warm = null;
            for (int i = 1; i < fields.Groups.Count && fields.Groups[i].Success; i += 2)
            {
                string name = Regex.Unescape(fields.Groups[i].Value);
                string value = fields.Groups[i + 1].Value;
                if (name == "version" && !version && value == "2")
                    version = true;
                else if (value == "2")
                    return default;
                else if (name == "metalfx" && metalfx == null)
                    metalfx = value == "true";
                else if (name == "prewarm" && warm == null)
                    warm = value == "true";
                else if (name == "hang_reports" && !reports)
                    reports = true;
                else
                    return default;
            }
            return version ? (metalfx == true, warm == true) : default;
        }
    }
}
