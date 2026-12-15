// Optional test player. Only explicit lobby and private host tests send UI actions.
using System;
using System.Collections;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Text;
using System.Text.RegularExpressions;
using UnityEngine;
using UnityEngine.SceneManagement;
using UI.GameMenuV2;
using Common.Islander;

namespace FoyDiagnostics
{
    public sealed partial class StartupProbe : MonoBehaviour
    {
        static readonly CultureInfo Inv = CultureInfo.InvariantCulture;
        static readonly double[] CaptureTimes = { 5, 15, 30, 60 };
        static readonly string[] ErrorKinds = {
            "DllNotFoundException", "EntryPointNotFoundException", "BadImageFormatException",
            "TypeLoadException", "MissingMethodException", "MissingFieldException",
            "FileNotFoundException", "NullReferenceException", "InvalidOperationException",
            "ArgumentException", "OutOfMemoryException", "IndexOutOfRangeException",
            "Access to GameManagerAdapter before Init", "Access to game level instance before invoke Init",
            "Failed to retreive ocean collison data", "Empty EntityName", "No rigidbody",
            "SceneInstance: PlayerController not specified", "Can't find position for player placement",
            "Failed to join room", "OnJoinRoomFailed", "Host rejoin failed",
            "character-only player file missing", "No interpolation",
            "negative scale or size", "different heightmap", "MeshTopology.Points",
            "SteamAPI_Init", "Steamworks.NET", "Photon", "ComputeShader", "Shader", "Metal", "Burst"
        };
        readonly HashSet<string> reported = new HashSet<string>();
        static string directory;
        string log;
        double started, nextStatus, lastStats, timeout, captureAfter = double.PositiveInfinity;
        double lastCapture = -100;
        int frames, captureIndex, images, errors, warnings;
        bool capturing, stopping, screenshots;
        bool lobbyTest, submitted, opened, stallTest;
        double stallAfter;
        double menuAfter;
        string previousStatus;

        [RuntimeInitializeOnLoadMethod(RuntimeInitializeLoadType.BeforeSceneLoad)]
        public static void Boot()
        {
            if (directory != null) return;
            string path = Environment.GetEnvironmentVariable("FOY_PROBE_DIR");
            if (string.IsNullOrEmpty(path) || !Path.IsPathRooted(path)) return;
            try
            {
                directory = Directory.CreateDirectory(path).FullName;
                var root = new GameObject("FOY startup diagnostics");
                DontDestroyOnLoad(root);
                root.AddComponent<StartupProbe>();
            }
            catch (Exception) { Debug.LogWarning("FOY startup diagnostics unavailable"); }
        }

        double Now => Time.realtimeSinceStartupAsDouble - started;
        static string Number(double n) => n.ToString("0.000", Inv);
        static string Bool(bool b) => b ? "true" : "false";
        static string Version(string value) =>
            value != null && Regex.IsMatch(value, @"\ACoop_[0-9]{1,9}\z") ? value : "";

        void Awake()
        {
            started = Time.realtimeSinceStartupAsDouble;
            log = Path.Combine(directory, "events.jsonl");
            string requested = Environment.GetEnvironmentVariable("FOY_PROBE_MENU");
            hostTest = requested == "private-host" || requested == "private-reload";
            reload = requested == "private-reload";
            lobbyTest = requested == "coop" || hostTest;
            // This Mac player uses its CFBundleIdentifier under Application Support.
            string testId = Application.identifier;
            bool isolated = Application.companyName == "FOY Diagnostics"
                         && Application.productName == "FOY Network Test"
                         && (Regex.IsMatch(testId, @"\Alocal\.foy\.prototype\.test\.[a-f0-9]{12}\z")
                             || !hostTest && testId == "local.foy.prototype.test")
                         && Application.persistentDataPath.TrimEnd('/').EndsWith(
                                "/Library/Application Support/" + testId, StringComparison.Ordinal);
            Emit("profile", $"\"isolated\":{Bool(isolated)},\"lobby_test\":{Bool(lobbyTest)},\"host_test\":{Bool(hostTest)}");
            if (lobbyTest && (!isolated || hostTest && !reload && !EmptyWorld()))
            {
                stopping = true;
                Emit("probe_error", "\"stage\":\"isolation\"");
                Application.Quit(2);
                return;
            }
            stallTest = isolated && requested == "test-hang" && !Application.isBatchMode;
            screenshots = Environment.GetEnvironmentVariable("FOY_PROBE_SCREENSHOTS") != "0"
                          && !Application.isBatchMode;
            traceErrors = isolated && hostTest && Environment.GetEnvironmentVariable("FOY_PROBE_TRACE_ERRORS") == "1";
            BeginWarmTiming(isolated);
            double.TryParse(Environment.GetEnvironmentVariable("FOY_PROBE_SECONDS"),
                            NumberStyles.AllowDecimalPoint, Inv, out timeout);
            Application.SetStackTraceLogType(LogType.Error, StackTraceLogType.ScriptOnly);
            Application.logMessageReceived += OnLog;
            SceneManager.sceneLoaded += Loaded;
            SceneManager.sceneUnloaded += Unloaded;
            SceneManager.activeSceneChanged += Changed;
            Emit("started", $"\"renderer\":\"{SystemInfo.graphicsDeviceType}\",\"screenshots\":{Bool(screenshots)}");
        }

        void Emit(string kind, string fields)
        {
            if (log == null) return;
            try
            {
                File.AppendAllText(log, $"{{\"t\":{Number(Now)},\"event\":\"{kind}\",{fields}}}\n",
                                   new UTF8Encoding(false));
            }
            catch (Exception) { log = null; }
        }

        void SceneEvent(string action, Scene scene)
        {
            // Only project scenes, never dynamically created room or player names.
            string path = scene.buildIndex >= 0 ? SceneUtility.GetScenePathByBuildIndex(scene.buildIndex) : "";
            string name = Regex.Replace(Path.GetFileNameWithoutExtension(path) ?? "", @"[^A-Za-z0-9_ -]", "");
            Emit(action, $"\"index\":{scene.buildIndex},\"scene\":\"{name}\"");
            captureAfter = Now + 3;
        }
        void Loaded(Scene scene, LoadSceneMode mode) => SceneEvent("loaded", scene);
        void Unloaded(Scene scene) => SceneEvent("unloaded", scene);
        void Changed(Scene previous, Scene current) => SceneEvent("active", current);

        void OnLog(string message, string stack, LogType type)
        {
            if (type == LogType.Log) return;
            if (type == LogType.Warning) ++warnings;
            else ++errors;
            // Never copy raw logs, stack traces, IDs, exception messages or room codes.
            string category = "other";
            foreach (string kind in ErrorKinds)
                if (message != null && message.IndexOf(kind, StringComparison.OrdinalIgnoreCase) >= 0)
                {
                    category = kind;
                    break;
                }
            if (type != LogType.Warning || reported.Add(type + category))
                Emit("unity_log", $"\"severity\":\"{type}\",\"category\":\"{category}\"");
            if (traceErrors && type != LogType.Warning) TraceError(category, message);
        }

        void Status()
        {
            // Read only the live client's state after the game initializes Steamworks.
            bool ready = Steamworks.CallbackDispatcher.IsInitialized;
            bool joined = Platforms.Platform.Current is Platforms.SteamPlatform steam && steam.IsOnline;
            bool app = false, loggedOn = false, valid = false;
            if (ready && joined)
            {
                app = Steamworks.SteamUtils.GetAppID().m_AppId == 1967630;
                loggedOn = Steamworks.SteamUser.BLoggedOn();
                var id = Steamworks.SteamUser.GetSteamID();
                valid = id.IsValid() && id.BIndividualAccount();
            }
            var manager = PhoGa.PhotonNetworkManager.Instance;
            var client = manager?.Client;
            string version = Version(client?.AppSettings?.AppVersion);
            string configured = Version(manager?.AppSettings?.AppVersion);
            string state = client == null ? "absent" : client.State.ToString();
            string fields = $"\"steam_initialized\":{Bool(ready)},\"platform_joined\":{Bool(joined)}," +
                            $"\"steam_app_matches\":{Bool(app)},\"steam_logged_on\":{Bool(loggedOn)}," +
                            $"\"steam_identity_verified\":{Bool(app && loggedOn && valid)}," +
                            $"\"photon_state\":\"{state}\",\"photon_version\":\"{version}\"," +
                            $"\"configured_version\":\"{configured}\",\"in_room\":{Bool(client?.InRoom == true)}," +
                            $"\"players\":{client?.CurrentRoom?.PlayerCount ?? 0}";
            if (fields != previousStatus) Emit("status", fields);
            previousStatus = fields;
            if (hostTest && opened && ready && joined && app && loggedOn && valid)
                HostStep(state, version);
            else if (hostTest && opened)
            {
                CancelPerformance();
                if (walking) StopHost("lost_identity");
            }
            if (lobbyTest && !opened && Now > menuAfter)
            {
                if (!submitted && ready && !joined && FindFirstObjectByType<JoinWindow>() is JoinWindow join
                    && join.isActiveAndEnabled)
                {
                    // Same public Submit event as the game's normal input handler.
                    submitted = join.HandleInputAction(new Game.InputV2.InputAction { Name = "Submit" });
                    Emit("action", $"\"submit\":{Bool(submitted)}");
                    menuAfter = Now + 3;
                }
                else if (joined && app && loggedOn && valid
                         && FindFirstObjectByType<MainMenuWindow>() is MainMenuWindow main
                         && main.isActiveAndEnabled)
                {
                    opened = true;
                    // Capture the title before entering the co-op menu.
                    // A long cold preparation must not wait on a live lobby.
                    ObserveWarmup("title");
                    Emit("action", "\"menu\":\"coop\"");
                    main.OnMultiplayerClick();
                    captureAfter = Now + 5;
                }
            }
        }

        void Update()
        {
            if (stopping) return;
            if (padReady && !padReport)
            {
                try { ObservePad(); }
                catch (Exception) { StopHost("controller_observer"); return; }
            }
            try { TickPerformance(); }
            catch (Exception) { CancelPerformance(); StopHost("performance_exception"); }
            double t = Now;
            TickWarmTiming(t);
            // The disposable player can test the native watchdog at the title.
            // Never join a lobby or interrupt a world, a load, or a save.
            if (stallTest && !lobbyTest && !IsWritingSave() &&
                FindFirstObjectByType<JoinWindow>() is JoinWindow join && join.isActiveAndEnabled)
            {
                if (stallAfter == 0) stallAfter = t + 7;
                if (t >= stallAfter)
                {
                    stallTest = false;
                    Emit("stall_test", "\"stage\":\"begin\"");
                    System.Threading.Thread.Sleep(13000);
                    t = Now;
                    Emit("stall_test", "\"stage\":\"end\"");
                    timeout = t + 4;
                }
            }
            ++frames;
            if (t >= nextStatus)
            {
                nextStatus = t + 0.5;
                try { Status(); }
                catch (Exception error)
                {
                    if (reported.Add("status_failure"))
                        Emit("probe_error", $"\"stage\":\"status\",\"type\":\"{error.GetType().Name}\"");
                    if (hostTest) StopHost("observer");
                }
            }
            if (t - lastStats >= 5 || (timeout > 0 && t >= timeout))
            {
                Emit("frames", $"\"fps\":{Number(frames / Math.Max(0.001, t - lastStats))}," +
                               $"\"width\":{Screen.width},\"height\":{Screen.height}," +
                               $"\"errors\":{errors},\"warnings\":{warnings}");
                frames = 0;
                lastStats = t;
            }
            if (timeout > 0 && t >= timeout && !(hostTest && IsWritingSave()))
            {
                stopping = true;
                EndControllers();
                ReleaseCameraTest();
                CancelPerformance();
                RestoreAntialiasing();
                ReleaseMovement();
                Emit("quit_requested", "\"reason\":\"timeout\"");
                if (lobbyTest && LoadManager.Instance != null)
                {
                    var menu = FindFirstObjectByType<MainMenuController>();
                    if (menu && menu.IsShown) menu.OpenWindow(null);
                    LoadManager.Instance.TransitionQuit();
                }
                else Application.Quit();
                return;
            }
            if (!screenshots || capturing || images >= (lookTest ? 16 : 12) || t - lastCapture < 2) return;
            if (t < captureAfter && (captureIndex == CaptureTimes.Length || t < CaptureTimes[captureIndex])) return;
            while (captureIndex < CaptureTimes.Length && t >= CaptureTimes[captureIndex]) ++captureIndex;
            if (t >= captureAfter) captureAfter = double.PositiveInfinity;
            lastCapture = t;
            capturing = true;
            StartCoroutine(Capture());
        }

        IEnumerator Capture()
        {
            yield return new WaitForEndOfFrame();
            Texture2D full = null;
            try
            {
                if (stopping || Screen.width <= 0 || Screen.height <= 0) yield break;
                full = ScreenCapture.CaptureScreenshotAsTexture();
                if (full == null) throw new InvalidOperationException();
                string file = "frame-" + (++images).ToString("00", Inv) + ".png";
                File.WriteAllBytes(Path.Combine(directory, file), ImageConversion.EncodeToPNG(full));
                Emit("screenshot", $"\"file\":\"{file}\",\"width\":{full.width},\"height\":{full.height}");
            }
            catch (Exception)
            {
                screenshots = false;
                Emit("probe_error", "\"stage\":\"screenshot\"");
            }
            finally
            {
                if (full != null) Destroy(full);
                capturing = false;
            }
        }

        void OnApplicationQuit()
        {
            stopping = true;
            EndControllers();
            ReleaseCameraTest();
            CancelPerformance();
            RestoreAntialiasing();
            ReleaseMovement();
            Emit("quitting", $"\"errors\":{errors},\"warnings\":{warnings}");
        }

        void OnDestroy()
        {
            EndWarmTiming();
            EndControllers();
            ReleaseCameraTest();
            CancelPerformance();
            Application.logMessageReceived -= OnLog;
            SceneManager.sceneLoaded -= Loaded;
            SceneManager.sceneUnloaded -= Unloaded;
            SceneManager.activeSceneChanged -= Changed;
        }
    }
}
