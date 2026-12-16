//! Offscreen AppKit tests. Only run from the explicit test-ui target.
use std::{fs, path::Path, process::Command};

use anyhow::{Result, ensure};
use serde_json::json;
use unity_packager::{sign, verify_signature};

use super::{
    APPENDED, EXECUTABLE, PRODUCT, Settings, check, compile_player, launch, player_fixture,
};
use crate::launcher::{compile, compiler, sources};

fn source_root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

fn app(
    folder: &Path,
    name: &str,
    identifier: &str,
    sources: Command,
    frameworks: &[&str],
) -> Result<Command> {
    let bundle = folder.join(format!("{name}.app"));
    let contents = bundle.join("Contents");
    fs::create_dir_all(contents.join("MacOS"))?;
    let binary = contents.join("MacOS").join(name);
    compile(sources, &binary, frameworks)?;
    plist::to_file_xml(
        contents.join("Info.plist"),
        &json!({
            "CFBundleExecutable": name, "CFBundleName": name,
            "CFBundleIdentifier": identifier, "CFBundlePackageType": "APPL",
            "LSUIElement": true, "NSHighResolutionCapable": true
        }),
    )?;
    sign(&bundle)?;
    verify_signature(&bundle)?;
    let mut run = Command::new(binary);
    run.current_dir(folder)
        .env("HOME", folder)
        .env("CFFIXED_USER_HOME", folder);
    Ok(run)
}

#[test]
#[ignore = "requires an AppKit session"]
fn embedded_panel_restarts_the_same_binary_and_reaches_player_main() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let folder = temp.path();
    let id = format!("local.foy.smoke.{}", std::process::id());
    let settings = player_fixture(folder, &id)?;
    settings.write(folder)?;
    let bundle = folder.join(format!("{PRODUCT}.app"));
    let binary = bundle.join("Contents/MacOS").join(EXECUTABLE);
    compile_player(
        source_root(),
        &binary,
        &sources(source_root()).join("EntryFixture.cpp"),
        &id,
        &["Smoke.m"],
        true,
    )?;
    sign(&bundle)?;
    verify_signature(&bundle)?;
    let result = launch(
        Command::new(&binary)
            .current_dir(folder)
            .env("HOME", folder)
            .env("CFFIXED_USER_HOME", folder),
    )?;
    ensure!(
        result.status.code() == Some(APPENDED),
        "embedded handoff failed ({}): {}",
        result.status,
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(Settings::load(folder, false)?, settings);
    Ok(())
}

#[test]
#[ignore = "requires macOS process and AppKit services"]
fn progress_host_completes_in_batch_mode() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let folder = temp.path();
    fs::write(folder.join(".foy-test-only"), [])?;
    let id = format!("local.foy.progress-test.{}", std::process::id());
    let mut host = app(
        folder,
        "ProgressHost",
        &id,
        compiler(source_root(), &["ProgressHost.m"]),
        &["Foundation", "AppKit", "CoreGraphics"],
    )?;
    check(host.arg("--check"))
}
