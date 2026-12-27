use super::install::Launcher;
use super::*;
use clap::Parser;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::os::unix::fs::symlink;

use crate::profile::test_profile;
use unity_port_runtime::{
    launcher,
    options::{CONTROLS, Settings, VERSION},
};

pub(super) fn fixture(dir: &Path, label: &str, embedded: bool, profile: &Profile) -> Result<()> {
    let contents = dir.join(profile.app()).join("Contents");
    fs::create_dir_all(contents.join("MacOS"))?;
    let exe = contents.join("MacOS").join(&profile.executable);
    fs::write(&exe, label)?;
    fs::set_permissions(exe, fs::Permissions::from_mode(0o700))?;
    let mut info = json!({
        "CFBundleIdentifier": profile.identifier,
        "CFBundleExecutable": profile.executable,
        "CFBundlePackageType":"APPL",
        "CFBundleName": profile.product,
        "CFBundleVersion":"1",
    });
    if profile.runtime {
        info[launcher::EMBEDDED_KEY] = json!(embedded);
    }
    plist::to_file_xml(contents.join("Info.plist"), &info)?;
    let mut report = json!({
        "game":profile.product, "bundle_identifier":profile.identifier, "arch":"arm64","diagnostic":false,
        "converter":profile.converter(),"schema":1,"memory":"compact","test":label
    });
    if profile.runtime {
        report["fixes"] = json!({"version":VERSION,"controls":CONTROLS});
        report["embedded_launcher"] = json!(embedded);
        let mut settings = Settings::default();
        settings.metalfx = embedded;
        settings.write(dir)?;
    }
    write_manifest(dir, &report.to_string(), profile)?;
    if let Some(id) = &profile.steam_id {
        fs::write(dir.join(ID_FILE), format!("{id}\n"))?;
    }
    Ok(())
}

fn write_manifest(dir: &Path, report: &str, profile: &Profile) -> Result<()> {
    fs::write(dir.join(MANIFEST), report)?;
    fs::write(
        dir.join(receipt(profile)),
        json!({"format":1,"verified":true, "manifest_sha256":hex::encode(Sha256::digest(report.as_bytes()))})
            .to_string(),
    )?;
    Ok(())
}

#[test]
fn upgrade_preserves_switches_and_retires_old_aa() -> Result<()> {
    let profile = test_profile();
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fixture(root, "legacy", true, &profile)?;
    let mut report: serde_json::Value = serde_json::from_slice(&fs::read(root.join(MANIFEST))?)?;
    for (control, mode) in [
        ("taa-shared", "taa"),
        ("taa-shared", "taa-shared"),
        ("metalfx", "game"),
        ("metalfx", "off"),
        ("metalfx", "fxaa"),
        ("metalfx", "smaa"),
        ("metalfx", "metalfx"),
    ] {
        report["fixes"] = json!({"version":1, "aa":true,
            "controls":["aa","prewarm","prepare-shaders","automatic-prewarm","hang-reports",control]});
        write_manifest(root, &report.to_string(), &profile)?;
        let old = json!({"version":1,"aa":mode,"prewarm":true,"hang_reports":true}).to_string();
        fs::write(root.join(FILE), &old)?;
        let current = installed(root, false, &profile)?.context("missing installation")?;
        assert!(current.legacy_settings);
        assert_eq!(current.settings.metalfx, mode == "metalfx");
        assert!(current.settings.prewarm && current.settings.hang_reports);
        let cli =
            crate::Cli::try_parse_from(["foy", "--profile", "test.toml", "fixes", "--metalfx"])?;
        let crate::Action::Fixes { overrides, .. } = cli.action else {
            unreachable!()
        };
        assert!(crate::workflow::fixes(root, &profile, overrides).is_err());
        assert_eq!(fs::read_to_string(root.join(FILE))?, old);
        let stage = tempfile::tempdir()?;
        assert!(current.settings.write(stage.path())?);
        assert_eq!(Settings::load(stage.path())?, current.settings);
    }
    for invalid in [
        r#"{"version":1,"aa":"future"}"#,
        r#"{"version":1,"aa":"metalfx","aa":"off"}"#,
        r#"{"version":1,"aa":"game","prewarm":0}"#,
        r#"{"version":2,"metalfx":true}"#,
    ] {
        fs::write(root.join(FILE), invalid)?;
        assert!(installed(root, false, &profile).is_err());
    }
    fs::write(root.join(FILE), r#"{"version":1,"aa":"game"}"#)?;
    fs::remove_file(root.join(receipt(&profile)))?;
    assert!(staged(root, &profile).is_err());
    Ok(())
}

#[test]
fn launcher_flag_is_required_only_for_the_integrated_runtime() -> Result<()> {
    for profile in [test_profile(), stock_profile()] {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        fixture(root, "first", true, &profile)?;
        let current = installed(root, false, &profile)?.context("missing installation")?;
        assert_eq!(current.launcher.enabled(), profile.runtime);
        let path = root.join(profile.app()).join("Contents/Info.plist");
        let mut info: plist::Dictionary = plist::from_file(&path)?;
        info.insert(launcher::EMBEDDED_KEY.into(), false.into());
        plist::to_file_xml(&path, &info)?;
        assert!(installed(root, false, &profile).is_err());
        let mut report: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join(MANIFEST))?)?;
        if profile.runtime {
            info.remove(launcher::EMBEDDED_KEY);
            plist::to_file_xml(&path, &info)?;
            report["embedded_launcher"] = json!(null);
        } else {
            report["embedded_launcher"] = json!(false);
        }
        write_manifest(root, &report.to_string(), &profile)?;
        assert!(installed(root, false, &profile).is_err());
    }
    Ok(())
}

#[test]
fn only_unpublished_stages_can_lack_a_receipt() -> Result<()> {
    let profile = test_profile();
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fixture(root, "v1", true, &profile)?;
    assert!(staged(root, &profile).is_err());
    let path = root.join(receipt(&profile));
    fs::remove_file(&path)?;
    assert_eq!(staged(root, &profile)?.launcher, Launcher::Embedded);
    assert!(Transaction::start(root, &profile).is_err());
    for receipt in [
        json!({"format":1,"verified":true}),
        json!({"format":1,"verified":true,"manifest_sha256":"stale"}),
    ] {
        fs::write(&path, receipt.to_string())?;
        assert!(installed(root, false, &profile).is_err());
    }
    Ok(())
}

#[test]
fn incomplete_manifests_are_never_adopted() -> Result<()> {
    let profile = test_profile();
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fixture(root, "v1", false, &profile)?;
    assert_eq!(
        installed(root, false, &profile)?
            .context("missing installation")?
            .launcher,
        Launcher::None
    );
    let valid: serde_json::Value = serde_json::from_slice(&fs::read(root.join(MANIFEST))?)?;
    for field in [
        "/converter",
        "/schema",
        "/memory",
        "/fixes",
        "/fixes/controls",
        "/embedded_launcher",
    ] {
        let mut report = valid.clone();
        *report.pointer_mut(field).context("missing fixture field")? = json!(null);
        write_manifest(root, &report.to_string(), &profile)?;
        assert!(
            Transaction::start(root, &profile).is_err(),
            "accepted {field}"
        );
    }
    let mut partial = valid.clone();
    partial["fixes"]["controls"] = json!(["metalfx", "prewarm"]);
    write_manifest(root, &partial.to_string(), &profile)?;
    assert!(installed(root, false, &profile).is_err());
    write_manifest(root, &valid.to_string(), &profile)?;
    fs::remove_file(root.join(FILE))?;
    assert!(Transaction::start(root, &profile).is_err());
    Ok(())
}

#[test]
fn refuses_unrecognized_owners_and_linked_bundle_components() -> Result<()> {
    let profile = test_profile();
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    assert!(installed(root, false, &profile)?.is_none());
    fs::write(root.join(MANIFEST), "{}")?;
    assert!(installed(root, false, &profile).is_err());
    fixture(root, "old", false, &profile)?;
    fs::write(root.join(ID_FILE), "0")?;
    assert!(installed(root, false, &profile).is_err());
    fs::write(
        root.join(ID_FILE),
        profile.steam_id.as_deref().context("missing Steam ID")?,
    )?;
    let contents = root.join(profile.app()).join("Contents");
    let bin = contents.join("MacOS");
    fs::rename(&bin, contents.join("stand-in"))?;
    symlink("stand-in", &bin)?;
    assert!(installed(root, false, &profile).is_err());
    assert!(Transaction::start(root, &profile).is_err());
    Ok(())
}

pub(super) fn stock_profile() -> Profile {
    let mut profile = test_profile();
    profile.product = "Unrelated Game".into();
    profile.executable = "UnrelatedPlayer".into();
    profile.identifier = "test.unrelated".into();
    profile.id = "unrelated".into();
    profile.steam_id = None;
    profile.runtime = false;
    profile.packages = Default::default();
    profile
}

#[test]
fn stock_player_never_adopts_steam_or_runtime_sidecars() -> Result<()> {
    let profile = stock_profile();
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fixture(root, "first", false, &profile)?;
    let current = installed(root, false, &profile)?.context("missing stock installation")?;
    assert_eq!(current.settings, Settings::default());
    assert_eq!(current.launcher, Launcher::None);
    assert!(Transaction::start(root, &test_profile()).is_err());
    assert!(root.join("unrelated-checks.json").is_file());
    for file in [ID_FILE, FILE] {
        assert!(!root.join(file).exists());
        fs::write(root.join(file), "unmanaged")?;
        assert!(Transaction::start(root, &profile).is_err());
        assert_eq!(fs::read_to_string(root.join(file))?, "unmanaged");
        fs::remove_file(root.join(file))?;
    }
    let tx = Transaction::start(root, &profile)?;
    assert!(tx.current().is_some());
    Ok(())
}

#[test]
fn refuses_another_profile_even_with_identical_filenames() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let profile = test_profile();
    fixture(root, "first", true, &profile)?;
    let original = fs::read(root.join(MANIFEST))?;
    assert!(root.join("example-checks.json").is_file());
    let mut other = test_profile();
    other.id = "unrelated".into();
    assert!(Transaction::start(root, &other).is_err());
    other = test_profile();
    other.identifier.push_str(".other");
    assert!(Transaction::start(root, &other).is_err());
    other = test_profile();
    other.executable.push_str("Other");
    assert!(Transaction::start(root, &other).is_err());
    other = test_profile();
    other.steam_id = Some("314159".into());
    assert!(Transaction::start(root, &other).is_err());
    assert_eq!(fs::read(root.join(MANIFEST))?, original);
    Ok(())
}

#[test]
fn stale_edits_and_replaced_stages_are_preserved() -> Result<()> {
    let profile = test_profile();
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    fixture(&root, "old", true, &profile)?;
    let tx = Transaction::start(&root, &profile)?;
    assert!(tx.current().is_some());
    tx.verify_snapshot()?;
    fs::write(
        root.join(profile.app())
            .join("Contents/MacOS")
            .join(&profile.executable),
        "changed",
    )?;
    assert!(tx.verify_snapshot().is_err());
    let stage = tx.stage().to_owned();
    fs::rename(&stage, root.join("original-stage"))?;
    fs::create_dir(&stage)?;
    fs::write(stage.join(FILE), "unrelated")?;
    drop(tx);
    assert_eq!(fs::read_to_string(stage.join(FILE))?, "unrelated");
    let tx = Transaction::start(&root, &profile)?;
    fs::write(root.join(FILE), r#"{"version":2,"hang_reports":true}"#)?;
    assert!(tx.verify_snapshot().is_err());
    Ok(())
}

#[test]
fn output_lock_is_exclusive_but_build_time_remains_unlocked() -> Result<()> {
    let profile = test_profile();
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("new output with spaces");
    let tx = Transaction::start(&root, &profile)?;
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
    let profile = test_profile();
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("sample output");
    fs::create_dir(&root)?;
    fs::write(root.join("unrelated"), "untouched")?;
    let src = temp.path().join("sample.c");
    fs::write(&src, "int main(void) { return 0; }\n")?;
    let publish = |label: &str, launcher: Launcher| -> Result<Option<PathBuf>> {
        let tx = begin(&root, &profile)?;
        fixture(tx.stage(), label, launcher.enabled(), &profile)?;
        if let Some(prior) = tx.current() {
            prior.settings.write(tx.stage())?;
        }
        let path = tx.stage().join(profile.app());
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
            .arg(path.join("Contents/MacOS").join(&profile.executable)))?;
        sign(&path)?;
        tx.commit()
    };
    let check = |dir: &Path, expected: Launcher| -> Result<()> {
        let version = installed(dir, true, &profile)?.context("missing installation")?;
        assert_eq!(version.launcher, expected);
        assert!(version.settings.metalfx);
        Ok(())
    };
    assert!(publish("v1", Launcher::Embedded)?.is_none());
    let backup = publish("v2", Launcher::None)?.context("missing previous release")?;
    check(&backup, Launcher::Embedded)?;
    check(&root, Launcher::None)?;
    rollback(&root, &profile)?;
    check(&root, Launcher::Embedded)?;
    rollback(&root, &profile)?;
    check(&root, Launcher::None)?;
    assert_eq!(fs::read_to_string(root.join("unrelated"))?, "untouched");
    Ok(())
}
