use super::*;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::os::unix::fs::symlink;

use crate::{
    options::Aa,
    source::{IDENTIFIER, PRODUCT, STEAM_ID},
};

pub(super) fn fixture(dir: &Path, label: &str, launcher: bool) -> Result<()> {
    for (app, identifier, binary) in [
        (APP, IDENTIFIER, EXECUTABLE),
        (LAUNCHER, "local.foy.launcher", "FOYLauncher"),
    ] {
        if app == LAUNCHER && !launcher {
            continue;
        }
        let contents = dir.join(app).join("Contents");
        fs::create_dir_all(contents.join("MacOS"))?;
        let exe = contents.join("MacOS").join(binary);
        fs::write(&exe, label)?;
        fs::set_permissions(exe, fs::Permissions::from_mode(0o700))?;
        plist::to_file_xml(
            contents.join("Info.plist"),
            &json!({
                "CFBundleIdentifier": identifier, "CFBundleExecutable": binary, "CFBundlePackageType":"APPL",
                "CFBundleName": app.trim_end_matches(".app"), "CFBundleVersion":"1"
            }),
        )?;
    }
    let report = json!({
        "game":PRODUCT, "bundle_identifier":IDENTIFIER, "arch":"arm64","diagnostic":false,
        "fixes":{"version":1,"aa":true,"controls":["aa","prewarm"]},
        "converter":"foy-mac","schema":1,"memory":"compact","test":label
    })
    .to_string();
    write_manifest(dir, &report)?;
    fs::write(dir.join(ID_FILE), format!("{STEAM_ID}\n"))?;
    let mut settings = crate::options::Settings::load(dir, false)?;
    settings.aa = if launcher { Aa::Taa } else { Aa::Game };
    settings.write(dir)?;
    Ok(())
}

fn write_manifest(dir: &Path, report: &str) -> Result<()> {
    fs::write(dir.join(MANIFEST), report)?;
    fs::write(
        dir.join(RECEIPT),
        json!({"format":1, "manifest_sha256":hex::encode(Sha256::digest(report.as_bytes()))})
            .to_string(),
    )?;
    Ok(())
}

fn set_embedded(dir: &Path, enabled: bool) -> Result<()> {
    let path = dir.join(APP).join("Contents/Info.plist");
    let mut info: plist::Dictionary = plist::from_file(&path)?;
    info.insert(crate::launcher::EMBEDDED_KEY.into(), enabled.into());
    plist::to_file_xml(&path, &info)?;
    let mut report: serde_json::Value = serde_json::from_slice(&fs::read(dir.join(MANIFEST))?)?;
    report["embedded_launcher"] = json!(enabled);
    write_manifest(dir, &report.to_string())
}

#[test]
fn rejects_a_contradictory_launcher_or_an_unrelated_second_app() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fixture(root, "first", false)?;
    let original = fs::read_to_string(root.join(MANIFEST))?;
    set_embedded(root, true)?;
    assert_eq!(
        installed(root, false)?
            .context("missing installation")?
            .launcher,
        Launcher::Embedded
    );
    write_manifest(root, &original)?;
    assert!(installed(root, false).is_err());
    set_embedded(root, false)?;
    assert_eq!(
        installed(root, false)?
            .context("missing installation")?
            .launcher,
        Launcher::None
    );
    fs::create_dir(root.join(LAUNCHER))?;
    for enabled in [false, true] {
        set_embedded(root, enabled)?;
        assert!(Transaction::start(root).is_err());
        assert!(root.join(LAUNCHER).exists());
    }
    Ok(())
}

#[test]
fn accepts_earlier_manifests_and_migrates_only_aa() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fixture(root, "v1", true)?;
    let old = json!({
        "game":PRODUCT,"diagnostic":false,"arch":"arm64","bundle_identifier":IDENTIFIER,
        "settings":{"QualitySettings":{"streamingMipmapsMemoryBudget":1536}},
        "fixes":{"version":1,"aa":true}
    });
    fs::write(root.join(MANIFEST), old.to_string())?;
    assert!(installed(root, false).is_err()); // Existing receipt no longer matches.
    fs::remove_file(root.join(RECEIPT))?;
    fs::write(
        root.join(FILE),
        r#"{"version":1,"aa":"fxaa","window":"windowed","resolution":"1600x900"}"#,
    )?;
    let prior = installed(root, false)?.context("missing installation")?;
    assert_eq!(prior.memory, "compact");
    assert!(prior.legacy);
    assert_eq!(prior.launcher, Launcher::Separate);
    assert_eq!(prior.controls, ["aa"]);
    assert_eq!(prior.settings.aa, Aa::Fxaa);
    Ok(())
}

#[test]
fn refuses_unrecognized_owners_and_linked_bundle_components() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    assert!(installed(root, false)?.is_none());
    fs::write(root.join(MANIFEST), "{}")?;
    assert!(installed(root, false).is_err());
    fixture(root, "old", false)?;
    fs::write(root.join(ID_FILE), "0")?;
    assert!(installed(root, false).is_err());
    fs::write(root.join(ID_FILE), STEAM_ID)?;
    let contents = root.join(APP).join("Contents");
    let bin = contents.join("MacOS");
    fs::rename(&bin, contents.join("stand-in"))?;
    symlink("stand-in", &bin)?;
    assert!(installed(root, false).is_err());
    assert!(Transaction::start(root).is_err());
    Ok(())
}

#[test]
fn stale_edits_and_replaced_stages_are_preserved() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    fixture(&root, "old", true)?;
    let tx = Transaction::start(&root)?;
    assert!(tx.current().is_some());
    tx.verify_snapshot()?;
    fs::write(
        root.join(APP).join("Contents/MacOS").join(EXECUTABLE),
        "changed",
    )?;
    assert!(tx.verify_snapshot().is_err());
    let stage = tx.stage().to_owned();
    fs::rename(&stage, root.join("original-stage"))?;
    fs::create_dir(&stage)?;
    fs::write(stage.join(FILE), "unrelated")?;
    drop(tx);
    assert_eq!(fs::read_to_string(stage.join(FILE))?, "unrelated");
    let tx = Transaction::start(&root)?;
    fs::write(root.join(FILE), r#"{"version":1,"aa":"off"}"#)?;
    assert!(tx.verify_snapshot().is_err());
    Ok(())
}

#[test]
fn output_lock_is_exclusive_but_build_time_remains_unlocked() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("new output with spaces");
    let tx = Transaction::start(&root)?;
    let stage = tx.stage().to_owned();
    assert!(tx.current().is_none());
    let guard = locked(&root)?;
    assert!(locked(&root).is_err());
    drop(guard);
    drop(tx);
    assert!(!stage.exists());
    Ok(())
}

#[test]
#[ignore = "requires macOS signing tools and process lookup permission"]
fn signed_update_and_rollback() -> Result<()> {
    use unity_packager::{run, sign};
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("sample output");
    fs::create_dir(&root)?;
    fs::write(root.join("unrelated"), "untouched")?;
    let src = temp.path().join("sample.c");
    fs::write(&src, "int main(void) { return 0; }\n")?;
    let publish = |label: &str, launcher: Launcher| -> Result<Option<PathBuf>> {
        let tx = begin(&root)?;
        fixture(tx.stage(), label, launcher == Launcher::Separate)?;
        if launcher != Launcher::Separate {
            set_embedded(tx.stage(), launcher.enabled())?;
        }
        if let Some(prior) = tx.current() {
            prior.settings.write(tx.stage())?;
        }
        for (app, binary) in [(APP, EXECUTABLE), (LAUNCHER, "FOYLauncher")] {
            let path = tx.stage().join(app);
            if path.exists() {
                run(Command::new("/usr/bin/xcrun")
                    .args([
                        "--sdk",
                        "macosx",
                        "clang",
                        "-target",
                        "arm64-apple-macos11.0",
                    ])
                    .arg(&src)
                    .arg("-o")
                    .arg(path.join("Contents/MacOS").join(binary)))?;
                sign(&path)?;
            }
        }
        tx.commit()
    };
    let check = |dir: &Path, expected: Launcher| -> Result<()> {
        let version = installed(dir, true)?.context("missing installation")?;
        assert_eq!(version.launcher, expected);
        assert_eq!(version.settings.aa, Aa::Taa);
        assert_eq!(dir.join(LAUNCHER).exists(), expected == Launcher::Separate);
        Ok(())
    };
    assert!(publish("v1", Launcher::Separate)?.is_none());
    let backup = publish("v2", Launcher::Embedded)?.context("missing previous release")?;
    check(&backup, Launcher::Separate)?;
    check(&root, Launcher::Embedded)?;
    rollback(&root)?;
    check(&root, Launcher::Separate)?;
    rollback(&root)?;
    check(&root, Launcher::Embedded)?;
    publish("v3", Launcher::None)?;
    check(&root, Launcher::None)?;
    rollback(&root)?;
    check(&root, Launcher::Embedded)?;
    assert_eq!(fs::read_to_string(root.join("unrelated"))?, "untouched");
    Ok(())
}
