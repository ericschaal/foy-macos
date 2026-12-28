//! Link the player entry and optional launcher into one executable.
//! AppKit and Unity are linked here. Only the headless fixtures run at build time.
mod fixtures;

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use object::{Architecture, Object, ObjectKind, macho::PLATFORM_MACOS, read::macho::MachOFile64};
use unity_packager::{copy, run, sign, verify_signature};

use crate::Player;

const PROGRESS: &str = "UnityPortShaderProgress";
pub const EMBEDDED_KEY: &str = "UnityPortEmbeddedLauncher";
pub const PLAY_ARGUMENT: &str = "--unity-port-play";
const APPKIT: &[&str] = &["AppKit", "Foundation"];
const UNITY: &str = "@executable_path/../Frameworks/UnityPlayer.dylib";
const EXPORTS: &[&str] = &[
    "_UnityPortBeginShaderPreparation",
    "_UnityPortShaderPreparationProgress",
    "_UnityPortEndShaderPreparation",
    "_UnityPortSteamInitializationFailed",
];

fn sources(root: &Path) -> PathBuf {
    root.join("runtime/native")
}

fn compiler(root: &Path, names: &[&str], player: Player<'_>) -> Command {
    let folder = sources(root);
    let mut cmd = Command::new("/usr/bin/xcrun");
    cmd.args([
        "--sdk",
        "macosx",
        "clang",
        "-target",
        "arm64-apple-macos11.0",
        "-O2",
        "-fobjc-arc",
        "-fblocks",
        "-Wall",
        "-Wextra",
        "-Werror",
    ]);
    for (name, value) in [
        ("UNITY_PORT_NAME", player.product),
        ("UNITY_PORT_EXECUTABLE", player.executable),
        ("UNITY_PORT_PLAYER_ID", player.identifier),
        ("UNITY_PORT_STEAM_ID", player.steam_id),
    ] {
        cmd.arg(format!("-D{name}=@\"{}\"", value.replace('"', "\\\"")));
    }
    cmd.arg(format!(
        "-DUNITY_PORT_LOG_DIR=\"{}\"",
        player.log_directory()
    ));
    cmd.args(names.iter().map(|name| folder.join(name)));
    cmd
}

fn compile(mut cmd: Command, binary: &Path, frameworks: &[&str]) -> Result<()> {
    for framework in frameworks {
        cmd.arg("-framework").arg(framework);
    }
    run(cmd.arg("-o").arg(binary))?;
    check_executable(binary, None)
}

fn check_executable(path: &Path, player: Option<bool>) -> Result<()> {
    let bytes = fs::read(path)?;
    let file = MachOFile64::<object::LittleEndian>::parse(bytes.as_slice())?;
    let version = file
        .build_version()?
        .context("missing macOS deployment target")?;
    ensure!(
        file.kind() == ObjectKind::Executable
            && file.architecture() == Architecture::Aarch64
            && version.platform.get(file.endian()) == PLATFORM_MACOS
            && version.minos.get(file.endian()) == 11 << 16,
        "expected an arm64 macOS 11 executable at {}",
        path.display()
    );
    if let Some(embedded) = player {
        let exports = file.exports()?;
        ensure!(
            exports.iter().any(|e| e.name() == b"_UnityPortRunLauncher") == embedded,
            "launcher export differs from the requested player layout"
        );
        for name in EXPORTS {
            ensure!(
                exports.iter().any(|e| e.name() == name.as_bytes()),
                "missing player export {name}"
            );
        }
        ensure!(
            file.imports()?
                .iter()
                .any(|i| i.library() == UNITY.as_bytes()),
            "entry must link to the bundled UnityPlayer.dylib"
        );
    }
    Ok(())
}

fn compile_player(
    root: &Path,
    binary: &Path,
    unity: &Path,
    player: Player<'_>,
    providers: &[&str],
    embedded: bool,
) -> Result<()> {
    let mut files = vec![
        "ReadSettings.m",
        "PlayerEntry.mm",
        "Preparation.m",
        "PreparationStore.m",
        "HangReports.m",
        "ManagedFrames.m",
    ];
    files.extend_from_slice(providers);
    if embedded {
        files.extend(["Settings.m", "Launcher.m"]);
    }
    let mut cmd = compiler(root, &files, player);
    if embedded {
        cmd.arg("-DUNITY_PORT_EMBEDDED_LAUNCHER=1");
    }
    cmd.arg(unity).args(["-lc++", "-Wl,-export_dynamic"]);
    compile(
        cmd,
        binary,
        &["Foundation", "Metal", "AppKit", "QuartzCore"],
    )
}

pub fn entry(root: &Path, contents: &Path, player: Player<'_>, embedded: bool) -> Result<()> {
    player.validate()?;
    let unity = contents.join("Frameworks/UnityPlayer.dylib");
    ensure!(
        unity.symlink_metadata()?.is_file(),
        "missing staged UnityPlayer.dylib"
    );
    let scratch = tempfile::tempdir()?;
    let work = scratch.path();
    fixtures::entry(root, work, embedded).context("player startup and Steam error handling")?;
    fixtures::helpers(root, work).context("shader preparation and hang reporting")?;

    // Run the signed helper in isolation. Launching it from a partially
    // assembled game can trigger assessment of all of the bundled resources.
    let helper = work.join(PROGRESS);
    compile(
        compiler(root, &["ShaderProgress.m"], player),
        &helper,
        APPKIT,
    )?;
    sign(&helper)?;
    verify_signature(&helper)?;
    fixtures::progress(&helper)?;
    let destination = contents.join("Helpers").join(PROGRESS);
    copy(&helper, &destination)?;
    verify_signature(&destination)?;

    let binary = work.join("Player");
    let mut providers = vec!["SteamStartup.m"];
    if embedded {
        fixtures::settings(root, work).context("launcher settings")?;
        providers.push("LauncherApp.m");
    }
    compile_player(root, &binary, &unity, player, &providers, embedded)?;
    check_executable(&binary, Some(embedded))?;
    copy(&binary, &contents.join("MacOS").join(player.executable))
}
