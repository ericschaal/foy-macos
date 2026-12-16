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

```sh
./foy convert "/path/to/Windows install" --launcher
./foy verify "/path/to/Windows install" --offline
```

The [Rust package builder](../compiler/titles/foy/src/packages/unity.rs)
checks the original Windows DLL, the Unity Input System 1.6.3 archive and
the compiler inputs. It reconstructs the [MonoScript tables](../compiler/titles/foy/src/packages/scripts.rs)
and applies [the source change](xbox-paths.patch) before compiling for macOS.
The output must reproduce the previously reviewed assembly digest exactly.
Both the release inventory and the installed file are checked on verification.

[PathTests.cs](PathTests.cs) runs 100 layout and path checks against the
rebuilt DLL. They cover the two macOS Xbox layouts and the Windows binding
paths the game expects. A real device and Steam session are needed to
check live input and glyph selection.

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
