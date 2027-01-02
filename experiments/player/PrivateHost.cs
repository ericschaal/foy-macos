// Opt-in control of the disposable player's normal UI. Never shipped in the game.
using System;
using System.IO;
using Common.Islander;
using Game.CutScenes;
using Game.InputV2;
using PhoGa;
using UI.GameMenuV2;
using UnityEngine;
using Saves = CommonGameSpecific.Serialization.GlobalSerializationManager;
using Menu = UI.GameMenu.GameMenuController;

namespace FoyDiagnostics
{
    public sealed partial class StartupProbe
    {
        bool hostTest, reload, restored, movementTested;
        UI.HUD.GameHUD walking;
        string forward;
        Vector3 startPosition;
        double pressedAt;
        readonly bool lookTest = Environment.GetEnvironmentVariable("FOY_PROBE_LOOK") == "1";
        readonly int playSeconds = int.TryParse(Environment.GetEnvironmentVariable("FOY_PROBE_PLAY_SECONDS"),
                                               out int requested) && requested >= 12 && requested <= 180
                                   ? requested : 12;
        int turns, checkedTurns;
        float initialYaw, beforeYaw;
        bool pendingLook;
        double nextTurn;
        ServerSettingsWindow settings;
        string hostStep = "lobby", lastWorldState, sceneName;
        double nextStep, readySince, videoAt;
        int lastVideo, skipRequested;
        CutScene held;
        string escape;

        static bool EmptyWorld()
        {
            foreach (var name in new[] {"saves", "saves_coop"})
            {
                string path = Path.Combine(Application.persistentDataPath, name);
                if (Directory.Exists(path) &&
                    Directory.GetFiles(path, "*", SearchOption.AllDirectories).Length != 0) return false;
            }
            return true;
        }

        static bool IsWritingSave() => Saves.IsSaving;
        static T Active<T>() where T : MonoBehaviour
        {
            var window = FindFirstObjectByType<T>();
            return window && window.isActiveAndEnabled ? window : null;
        }

        void Advance(string next, double delay = 1.5)
        {
            hostStep = next;
            nextStep = Now + delay;
            Emit("host", $"\"stage\":\"{next}\",\"reload\":{Bool(reload)}");
        }

        void StopHost(string reason)
        {
            if (hostStep == "stop") return;
            EndControllers();
            ReleaseCameraTest();
            pendingLook = false;
            CancelPerformance();
            RestoreAntialiasing();
            ReleaseMovement();
            Emit("host_stop", $"\"reason\":\"{reason}\"");
            hostStep = "stop";
            timeout = Now + 1;
        }

        // The player resets relative mouse deltas at the start of LateUpdate.
        // Queue one input for the next update, then observe the real camera.
        void LateUpdate()
        {
            if (traceErrors) ObserveCrestLate();
            if (overridePhase != null && overridePhase != "done" && !stopping && hostStep != "stop")
            {
                try { TickOverride(); }
                catch (Exception) { StopHost("override_exception"); }
            }
            if (!pendingLook || stopping) return;
            pendingLook = false;
            beforeYaw = Game.PlayerController.Instance.MainCamera.transform.eulerAngles.y;
            if (!SendLook(90f)) StopHost("look_declined");
        }

        static bool SendLook(float degrees)
        {
            var hud = UI.UIRoot.Instance.Hud;
            float scale = GameInputState.ModifyLookXPC(1f);
            return hud && scale > 0 && InputManager.IsMidLevelHandler(hud)
                && hud.HandleInputAction(new Game.InputV2.InputAction {
                    Name = "LookX", Mode = InputMethod.PC, Value = degrees / scale });
        }

        bool CheckView()
        {
            if (!lookTest || !reload) return true;
            if (Now - readySince < 5 || Now < nextTurn || pendingLook) return false;
            float yaw = Game.PlayerController.Instance.MainCamera.transform.eulerAngles.y;
            if (turns == 0) initialYaw = yaw;
            if (turns > checkedTurns)
            {
                float deviation = Mathf.Abs(Mathf.DeltaAngle(initialYaw + 90 * turns, yaw));
                bool ok = deviation < 4f;
                Emit("look", $"\"turn\":{turns},\"ok\":{Bool(ok)},\"deviation\":{Number(deviation)}," +
                     $"\"degrees\":{Number(Mathf.DeltaAngle(beforeYaw, yaw))},\"focused\":{Bool(Application.isFocused)}");
                if (!ok) { StopHost("look_mismatch"); return false; }
                checkedTurns = turns;
                captureAfter = Now + .25;
                nextTurn = Now + 2.5;
                return false;
            }
            if (turns == 4) return true;
            pendingLook = true;
            ++turns;
            nextTurn = Now + 1;
            return false;
        }

        void ReleaseMovement()
        {
            var hud = walking;
            walking = null;
            if (hud) hud.HandleSingle(forward, 0, ActionBehaviour.Button);
        }

        // Only the diagnostic HUD ignores player movement during scripted
        // comparisons. Menus, the OS and the interactive game are untouched.
        bool cameraTest;
        void HoldCameraTest()
        {
            if (!reload || cameraTest || InputManager.SuppressMidLevelHandlers) return;
            if (!OverrideRequested && !temporalTest && !flickerTest && !lightingTest && !shadowTest && !waterTest && !walkTest &&
                String.IsNullOrEmpty(performanceMode)) return;
            InputManager.SuppressMidLevelHandlers = true;
            cameraTest = true;
        }

        void ReleaseCameraTest()
        {
            RestoreOverride();
            if (!cameraTest) return;
            InputManager.SuppressMidLevelHandlers = false;
            cameraTest = false;
        }

        // Exercise the same bound input path the keyboard uses. Movement is
        // measured from the player, never assigned by the test.
        void CheckMovement()
        {
            if (movementTested || Now - readySince < 2) return;
            if (!walking)
            {
                CheckControllerLayouts();
                var hud = UI.UIRoot.Instance.Hud;
                forward = hud.InputAsset.GetEntryByAction("MoveY")?.MainPosID;
                if (String.IsNullOrEmpty(forward)) { StopHost("missing_input"); return; }
                startPosition = Game.PlayerController.Instance.Position;
                pressedAt = Now;
                walking = hud;
                if (!hud.HandleSingle(forward, 1, ActionBehaviour.Button)) StopHost("input_declined");
                return;
            }
            if (Now - pressedAt < .45) return;
            ReleaseMovement();
            Vector3 delta = Game.PlayerController.Instance.Position - startPosition;
            float distance = new Vector2(delta.x, delta.z).magnitude;
            movementTested = distance > .1f && distance < 10f;
            Emit("movement", $"\"moved\":{Bool(movementTested)},\"metres\":{Number(distance)},\"held\":{Number(Now - pressedAt)}");
            if (!movementTested) StopHost("no_movement");
        }

        // The game provides a press-and-hold option for every video. Resolve
        // the key via the active input layout and release it before the next one.
        bool Video()
        {
            var clip = Active<CutScene>();
            if (held && (clip != held || Now > videoAt + 1.9))
            {
                held.HandleSingle(escape, 0, ActionBehaviour.Button);
                held = null;
            }
            if (!clip) return false;
            if (clip.GetInstanceID() != lastVideo && InputManager.IsMidLevelHandler(clip))
            {
                lastVideo = clip.GetInstanceID();
                videoAt = Now;
                Emit("intro", "\"active\":true");
                captureAfter = Now + 1;
            }
            if (!held && clip.GetInstanceID() == lastVideo && skipRequested != lastVideo
                && Now > videoAt + 3 && InputManager.IsMidLevelHandler(clip))
            {
                escape = clip.InputAsset.GetEntryByAction("Escape")?.MainPosID;
                if (!String.IsNullOrEmpty(escape))
                {
                    held = clip;
                    skipRequested = lastVideo;
                    videoAt = Now;
                    clip.HandleSingle(escape, 1, ActionBehaviour.Button);
                }
            }
            return true;
        }

        bool ReadyForPlay()
        {
            var client = PhotonNetworkManager.Instance.Client;
            var room = client.CurrentRoom;
            if (!client.InRoom || room == null) return false;
            bool privateRoom = room.CustomProperties.TryGetValue(RoomPropertyManager.RoomPropertyKeys.IsPublic,
                                     out var value) && value is bool flag && !flag && !CoopGame.IsPublic;
            bool host = CoopGame.IsHost && PhotonNetworkHelper.IsMasterClient;
            if (CoopGame.IsPublic || room.PlayerCount > 1 || value is true)
            {
                StopHost("unexpected_room");
                return false;
            }
            bool spawned = SpawnedPlayersRegistry.IsSpawned(PhotonNetworkHelper.LocalPlayerId);
            bool ready = RoomPropertyManager.GetHostIsReady();
            bool loaded = Model.GameSceneManager.GameWasLoaded && !LoadManager.Instance.IsTransitionInProgress;
            var player = Game.PlayerController.Instance;
            bool control = player && player.CanMove && player.CanLook && !player.IsFollowing;
            var hud = loaded && UI.UIRoot.Instance ? UI.UIRoot.Instance.Hud : null;
            bool clear = Menu.Instance && !Menu.Instance.SomeWindowIsShown
                      && hud && hud.isActiveAndEnabled && InputManager.IsMidLevelHandler(hud)
                      && UI.Journal.HotKeysDemon.AllowOpeningWindows;
            // A cutscene and the HUD cannot both own the mid-level input slot.
            // Avoid a scene-wide object search every half second during control.
            // Keep checking on entry, on loss of control and until Skip is released.
            bool video = (readySince == 0 || !control || !clear || held) && Video();
            bool save = !Saves.DisableSaving && !Saves.LastCoopLoadBlocked && !Saves.IsSaving;
            if (reload && Saves.LastCoopHostPlayerDataLoaded && !Saves.LastCoopLoadBlocked &&
                !string.IsNullOrEmpty(sceneName) && Saves.LastScene == sceneName)
                restored = true;
            string record = $"\"private\":{Bool(privateRoom)},\"master\":{Bool(host)},\"players\":{room.PlayerCount}," +
                $"\"spawned\":{Bool(spawned)},\"host_ready\":{Bool(ready)},\"loaded\":{Bool(loaded)}," +
                $"\"video\":{Bool(video)},\"control\":{Bool(control)},\"clear\":{Bool(clear)}," +
                $"\"can_save\":{Bool(save)},\"restored\":{Bool(restored)}";
            if (record != lastWorldState) Emit("world", record);
            lastWorldState = record;
            return privateRoom && host && room.PlayerCount == 1 && spawned && ready && loaded &&
                   !video && control && clear && save && (!reload || restored);
        }

        void HostStep(string state, string version)
        {
            if (hostStep == "stop" || Now < nextStep) return;
            if (hostStep == "world")
            {
                if (!ReadyForPlay())
                {
                    if (overridePhase != null) StopHost("override_world");
                    if (walkStarted) StopHost("walk_world");
                    CancelPerformance();
                    ReleaseMovement();
                    ReleaseCameraTest();
                    readySince = 0;
                    return;
                }
                if (readySince == 0)
                {
                    readySince = Now;
                    ObserveWarmup("control");
                    BeginControllers();
                    captureAfter = Now + 4;
                }
                HoldCameraTest();
                CheckMovement();
                StartPadTest();
                if (!movementTested || !CompletedPadTest() || !CheckFlicker() || !CheckView() || !CheckDive() || !CheckWalk() ||
                    !CheckOverride() || Now - readySince < playSeconds || !CheckPerformance()) return;
                ReleaseCameraTest();
                EndControllers();
                ReadDirectionalShadows();
                Emit("display", $"\"width\":{Screen.width},\"height\":{Screen.height}," +
                    $"\"preset\":{Game.GraphicsSettings.CurrentPresetIndex},\"mip_limit\":{QualitySettings.globalTextureMipmapLimit}," +
                    $"\"vsync\":{QualitySettings.vSyncCount},\"target_fps\":{Application.targetFrameRate}," +
                    $"\"shadows_m\":{Number(QualitySettings.shadowDistance)},\"textures\":{Texture.currentTextureMemory}");
                Emit("playable", $"\"restored\":{Bool(restored)},\"seconds\":{Number(Now - readySince)}");
                EndWarmTiming();
                ObserveWarmup("playable");
                if (traceErrors && reload) CheckStoredChildren();
                TracePlayer();
                if (!reload) sceneName = LoadManager.Instance.GetLastLoadedSceneName();
                Menu.Instance.ShowGameMenu();
                Advance(reload ? "quit_menu" : "save_menu");
                return;
            }
            if (hostStep == "save_menu")
            {
                var menu = Active<GameMenuWindow>();
                if (!menu || !CoopGame.IsHost || Saves.DisableSaving || Saves.IsSaving) return;
                var previous = Saves.LoadCoopHeader(Saves.CurrentProfile, Saves.QuicksaveIndexToQuicksaveName(0));
                if (!String.IsNullOrEmpty(previous.LastScene)) { StopHost("occupied_slot"); return; }
                menu.OnQuickSaveClick();
                Advance("saving", 4);
                return;
            }
            if (hostStep == "saving")
            {
                if (Saves.IsSaving || !ReadyForPlay()) return;
                var slot = Saves.QuicksaveIndexToQuicksaveName(0);
                var header = Saves.LoadCoopHeader(Saves.CurrentProfile, slot);
                if (Saves.CurrentCoopSaveSlot != slot || Saves.GetLastCoopSaveSlot(Saves.CurrentProfile) != slot
                    || header.IsBroken || header.SaveInterrupted || header.LastScene != sceneName
                    || String.IsNullOrEmpty(sceneName)) { StopHost("invalid_save"); return; }
                Emit("save", "\"complete\":true");
                if (traceErrors) CheckStoredChildren();
                Menu.Instance.ShowGameMenu();
                Advance("quit_menu");
                return;
            }
            if (hostStep == "quit_menu")
            {
                var menu = Active<GameMenuWindow>();
                if (!menu || Saves.IsSaving) return;
                menu.OnQuitClick();
                Advance("quit_confirm");
                return;
            }
            if (hostStep == "quit_confirm")
            {
                var confirm = Active<GameQuitWindow>();
                if (!confirm || Saves.IsSaving || confirm.SaveOnQuit) return;
                confirm.OnQuitToMainMenu();
                Advance("return");
                return;
            }
            if (hostStep == "return")
            {
                if (!Active<MainMenuWindow>() || PhotonNetworkManager.IsInRoom) return;
                StopHost("complete");
                return;
            }
            if (state != "JoinedLobby" || version != "master_1861") return;
            switch (hostStep)
            {
                case "lobby":
                    var coop = Active<CooperativeMenuWindow>();
                    if (!coop) return;
                    coop.OnHostWorldClick();
                    Advance("selection");
                    break;
                case "selection":
                    var host = Active<HostWorldMenuWindow>();
                    if (!host) return;
                    if (reload)
                    {
                        host.OnLoadGameClick();
                        Advance("load");
                    }
                    else
                    {
                        if (!EmptyWorld()) { StopHost("existing_profile"); return; }
                        host.OnNewGameClick();
                        Advance("new");
                    }
                    break;
                case "new":
                    if (Active<NewGamePopup>()) { StopHost("existing_world"); return; }
                    var start = Active<NewGameWindow>();
                    if (!start || !(start.Parent is HostWorldMenuWindow)) return;
                    start.OnSubmit();
                    Advance("difficulty");
                    break;
                case "difficulty":
                    var difficulty = Active<DifficultySettingsWindow>();
                    if (!difficulty || !(difficulty.Parent is HostWorldMenuWindow)) return;
                    // This UI clears the current profile on Submit. Never send
                    // that event outside a verified empty, unique test profile.
                    if (Saves.CurrentProfile != "Slot1" || !EmptyWorld())
                    { StopHost("existing_profile"); return; }
                    difficulty.OnSubmit();
                    Advance("settings");
                    break;
                case "load":
                    var load = Active<SaveSlotWindow>();
                    if (!load || !load.isCoop || load.Mode != SaveSlotWindowMode.Load) return;
                    var key = Saves.QuicksaveIndexToQuicksaveName(0);
                    foreach (var view in load.GetComponentsInChildren<SaveSlotView>())
                    {
                        if (!view.IsLoadable || view.SaveSlot != key) continue;
                        var header = Saves.LoadCoopHeader(Saves.CurrentProfile, key);
                        if (header.IsBroken || header.SaveInterrupted || String.IsNullOrEmpty(header.LastScene))
                        { StopHost("invalid_save"); return; }
                        sceneName = header.LastScene;
                        load.OnSlotSelected(view);
                        load.OnSubmit();
                        Advance("settings");
                        return;
                    }
                    StopHost("missing_save");
                    break;
                case "settings":
                    settings = Active<ServerSettingsWindow>();
                    if (!settings) return;
                    if (settings.Public) { StopHost("public"); return; }
                    settings.OnSubmit();
                    Advance("character");
                    break;
                case "character":
                    var character = Active<MultiplayerCharacterWindow>();
                    if (!character) return;
                    if (!settings || settings.Public) { StopHost("public"); return; }
                    character.OnActivate();
                    Advance("world", .25);
                    break;
            }
        }
    }
}
