// Optional read-only measurements in the isolated private host. Never persist
// message bodies, stack strings, file names, room names or object identifiers.
using System;
using System.Reflection;
using System.Text;
using UnityEngine;
using Manager = Model.GameSceneManager;

namespace FoyDiagnostics
{
    public sealed partial class StartupProbe
    {
        bool traceErrors;
        int tracedErrors;

        static string MethodIds()
        {
            // The release player can omit script stacks from Player.log.
            // Resolve MethodDef row numbers against the local, pinned inputs
            // offline. No arguments, source paths or instruction addresses.
            var result = new StringBuilder();
            var call = new System.Diagnostics.StackTrace(false);
            int count = 0;
            bool observer = false;
            for (int i = 0; i < call.FrameCount && count < 24; ++i)
            {
                var method = call.GetFrame(i)?.GetMethod();
                if (method == null) continue;
                string module = method.Module.Assembly.GetName().Name;
                if (module == "FoyDiagnostics")
                {
                    if (count > 0) observer = true;
                    continue;
                }
                if (!(module is "Assembly-CSharp" or "Assembly-CSharp-firstpass" or
                      "Crest" or "Photon.Realtime" or "PhotonClient" or "Unity.InputSystem" or
                      "Unity.Postprocessing.Runtime" or "com.rlabrecque.steamworks.net" or "Unity.TextMeshPro"))
                    continue;
                int token = method.MetadataToken;
                if ((token >> 24) != 6) continue;
                if (count++ > 0) result.Append(',');
                result.Append("[\"").Append(module).Append("\",").Append(token & 0x00ffffff).Append(']');
            }
            return $"\"methods\":[{result}],\"observer_caller\":{Bool(observer)}";
        }

        static string SceneState()
        {
            // Several of the game's public accessors emit the very errors
            // being measured. Read the backing fields without calling them.
            const BindingFlags fields = BindingFlags.NonPublic | BindingFlags.Instance;
            var manager = (Manager)typeof(Manager).GetField("_instance",
                BindingFlags.NonPublic | BindingFlags.Static).GetValue(null);
            if (!manager) return "\"manager\":false";
            var provider = typeof(Manager).GetField("_sceneInstanceProvider", fields).GetValue(manager);
            var controller = provider == null ? null : (Game.PlayerController)typeof(Model.SceneInstanceProvider)
                .GetField("_playerController", fields).GetValue(provider);
            bool initialized = (bool)typeof(Manager).GetField("_wasInit", fields).GetValue(manager);
            var level = (Model.LevelInstanceProvider)typeof(Manager).GetField("_levelIntanceManager", fields)
                .GetValue(manager);
            return $"\"manager\":true,\"level\":{Bool(level)},\"initialized\":{Bool(initialized)}," +
                   $"\"controller_reference\":{Bool(!ReferenceEquals(controller, null))}," +
                   $"\"controller_alive\":{Bool(controller)}";
        }

        void TraceError(string category, string message)
        {
            if (++tracedErrors > 64) return;
            try
            {
                string evidence = $"\"frame\":{Time.frameCount},\"category\":\"{category}\"," + MethodIds();
                if (category is "OnJoinRoomFailed" or "Failed to join room")
                {
                    bool missing = message.Contains("32758") &&
                        message.IndexOf("Game does not exist", StringComparison.OrdinalIgnoreCase) >= 0;
                    evidence += $",\"room_missing\":{Bool(missing)}";
                }
                else if (category is "SceneInstance: PlayerController not specified" or
                         "Access to game level instance before invoke Init" or "Can't find position for player placement")
                    evidence += "," + SceneState();
                Emit("error_trace", evidence);
                if (category == "Failed to retreive ocean collison data") ObserveCrestError();
            }
            catch (Exception) { Emit("probe_error", "\"stage\":\"error_trace\""); }
        }

        void TracePlayer()
        {
            if (!traceErrors) return;
            try { Emit("player_before_exit", $"\"frame\":{Time.frameCount}," + SceneState()); }
            catch (Exception) { Emit("probe_error", "\"stage\":\"player_before_exit\""); }
        }
    }
}
