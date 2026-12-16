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

use crate::source::{EXECUTABLE, IDENTIFIER, PRODUCT, STEAM_ID};

const PROGRESS: &str = "FOYShaderProgress";
pub const EMBEDDED_KEY: &str = "FOYEmbeddedLauncher";
pub const PLAY_ARGUMENT: &str = "--foy-play";
const APPKIT: &[&str] = &["AppKit", "Foundation"];
const UNITY: &str = "@executable_path/../Frameworks/UnityPlayer.dylib";
const EXPORTS: &[&str] = &[
    "_FOYBeginShaderPreparation",
    "_FOYShaderPreparationProgress",
    "_FOYEndShaderPreparation",
    "_FOYSteamInitializationFailed",
];

fn sources(root: &Path) -> PathBuf {
    root.join(crate::source::ADAPTER).join("launcher")
}

fn compiler(root: &Path, names: &[&str]) -> Command {
    compiler_for(root, names, IDENTIFIER)
}

fn compiler_for(root: &Path, names: &[&str], player_id: &str) -> Command {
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
    ])
    .arg(format!(r#"-DFOY_NAME=@"{PRODUCT}""#))
    .arg(format!(r#"-DFOY_PLAYER_ID=@"{player_id}""#))
    .arg(format!(r#"-DFOY_STEAM_ID=@"{STEAM_ID}""#))
    .args(names.iter().map(|name| folder.join(name)));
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
            exports.iter().any(|e| e.name() == b"_FOYRunLauncher") == embedded,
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
    player: &Path,
    id: &str,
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
    let mut cmd = compiler_for(root, &files, id);
    if embedded {
        cmd.arg("-DFOY_EMBEDDED_LAUNCHER=1");
    }
    cmd.arg(player).args(["-lc++", "-Wl,-export_dynamic"]);
    compile(cmd, binary, &["Foundation", "Metal", "AppKit"])
}

pub fn entry(root: &Path, contents: &Path, embedded: bool) -> Result<()> {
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
    compile(compiler(root, &["ShaderProgress.m"]), &helper, APPKIT)?;
    sign(&helper)?;
    verify_signature(&helper)?;
    fixtures::progress(&helper)?;
    let destination = contents.join("Helpers").join(PROGRESS);
    copy(&helper, &destination)?;
    verify_signature(&destination)?;

    let binary = work.join(EXECUTABLE);
    let mut providers = vec!["SteamStartup.m"];
    if embedded {
        fixtures::settings(root, work).context("launcher settings")?;
        providers.push("LauncherApp.m");
    }
    compile_player(root, &binary, &unity, IDENTIFIER, &providers, embedded)?;
    check_executable(&binary, Some(embedded))?;
    copy(&binary, &contents.join("MacOS").join(EXECUTABLE))
}
