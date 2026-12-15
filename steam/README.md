# Steam support for the local Mac conversion

Use [the converter](../README.md#convert) to build the Steam integration as part of the signed app. The first run downloads [Steamworks.NET 20.1.0](https://github.com/rlabrecque/Steamworks.NET/releases/tag/20.1.0) into the ignored build directory. The builder checks the source revision, Unity compiler, rebuilt wrapper and universal library. To reproduce this step alone, set `FOY_GAME_DIR` to the Windows installation, then run `python3.13 -m runtime` and `python3.13 -m steam.build` from the repository root. Set `FOY_OFFLINE=1` to use the cached dependencies only.

The script compiles the original runtime sources for Unity macOS, selects the ARM64 slice of the SDK 1.53a library, signs the local bundle and runs offline checks. The native library declares macOS 11.0 and ARM64, which are compatible with M1. The M1 runtime and performance still need hardware testing.

The [assembler](../assemble.py) verifies the files in `.build/steam/stage/Contents/` and includes them before signing. The overlay supplies the following files.

* `Resources/Data/Managed/com.rlabrecque.steamworks.net.dll` replaces the Windows-specific managed wrapper.
* `PlugIns/steam_api.bundle` supplies the matching native library for the wrapper's `steam_api` imports.
* `Resources/Notices/Steamworks.NET.txt` carries the wrapper license.

The wrapper uses the upstream exception logger, `UnityEngine.Debug.LogException`. The shipped Windows wrapper forwards exceptions to the game's `D.LogException` helper. The Mac build has the same public signatures and uses the upstream 4-byte callback packing. The original gameplay and Photon assemblies stay unchanged.

The compiler takes [Steam.cs](../vendor/steamworks.net/Steam.cs) from our
source fork and all other files from the pinned checkout. If client or
interface initialization returns false, a private, argument-free call to
`FOYSteamInitializationFailed` lets the native player explain the error
before the game quits. The result, callback setup and shutdown remain
under Steamworks.NET and the game's control. The original Unity entry
used by some diagnostic builds has no such export. Those builds still
receive the failure result.

## What the checks prove

The builder starts two isolated instances of Unity's Mac Mono VM to compare the original and rebuilt wrapper's assembly identity, exported types, public member signatures and Steam SDK imports. [CheckLayout.cs](CheckLayout.cs) tests the new wrapper's pack-size sentinel, manual callback structure, three stats callbacks used by `Platforms.SteamPlatform` and the private startup notification. It never calls `SteamAPI.Init`. The co-op audit accepts the previous wrapper only at its pinned digest and checks the exact imports for each revision.

For Steam build 26728037, all 924 wrapper imports exported by the supplied Windows DLL were also exported on ARM64. Six additional wrapper declarations are missing on both platforms. Those names appear in `.build/steam/verification.json`. The separate encrypted-ticket SDK isn't shipped with this game and its optional imports are excluded from that count. The official wrapper's `DllCheck.Test()` is a no-op in this build, so the script verifies hashes, symbols and code signatures independently.

## Live checks

Use the signed-in Mac Steam client and a license for app 1967630. For a direct local development launch follow [Valve's app-ID instructions](https://partner.steamgames.com/doc/sdk/api). This Unity Mac player changes its working directory to the directory containing the app bundle. The assembler places the local development file `steam_appid.txt` containing `1967630` beside each app. Keep the file there. Starting this Windows-only listing through the Steam Play button on macOS produces an invalid platform error.

* For a [copied installation](../launcher/README.md#moving-the-game-to-another-mac), restore the original `steam_appid.txt` beside the game if prompted. The native entry reads that directory independently of the caller's working directory. When the file is absent, a matching app ID already supplied by the client can identify the game. Steamworks always handles account and ownership checks.
* If the app exits before the menu, check `~/Library/Logs/Odinsoft/Survival Fountain of Youth/Player.log` before restarting. A missing client produces `SteamAPI_IsSteamRunning() did not locate a running instance of Steam`. Open the Mac client and sign in. The game calls `Application.Quit` when initialization fails, so a macOS crash report may be absent.
* For other failures check the Unity log for a missing `steam_api` library or invalid code signature. `SteamPlatform.Awake` also exits when Steam requests a relaunch.
* If native initialization succeeds but the wrapper reports failure, [Steamworks.NET initializes a client interface table](https://github.com/rlabrecque/Steamworks.NET/blob/53d17180582752d7d8c9a757742da3a52dfc33d4/com.rlabrecque.steamworks.net/Runtime/Steam.cs#L304-L409). A missing interface can fail this second stage. Confirm the matching bundle is loaded.
* Confirm Steam identity, callback delivery and owned DLC before testing rooms. Use two different licensed accounts, the same game build and the same Photon region. For this build the matchmaking version is `Coop_1842`. Test joining a stock Windows host and a Windows player joining a Mac host. Follow the [co-op checklist](../diagnostics/CROSSPLAY.md) to check scene transitions, synchronisation and save/rejoin.
