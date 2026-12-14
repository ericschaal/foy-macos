# Controller layouts for the Mac player

The supplied game reads Unity Input System control paths. Its Xbox bindings use
`/XInputControllerWindows/`. Its PlayStation bindings use
`/DualSenseGamepadHID/`, and its input manager already maps DualShock 4
paths to that prefix. The Windows build of Unity Input System 1.6.3 omits
the Mac Xbox HID layouts.

This package builds [Unity's 1.6.3 sources](https://packages.unity.com/com.unity.inputsystem)
with the Mac standalone flags. The [two-line change](xbox-paths.patch) gives
the wired and wireless Xbox registrations distinct namespaced layout names.
[Unity's device builder](https://github.com/Unity-Technologies/InputSystem/blob/1.6.3/Packages/com.unity.inputsystem/InputSystem/Devices/InputDeviceBuilder.cs#L165-L174)
uses the suffix after the last colon as the device name. That makes the first
Xbox device's paths match the game while preserving the separate Mac HID
decoders. Unity still assigns unique names to additional devices.

| Controller | Unity layout registration | First device path prefix |
|---|---|---|
| Wired Xbox HID | `XboxGamepadMacOS::XInputControllerWindows` | `/XInputControllerWindows/` |
| Wireless Xbox HID | `XboxOneGampadMacOSWireless::XInputControllerWindows` | `/XInputControllerWindows/` |
| DualShock 4 | `DualShock4GamepadHID` | `/DualShock4GamepadHID/` |
| DualSense | `DualSenseGamepadHID` | `/DualSenseGamepadHID/` |

The spelling `Gampad` comes from this Unity release. The patch preserves
[Unity's wired and wireless matchers](https://github.com/Unity-Technologies/InputSystem/blob/1.6.3/Packages/com.unity.inputsystem/InputSystem/Plugins/XInput/XInputSupport.cs)
and [PlayStation detection](https://github.com/Unity-Technologies/InputSystem/blob/1.6.3/Packages/com.unity.inputsystem/InputSystem/Plugins/DualShock/DualShockSupport.cs).
Other HID devices can appear as generic joysticks. Support for a particular
connection, firmware revision or virtual gamepad needs a live test.

## Reproduce and verify

Run from the repository root in the project's Python environment, with the
original game in `game/` and a .NET runtime on the path.

```sh
python runtime.py
python -m input.build
python -m unittest -v input.test_build text.test_build
```

The [source builder](build.py) checks the original DLL, Unity's compiler and
the editor's `unity-4.8-api/mscorlib.dll` reference. The latter preserves
the compiler's original interface ordering. It is a build dependency only.
Keep the verified `com.unity.inputsystem-1.6.3.tgz` under `.build/input/`
and the runtime components under `.build/runtime/` for offline builds.
The [Unity release archive](https://download.packages.unity.com/com.unity.inputsystem/-/com.unity.inputsystem-1.6.3.tgz)
is checked against its pinned SHA-256 and the registry's SHA-1.

1. Rebuild the unmodified Windows release. The same [metadata and IL
   comparison](../text/verify.py) used for TextMesh Pro checks all 5,589
   original method bodies byte for byte.
2. Build stock Mac and patched Mac variants. The [script manifest generator](script_data.py)
   preserves shared script entries and accounts for the different platform
   classes. Both original player startup hooks remain in place.
3. [Compare the two Mac builds](verify.py). Only the two name arguments in
   `XInputSupport.Initialize` may change. Check the original assembly identity,
   dependency list and all 23 top-level Input System type references in the
   three consuming assemblies.
4. Run [100 offline checks](PathTests.cs) in a standalone .NET process.
   The test uses synthetic descriptors, inspects the actual HID control
   declarations and builds paths through Unity's public control APIs. It
   models the layout suffix rule. A separate [IL test](test_build.py) checks
   that Unity's builder still strips namespaces. The checks never enumerate
   connected devices or launch the game.

The outputs are `.build/input/Unity.InputSystem.dll`, `verification.json`
and `LICENSE.md`. The app uses the original gameplay and networking
assemblies, `ScriptingAssemblies.json` and `RuntimeInitializeOnLoads.json`.

## Steam Input and live verification

Steam sign-in, a controller visible to Unity, and a Steam Input gamepad
association are separate observations. [Valve's gamepad emulation](https://partner.steamgames.com/doc/features/steam_controller/steam_input_gamepad_emulation_bestpractices)
can provide Xbox-style input. Unity still needs to recognize the device
description it receives. This package leaves Steam's settings, action sets
and controller ownership alone. It never forces a generic HID to use an
Xbox decoder.

With one controller connected, use the normal foreground game window.
Check left-stick menu navigation, south-button confirmation, east-button
cancel, then movement and camera control in a world. Check for double
input and changes in the displayed prompts.

The [private host diagnostic](../diagnostics/README.md#testing-controller-input)
uses the game's signed-in client and an isolated save. `--controllers`
samples once after entering the world. `--pad-test` repeats that sample
when the stick test completes or times out. The controller report keeps
the initial counts at the top level and the second sample under `late`.
Earlier logs and single-sample runs have `late: null`. A missing opt-in
field means that setting was never sampled.

| Report field | What the sample establishes |
|---|---|
| `sample_focused` | Whether the game window had focus at that instant |
| `steam_playstation_opted_in` | Steam's [session setting for PlayStation controllers](https://partner.steamgames.com/doc/api/ISteamInput#GetSessionInputConfigurationSettings) |
| `steam_playstation_connected` | Number of Steam Input handles identified as PS4 or PS5 |
| `steam_playstation_emulated` | Number of those handles that map to a [gamepad slot](https://partner.steamgames.com/doc/api/ISteamInput#GetControllerForGamepadIndex) and back |
| `playstation_paths` and `xbox_paths` | Unity gamepad paths recognized by the game |
| `controller_play` in the host report | Stick activity accompanied by movement and camera change using the game's active controller mode |

A physical DualSense passed movement and camera checks in a private Steam
co-op session using the PlayStation path. The earlier probe saw no Steam
Input handles or slots at its initial sample. It did not sample again after
the stick movements. This establishes direct controller play. A custom
Steam remap still needs its own test.

To confirm a particular remap, compare a harmless, distinctive
[per-game binding](https://partner.steamgames.com/doc/features/steam_controller/getting_started_for_players)
with its normal behavior in a menu, then restore the previous layout.
Keyboard or mouse emulation can work without a gamepad slot. The diagnostic
does not change any mappings or record individual button presses.
Keep the [direct local development launch](https://partner.steamgames.com/doc/sdk/api#SteamAPI_RestartAppIfNecessary)
and adjacent `steam_appid.txt` for this prototype. That file supplies
the game identity without guaranteeing that a Steam layout is active.

## Upstream

Input System © 2023 Unity Technologies. Version 1.6.3 identifies source
revision `0d0891efc00ce912af6f03974eac0b8afd20a8ac`. The build preserves
the package's [Unity Companion License](https://unity.com/legal/licenses/unity-companion-license)
notice alongside the verified DLL.
