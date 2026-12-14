// Optional observation in the disposable player. No button reads, actions,
// configuration changes, device names, input handles or account IDs in logs.
using System;
using Game.InputV2;
using Steamworks;
using UnityEngine.InputSystem;
using UnityEngine;
using UserInput = Game.InputV2.InputManager;

namespace FoyDiagnostics
{
    public sealed partial class StartupProbe
    {
        bool controllersStarted, controllersChecked, steamInputActive;
        readonly bool padTest = Environment.GetEnvironmentVariable("FOY_PROBE_PAD_TEST") == "1";
        bool padReady, padMoved, padLooked, padXbox, padPS, padReport;
        double padSince;
        Vector3 padOrigin;
        Quaternion padDirection;

        void StartPadTest()
        {
            if (!padTest || padReady || !reload || !movementTested || Now - readySince < 5) return;
            var player = Game.PlayerController.Instance;
            padOrigin = player.Position;
            padDirection = player.MainCamera.transform.rotation;
            padSince = Now;
            padReady = true;
            Emit("pad_ready", "\"seconds\":60");
        }

        // Inspect only the two gameplay sticks in the focused private player.
        // Record booleans for movement and view change, never raw input.
        void ObservePad()
        {
            if (!padReady || padReport || hostStep != "world" || readySince == 0 || !Application.isFocused) return;
            var player = Game.PlayerController.Instance;
            if (!player || !player.MainCamera) return;
            foreach (var pad in Gamepad.all)
            {
                string path = UserInput.RemapPath(pad.buttonSouth.path);
                bool ps = path.StartsWith("/DualSenseGamepadHID/") && UserInput.LastInputMethod == InputMethod.PS;
                bool xbox = path.StartsWith("/XInputControllerWindows/") && UserInput.LastInputMethod == InputMethod.XBox;
                if (!ps && !xbox) continue;
                Vector3 delta = player.Position - padOrigin;
                bool move = pad.leftStick.ReadValue().sqrMagnitude > .12f &&
                            new Vector2(delta.x, delta.z).magnitude > .12f;
                bool look = pad.rightStick.ReadValue().sqrMagnitude > .12f &&
                            Quaternion.Angle(padDirection, player.MainCamera.transform.rotation) > 2f;
                if (!move && !look) continue;
                padPS |= ps;
                padXbox |= xbox;
                padMoved |= move;
                padLooked |= look;
            }
        }

        bool CompletedPadTest()
        {
            if (!padTest) return true;
            if (!padReady) return false;
            if (!(padMoved && padLooked) && Now - padSince < 60) return false;
            if (!padReport)
            {
                Emit("pad_play", $"\"playstation\":{Bool(padPS)},\"xbox\":{Bool(padXbox)}," +
                     $"\"movement\":{Bool(padMoved)},\"camera\":{Bool(padLooked)}");
                padReport = true;
            }
            return true;
        }

        void OnGUI()
        {
            if (!padReady || padReport || stopping || hostStep != "world") return;
            string prompt = !Application.isFocused ? "Click the test window to focus" :
                            !padLooked ? "Move the RIGHT stick to turn the camera" :
                            !padMoved ? "Move the LEFT stick briefly to walk" : "Both sticks detected";
            var style = new GUIStyle(GUI.skin.box) { fontSize = 21, alignment = TextAnchor.MiddleCenter };
            GUI.Box(new Rect((Screen.width - 620) / 2f, 20, 620, 56),
                $"Controller check    ·    {prompt}    ·    {Mathf.Max(0, 60 - (int)(Now - padSince))}s", style);
        }

        static bool LicensedSteamClient() =>
            CallbackDispatcher.IsInitialized &&
            Platforms.Platform.Current is Platforms.SteamPlatform steam && steam.IsOnline &&
            SteamUtils.GetAppID().m_AppId == 1967630 &&
            SteamUser.BLoggedOn() && SteamApps.BIsSubscribed();

        // The game already calls SteamAPI.RunCallbacks on each update.
        // Allow several frames between initialization and the single sample.
        void BeginControllers()
        {
            if (controllersStarted || Environment.GetEnvironmentVariable("FOY_PROBE_CONTROLLERS") != "1")
                return;
            controllersStarted = true;
            bool licensed = false;
            try
            {
                licensed = LicensedSteamClient();
                if (licensed) steamInputActive = SteamInput.Init(false);
            }
            catch (Exception) { /* Report only the failed stage, never native messages. */ }
            Emit("controllers_begin", $"\"licensed\":{Bool(licensed)},\"initialized\":{Bool(steamInputActive)}");
        }

        void CheckControllerLayouts()
        {
            if (!controllersStarted || controllersChecked) return;
            controllersChecked = true;
            bool macXbox = false, winXbox = false, dualShock = false, dualSense = false;
            foreach (var layout in InputSystem.ListLayouts())
            {
                macXbox |= layout.StartsWith("Xbox", StringComparison.Ordinal) && layout.Contains("MacOS");
                winXbox |= layout == "XInputControllerWindows";
                dualShock |= layout == "DualShock4GamepadHID";
                dualSense |= layout == "DualSenseGamepadHID";
            }
            // FOY matches remapped control paths, independently of layout registration.
            int xbox = 0, ps = 0, other = 0;
            foreach (var pad in Gamepad.all)
            {
                string path = pad.buttonSouth == null ? "" : InputManager.RemapPath(pad.buttonSouth.path);
                if (path.StartsWith("/XInputControllerWindows/", StringComparison.Ordinal)) ++xbox;
                else if (path.StartsWith("/DualSenseGamepadHID/", StringComparison.Ordinal)) ++ps;
                else ++other;
            }

            bool sampled = false;
            int connected = 0, emulated = 0, slots = 0;
            try
            {
                if (steamInputActive && LicensedSteamClient())
                {
                    var handles = new InputHandle_t[Constants.STEAM_INPUT_MAX_COUNT];
                    connected = SteamInput.GetConnectedControllers(handles);
                    // Steam documents four gamepad slots. A controller can be
                    // connected without providing gamepad emulation.
                    var gamepads = new InputHandle_t[4];
                    for (int i = 0; i < gamepads.Length; ++i)
                    {
                        gamepads[i] = SteamInput.GetControllerForGamepadIndex(i);
                        if (gamepads[i] != default) ++slots;
                    }
                    for (int i = 0; i < connected; ++i)
                    {
                        int index = SteamInput.GetGamepadIndexForController(handles[i]);
                        if (index >= 0 && index < gamepads.Length && gamepads[index] == handles[i]) ++emulated;
                    }
                    sampled = true;
                }
            }
            catch (Exception) { connected = emulated = slots = 0; }
            Emit("controllers", $"\"mac_xbox_layout\":{Bool(macXbox)},\"windows_xbox_layout\":{Bool(winXbox)}," +
                $"\"dualshock_layout\":{Bool(dualShock)},\"dualsense_layout\":{Bool(dualSense)}," +
                $"\"unity_gamepads\":{Gamepad.all.Count},\"unity_joysticks\":{Joystick.all.Count}," +
                $"\"xbox_paths\":{xbox},\"playstation_paths\":{ps},\"other_paths\":{other}," +
                $"\"steam_sampled\":{Bool(sampled)},\"steam_connected\":{connected}," +
                $"\"steam_emulated\":{emulated},\"steam_slots\":{slots}");
        }

        void EndControllers()
        {
            if (!steamInputActive) return;
            steamInputActive = false;
            bool shutdown = false;
            try
            {
                if (CallbackDispatcher.IsInitialized) shutdown = SteamInput.Shutdown();
            }
            catch (Exception) { /* The game may already have shut Steam down. */ }
            Emit("controllers_end", $"\"shutdown\":{Bool(shutdown)}");
        }
    }
}
