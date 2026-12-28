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

use crate::options::{CONTROLS, Settings, VERSION};
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use wait_timeout::ChildExt;

use super::{APPKIT, Player, compile, compile_player, compiler};

const SAMPLE: Player<'_> = Player {
    product: "A \"Sample\" Game",
    executable: "ExamplePlayer",
    identifier: "local.unity-port.fixture",
    steam_id: "4567890",
};

#[test]
fn rejects_unsafe_player_identity() -> Result<()> {
    SAMPLE.validate()?;
    for value in [
        "",
        ".",
        "..",
        "Bad\nName",
        "path/to/item",
        "/absolute",
        "back\\slash",
        "nul\0",
    ] {
        let product = Player {
            product: value,
            ..SAMPLE
        };
        let executable = Player {
            executable: value,
            ..SAMPLE
        };
        assert!(product.validate().is_err() && executable.validate().is_err());
    }
    for identifier in ["", ".hidden", "evil\"name", "../alias"] {
        let player = Player {
            identifier,
            ..SAMPLE
        };
        assert!(player.validate().is_err());
    }
    for steam_id in ["", "0", "0123", "+5", "1.5", "4294967296"] {
        assert!(Player { steam_id, ..SAMPLE }.validate().is_err());
    }
    Ok(())
}

#[test]
#[ignore = "requires macOS and Xcode but no game files or Steam session"]
fn native_startup_contract() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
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
    compile(compiler(root, &["HangTests.m"], SAMPLE), &reports, &[])?;
    check(Command::new(reports).arg(home))?;

    let store = work.join("CheckStore");
    compile(
        compiler(root, &["PreparationStore.m", "StoreTests.m"], SAMPLE),
        &store,
        &["Foundation", "Metal"],
    )?;
    check(Command::new(store).arg(work))?;

    let progress = work.join("CheckProgress");
    compile(
        compiler(root, &["ProgressTests.m"], SAMPLE),
        &progress,
        APPKIT,
    )?;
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

fn player_fixture(folder: &Path, profile: Player<'_>) -> Result<Settings> {
    let player = folder.join(format!("{}.app/Contents", profile.product));
    fs::create_dir_all(player.join("MacOS"))?;
    fs::write(folder.join(".unity-port-test-only"), [])?;
    let executable = player.join("MacOS").join(profile.executable);
    fs::write(&executable, "fixture")?;
    fs::set_permissions(executable, fs::Permissions::from_mode(0o700))?;
    plist::to_file_xml(
        player.join("Info.plist"),
        &json!({
        "CFBundleIdentifier":profile.identifier, "CFBundleExecutable":profile.executable, "CFBundleName":profile.product
        }),
    )?;
    let manifest = json!({
        "game": profile.product, "diagnostic": false, "bundle_identifier": profile.identifier, "arch": "arm64",
        "fixes": {"version":VERSION,"controls":CONTROLS}
    });
    fs::write(folder.join("manifest.json"), manifest.to_string())?;
    fs::write(
        folder.join("steam_appid.txt"),
        format!("{}\n", profile.steam_id),
    )?;
    let mut options = Settings::load(folder)?;
    options.metalfx = true;
    options.prewarm = true;
    options.hang_reports = true;
    Ok(options)
}

pub(super) fn settings(root: &Path, work: &Path) -> Result<()> {
    let binary = work.join("CheckSettings");
    compile(
        compiler(root, &["ReadSettings.m", "Settings.m", "Tests.m"], SAMPLE),
        &binary,
        &["Foundation"],
    )?;
    let folder = work.join("fixture");
    let options = player_fixture(&folder, SAMPLE)?;
    {
        let lock = File::open(&folder)?;
        lock.try_lock()?;
        options.write(&folder)?;
        check(Command::new(&binary).current_dir(&folder).arg("--locked"))?;
    }
    check(Command::new(binary).current_dir(&folder))?;
    ensure!(
        Settings::load(&folder)? == options,
        "launcher settings round trip changed"
    );
    Ok(())
}

const ON: &str = r#"{"version":2,"prewarm":true}"#;
const OFF: &str = r#"{"version":2,"metalfx":true,"prewarm":false}"#;
const LIMIT: &str = "-max-async-pso-job-count";

// EntryFixture.cpp returns 41 if the original arguments passed through and
// 42 if the startup job limit was appended. No other changes are allowed.
const ORIGINAL: i32 = 41;
const APPENDED: i32 = 42;

pub(super) fn entry(root: &Path, work: &Path, embedded: bool) -> Result<()> {
    let app = work.join("Player fixture.app/Contents");
    let binary = app.join("MacOS/FixtureEntry");
    fs::create_dir_all(app.join("MacOS"))?;
    let identity = |id: &str| {
        plist::to_file_xml(
            app.join("Info.plist"),
            &json!({
                "CFBundleExecutable":"FixtureEntry", "CFBundlePackageType":"APPL", "CFBundleIdentifier":id
            }),
        )
    };
    identity("local.unity-port.entry-test")?;
    let mut providers = vec!["SteamFixture.m"];
    if embedded {
        providers.push("LauncherApp.m");
    }
    compile_player(
        root,
        &binary,
        &super::sources(root).join("EntryFixture.cpp"),
        SAMPLE,
        &providers,
        embedded,
    )?;
    let cwd = work.join("unrelated");
    fs::create_dir(&cwd)?;
    let sidecar = work.join(crate::options::FILE);
    let decoy = cwd.join(crate::options::FILE);
    let arguments = |expected: i32, args: &[&str]| -> Result<()> {
        fs::write(&decoy, if expected == APPENDED { OFF } else { ON })?;
        let out = launch(
            Command::new(&binary)
                .current_dir(&cwd)
                .arg0("caller-supplied argv0")
                .env_remove("UNITY_DISPLAYLINK_BLIT")
                .env("FIXTURE_EXPECT_BLIT", "0")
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
    let explicit = launch(
        Command::new(&binary)
            .current_dir(&cwd)
            .env("UNITY_DISPLAYLINK_BLIT", "1")
            .env("FIXTURE_EXPECT_BLIT", "1")
            .args(embedded.then_some(super::PLAY_ARGUMENT)),
    )?;
    ensure!(
        explicit.status.code() == Some(ORIGINAL),
        "lost presentation override"
    );
    symlink(&decoy, &sidecar)?;
    arguments(ORIGINAL, &[])?;
    fs::remove_file(&sidecar)?;
    fs::hard_link(&decoy, &sidecar)?;
    arguments(ORIGINAL, &[])?;
    fs::remove_file(&sidecar)?;
    for invalid in [
        OFF.to_owned(),
        r#"{"version":2,"metalfx":true}"#.into(),
        String::new(),
        "{".into(),
        format!("{ON},"),
        ON.replace("true", "1"),
        ON.replace("true", r#""true""#),
        ON.replace("prewarm", "unknown"),
        ON.replace(":2", ":1"),
        ON.replace('}', r#","metalfx":1}"#),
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
    for metalfx in [false, true] {
        fs::write(
            &sidecar,
            json!({"prewarm":true,"metalfx":metalfx,"version":2,"hang_reports":true}).to_string(),
        )?;
        arguments(APPENDED, &[])?;
    }
    fs::write(&sidecar, r#"{"version":2,"hang_reports":true}"#)?;
    arguments(ORIGINAL, &[])?;
    fs::write(&sidecar, format!("{ON:4096}"))?;
    arguments(APPENDED, &["-screen-width", "1280"])?;
    identity(SAMPLE.identifier)?;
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
                && (!message.is_empty() || !stderr.contains(SAMPLE.product))
                && stdout.trim() == prompt,
            "unexpected Steam fixture result for {args:?}: {} {stdout} {stderr}",
            out.status
        );
        Ok(())
    };
    let steam_id = SAMPLE.steam_id;
    let id = work.join("steam_appid.txt");
    let decoy = cwd.join("steam_appid.txt");
    fs::write(&decoy, steam_id)?;
    let silent = ["--fixture-client", "-batchmode"];
    case(
        &["--fixture-client"],
        None,
        EX_CONFIG,
        "steam_appid.txt",
        "appid",
    )?;
    case(&silent, Some("0"), EX_CONFIG, "steam_appid.txt", "")?;
    case(&silent, Some(steam_id), APPENDED, "", "")?;
    for invalid in [
        String::new(),
        "0".into(),
        format!("{steam_id}\0"),
        " ".repeat(65),
    ] {
        fs::write(&id, invalid)?;
        case(&silent, Some(steam_id), EX_CONFIG, "steam_appid.txt", "")?;
    }
    fs::remove_file(&id)?;
    symlink(&decoy, &id)?;
    case(&silent, None, EX_CONFIG, "steam_appid.txt", "")?;
    fs::remove_file(&id)?;
    fs::hard_link(&decoy, &id)?;
    case(&silent, None, EX_CONFIG, "steam_appid.txt", "")?;
    fs::remove_file(&id)?;
    fs::write(id, format!("{steam_id}\r\n"))?;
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
