//! Exercise the real native code using a substitute PlayerMain, synthetic
//! Steam status and disposable settings. Nothing touches a live game profile.
#[cfg(test)]
mod ui;

use std::{
    fs::{self, File},
    io::{Write, pipe},
    os::unix::{
        fs::{DirBuilderExt, PermissionsExt, symlink},
        process::CommandExt,
    },
    path::Path,
    process::{Command, Output, Stdio},
    time::Duration,
};

use crate::options::{Aa, Settings};
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use wait_timeout::ChildExt;

use super::{APPKIT, EXECUTABLE, IDENTIFIER, PRODUCT, STEAM_ID, compile, compile_player, compiler};

#[test]
#[ignore = "requires macOS and Xcode but no game files or Steam session"]
fn native_startup_contract() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let scratch = tempfile::tempdir()?;
    let work = scratch.path();
    entry(&root, work, false)?;
    let panel = tempfile::tempdir()?;
    entry(&root, panel.path(), true)?;
    helpers(&root, work)?;
    settings(&root, work)
}

fn launch(command: &mut Command) -> Result<Output> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting {command:?}"))?;
    // macOS may queue a new executable behind another app's first-launch
    // assessment. Allow for that delay even when the fixture itself runs fast.
    const STARTUP_TIMEOUT: Duration = Duration::from_secs(90);
    if child.wait_timeout(STARTUP_TIMEOUT)?.is_none() {
        let _ = child.kill();
        child.wait()?;
        bail!("native fixture timed out after {STARTUP_TIMEOUT:?}: {command:?}");
    }
    Ok(child.wait_with_output()?)
}

fn check(command: &mut Command) -> Result<()> {
    let out = launch(command)?;
    ensure!(
        out.status.success(),
        "native fixture failed: {command:?} ({})\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

pub(super) fn helpers(root: &Path, work: &Path) -> Result<()> {
    let home = work.join("fixture-home");
    fs::DirBuilder::new().mode(0o700).create(&home)?;
    let reports = work.join("CheckHangReports");
    compile(compiler(root, &["HangTests.m"]), &reports, &[])?;
    check(Command::new(reports).arg(home))?;

    let store = work.join("CheckStore");
    compile(
        compiler(root, &["PreparationStore.m", "StoreTests.m"]),
        &store,
        &["Foundation", "Metal"],
    )?;
    check(Command::new(store).arg(work))?;

    let progress = work.join("CheckProgress");
    compile(compiler(root, &["ProgressTests.m"]), &progress, APPKIT)?;
    check(&mut Command::new(progress))
}

pub(super) fn progress(binary: &Path) -> Result<()> {
    // Pre-fill and close the producer before spawning the helper. It observes
    // completion during its initial probe and never needs to open a window.
    let (reader, mut writer) = pipe()?;
    writer.write_all(b"0\n4\n12\n")?;
    drop(writer);
    check(Command::new(binary).arg("12").stdin(reader))
}

fn player_fixture(folder: &Path, id: &str) -> Result<Settings> {
    let player = folder.join(format!("{PRODUCT}.app/Contents"));
    fs::create_dir_all(player.join("MacOS"))?;
    fs::write(folder.join(".foy-test-only"), [])?;
    let executable = player.join("MacOS").join(EXECUTABLE);
    fs::write(&executable, "fixture")?;
    fs::set_permissions(executable, fs::Permissions::from_mode(0o700))?;
    plist::to_file_xml(
        player.join("Info.plist"),
        &json!({
        "CFBundleIdentifier": id, "CFBundleExecutable": EXECUTABLE, "CFBundleName": PRODUCT
        }),
    )?;
    let manifest = json!({
        "game": PRODUCT, "diagnostic": false, "bundle_identifier": id, "arch": "arm64",
        "fixes": {"version":1,"aa":true,"controls":["aa","prewarm","hang-reports","taa-shared"]}
    });
    fs::write(folder.join("manifest.json"), manifest.to_string())?;
    fs::write(folder.join("steam_appid.txt"), format!("{STEAM_ID}\n"))?;
    let mut options = Settings::load(folder, false)?;
    options.aa = Aa::Taa;
    options.prewarm = true;
    options.hang_reports = true;
    Ok(options)
}

pub(super) fn settings(root: &Path, work: &Path) -> Result<()> {
    let binary = work.join("CheckSettings");
    compile(
        compiler(root, &["ReadSettings.m", "Settings.m", "Tests.m"]),
        &binary,
        &["Foundation"],
    )?;
    let folder = work.join("fixture");
    let mut options = player_fixture(&folder, IDENTIFIER)?;
    {
        let lock = File::open(&folder)?;
        lock.try_lock()?;
        options.write(&folder)?;
        check(Command::new(&binary).current_dir(&folder).arg("--locked"))?;
    }
    check(Command::new(binary).current_dir(&folder))?;
    options.aa = Aa::Smaa;
    ensure!(
        Settings::load(&folder, false)? == options,
        "launcher settings round trip changed"
    );
    Ok(())
}

const ON: &str = r#"{"version":1,"aa":"game","prewarm":true}"#;
const OFF: &str = r#"{"version":1,"aa":"taa","prewarm":false}"#;
const LIMIT: &str = "-max-async-pso-job-count";

// EntryFixture.cpp returns 41 if the original arguments passed through and
// 42 if the startup job limit was appended. No other changes are allowed.
const ORIGINAL: i32 = 41;
const APPENDED: i32 = 42;

pub(super) fn entry(root: &Path, work: &Path, embedded: bool) -> Result<()> {
    let app = work.join("Player fixture.app/Contents");
    let binary = app.join("MacOS/IslandView");
    fs::create_dir_all(app.join("MacOS"))?;
    let identity = |id: &str| {
        plist::to_file_xml(
            app.join("Info.plist"),
            &json!({
                "CFBundleExecutable":"IslandView", "CFBundlePackageType":"APPL", "CFBundleIdentifier":id
            }),
        )
    };
    identity("local.foy.entry-test")?;
    let mut providers = vec!["SteamFixture.m"];
    if embedded {
        providers.push("LauncherApp.m");
    }
    compile_player(
        root,
        &binary,
        &super::sources(root).join("EntryFixture.cpp"),
        IDENTIFIER,
        &providers,
        embedded,
    )?;
    let cwd = work.join("unrelated");
    fs::create_dir(&cwd)?;
    let sidecar = work.join("foy-fixes.json");
    let decoy = cwd.join("foy-fixes.json");
    let arguments = |expected: i32, args: &[&str]| -> Result<()> {
        fs::write(&decoy, if expected == APPENDED { OFF } else { ON })?;
        let out = launch(
            Command::new(&binary)
                .current_dir(&cwd)
                .arg0("caller-supplied argv0")
                .args(embedded.then_some(super::PLAY_ARGUMENT))
                .args(args),
        )?;
        ensure!(
            out.status.code() == Some(expected),
            "player entry expected {expected} for {args:?}, got {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    };
    arguments(ORIGINAL, &[])?;
    symlink(&decoy, &sidecar)?;
    arguments(ORIGINAL, &[])?;
    fs::remove_file(&sidecar)?;
    fs::hard_link(&decoy, &sidecar)?;
    arguments(ORIGINAL, &[])?;
    fs::remove_file(&sidecar)?;
    for invalid in [
        OFF.to_owned(),
        r#"{"version":1,"aa":"taa"}"#.into(),
        String::new(),
        "{".into(),
        format!("{ON},"),
        ON.replace("true", "1"),
        ON.replace("true", r#""true""#),
        ON.replace("game", "unknown"),
        ON.replace(":1", ":2"),
        ON.replace('}', r#","prew\u0061rm":true}"#),
        format!("{ON:4097}"),
    ] {
        fs::write(&sidecar, invalid)?;
        arguments(ORIGINAL, &["-batchmode", "-logFile", "with spaces", "-1"])?;
    }
    fs::write(&sidecar, ON)?;
    arguments(APPENDED, &[])?;
    arguments(
        APPENDED,
        &[
            "-batchmode",
            "-logFile",
            "with spaces",
            "-1",
            "",
            &format!("{LIMIT}er"),
        ],
    )?;
    arguments(ORIGINAL, &[LIMIT, "-1"])?;
    arguments(
        ORIGINAL,
        &[&format!("-{}", LIMIT.to_ascii_uppercase()), "7"],
    )?;
    arguments(ORIGINAL, &[&LIMIT.to_ascii_uppercase()])?;
    arguments(ORIGINAL, &[&format!("-{LIMIT}=0")])?;
    for aa in ["taa", "taa-shared"] {
        fs::write(
            &sidecar,
            json!({"prewarm":true,"aa":aa,"version":1,"hang_reports":true}).to_string(),
        )?;
        arguments(APPENDED, &[])?;
    }
    fs::write(&sidecar, r#"{"version":1,"aa":"taa","hang_reports":true}"#)?;
    arguments(ORIGINAL, &[])?;
    fs::write(&sidecar, format!("{ON:4096}"))?;
    arguments(APPENDED, &["-screen-width", "1280"])?;
    identity(IDENTIFIER)?;
    steam(&binary, work, &cwd, embedded)
}

fn steam(binary: &Path, work: &Path, cwd: &Path, embedded: bool) -> Result<()> {
    const EX_CONFIG: i32 = 78;
    const EX_UNAVAILABLE: i32 = 69;
    let case = |args: &[&str],
                client_id: Option<&str>,
                code: i32,
                message: &str,
                prompt: &str|
     -> Result<()> {
        let mut cmd = Command::new(binary);
        cmd.current_dir(cwd).env_remove("SteamAppId");
        if embedded && args.is_empty() {
            cmd.arg(super::PLAY_ARGUMENT);
        }
        cmd.args(args);
        if let Some(id) = client_id {
            cmd.env("SteamAppId", id);
        }
        let out = launch(&mut cmd)?;
        let stderr = String::from_utf8(out.stderr)?;
        let stdout = String::from_utf8(out.stdout)?;
        ensure!(
            out.status.code() == Some(code)
                && stderr.contains(message)
                && (!message.is_empty() || !stderr.contains("FOY:"))
                && stdout.trim() == prompt,
            "unexpected Steam fixture result for {args:?}: {} {stdout} {stderr}",
            out.status
        );
        Ok(())
    };
    let id = work.join("steam_appid.txt");
    let decoy = cwd.join("steam_appid.txt");
    fs::write(&decoy, STEAM_ID)?;
    let silent = ["--fixture-client", "-batchmode"];
    case(
        &["--fixture-client"],
        None,
        EX_CONFIG,
        "steam_appid.txt",
        "appid",
    )?;
    case(&silent, Some("0"), EX_CONFIG, "steam_appid.txt", "")?;
    case(&silent, Some(STEAM_ID), APPENDED, "", "")?;
    for invalid in [
        String::new(),
        "0".into(),
        format!("{STEAM_ID}\0"),
        " ".repeat(65),
    ] {
        fs::write(&id, invalid)?;
        case(&silent, Some(STEAM_ID), EX_CONFIG, "steam_appid.txt", "")?;
    }
    fs::remove_file(&id)?;
    symlink(&decoy, &id)?;
    case(&silent, None, EX_CONFIG, "steam_appid.txt", "")?;
    fs::remove_file(&id)?;
    fs::hard_link(&decoy, &id)?;
    case(&silent, None, EX_CONFIG, "steam_appid.txt", "")?;
    fs::remove_file(&id)?;
    fs::write(id, format!("{STEAM_ID}\r\n"))?;
    let missing = "Steam is not running";
    case(&[], None, EX_UNAVAILABLE, missing, "player")?;
    case(&["-batchmode"], None, EX_UNAVAILABLE, missing, "")?;
    case(&["--silent-crashes"], None, EX_UNAVAILABLE, missing, "")?;
    case(&["--fixture-client"], None, APPENDED, "", "")?;
    let failure = "Steam initialization failed";
    case(
        &["--fixture-client", "--fixture-failure"],
        None,
        APPENDED,
        failure,
        "init",
    )?;
    case(
        &["--fixture-client", "--fixture-failure", "-NOgraphics"],
        None,
        APPENDED,
        failure,
        "",
    )
}
