//! Public CLI checks use an unrelated title in an empty source kit.
use std::{fs, os::unix::fs::symlink, path::Path, process::Command};

use anyhow::Result;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn kit(root: &Path) -> Result<()> {
    fs::create_dir(root.join("cli"))?;
    fs::write(root.join("cli/Cargo.toml"), [])?;
    let title = root.join("Sample Title");
    fs::create_dir(&title)?;
    fs::create_dir_all(root.join("Windows/Example_Data/Managed"))?;
    let hash = hex::encode(Sha256::digest(b"x"));
    let lock = json!({"build":"123","files":{
        "Example.exe":[1,hash],
        "Example_Data/globalgamemanagers":[1,hash],
        "Example_Data/Managed/Example.dll":[1,hash]
    }});
    for name in lock["files"].as_object().into_iter().flat_map(|f| f.keys()) {
        fs::write(root.join("Windows").join(name), b"x")?;
    }
    let lock = lock.to_string();
    fs::write(title.join("windows.json"), &lock)?;
    fs::write(
        title.join("profile.toml"),
        format!(
            r#"
id = "sample"
product = "Example"
executable = "MacSample"
identifier = "local.unity.sample"
unity = "2022.3.7f1"
build = "123"
inventory = "windows.json"
inventory_sha256 = "{}"
"#,
            hex::encode(Sha256::digest(lock))
        ),
    )?;
    Ok(())
}

fn invoke(root: &Path, args: &[&str], code: i32) -> Result<Value> {
    let result = Command::new(env!("CARGO_BIN_EXE_unity-port"))
        .current_dir(root)
        .env("UNITY_PORT_ROOT", root)
        .env_remove("UNITY_PORT_GAME_DIR")
        .env_remove("UNITY_PORT_CACHE")
        .env_remove("UNITY_PORT_OFFLINE")
        .env_remove("UNITY_PORT_PROFILE")
        .args(["--profile", "Sample Title/profile.toml", "--offline"])
        .args(args)
        .arg("--json")
        .output()?;
    let reply: Value = serde_json::from_slice(&result.stdout)?;
    assert_eq!(result.status.code(), Some(code), "{reply}");
    assert_eq!(reply["ok"], code == 0);
    if code != 0 {
        assert!(reply["error"].as_str().is_some_and(|s| !s.is_empty()));
    }
    Ok(reply)
}

#[test]
fn stock_profile_needs_no_packages_or_steam() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    kit(root)?;
    let report = invoke(root, &["doctor", "Windows/Example.exe", "--full"], 0)?;
    assert_eq!(report["product"], "Example");
    assert_eq!(report["windows"]["files"], 3);
    assert_eq!(report["windows"]["hashes"], true);
    assert!(report.get("dotnet").is_none());
    assert!(report.get("steam_build").is_none());
    invoke(root, &["convert", "Windows", "--launcher"], 1)?;
    let failed = invoke(root, &["convert", "Windows", "--coop-patch"], 1)?;
    assert!(
        failed["error"]
            .as_str()
            .is_some_and(|s| s.contains("--coop-patch"))
    );
    invoke(root, &["fixes", "--metalfx"], 1)?;
    assert!(!root.join("out").exists());
    fs::write(root.join("Sample Title/windows.json"), b"{}")?;
    let failed = invoke(root, &["doctor"], 1)?;
    assert!(
        failed["error"]
            .as_str()
            .is_some_and(|m| m.contains("checksum"))
    );
    Ok(())
}

#[test]
fn inventory_writes_only_a_new_reviewable_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    kit(root)?;
    let profile = root.join("Sample Title/profile.toml");
    let file = root.join("Sample Title/windows.json");
    let expected = fs::read(&file)?;
    let scan = ["inventory", "Windows/Example_Data"];
    invoke(root, &scan, 1)?;
    assert_eq!(fs::read(&file)?, expected);
    fs::remove_file(&file)?;
    let draft = fs::read_to_string(&profile)?.replace(&hex::encode(Sha256::digest(&expected)), "");
    fs::write(&profile, &draft)?;
    let report = invoke(root, &scan, 0)?;
    let bytes = fs::read(&file)?;
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes)?,
        serde_json::from_slice::<Value>(&expected)?
    );
    let digest = hex::encode(Sha256::digest(&bytes));
    assert_eq!(report["inventory_sha256"], digest);
    assert_eq!(fs::read_to_string(&profile)?, draft);
    invoke(root, &["doctor"], 1)?;
    fs::write(&profile, draft.replace("\"\"", &format!("\"{digest}\"")))?;
    invoke(root, &["doctor", "Windows", "--full"], 0)?;
    let nested = root.join("Sample Title/Windows");
    fs::rename(root.join("Windows"), &nested)?;
    fs::write(
        &profile,
        draft.replace("windows.json", "Windows/nested.json"),
    )?;
    invoke(root, &["inventory", "Sample Title/Windows"], 1)?;
    assert!(!nested.join("nested.json").exists());
    Ok(())
}

#[test]
fn rejects_linked_inventory_even_with_matching_hash() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    kit(root)?;
    let file = root.join("Sample Title/windows.json");
    fs::rename(&file, root.join("elsewhere.json"))?;
    symlink("../elsewhere.json", &file)?;
    let reply = invoke(root, &["doctor"], 1)?;
    assert!(
        reply["error"]
            .as_str()
            .is_some_and(|s| s.contains("unlinked"))
    );
    Ok(())
}

#[test]
fn argument_errors_and_failure_to_open_settings_have_distinct_exit_codes() -> Result<()> {
    let root = tempfile::tempdir()?;
    kit(root.path())?;
    invoke(root.path(), &["fixes", "--reset", "--metalfx"], 2)?;
    invoke(root.path(), &["fixes", "--aa", "fxaa"], 2)?;
    invoke(root.path(), &["fixes", "--metalfx", "--no-metalfx"], 2)?;
    invoke(
        root.path(),
        &["fixes", "-o", "missing output", "--metalfx"],
        1,
    )?;
    assert!(!root.path().join("missing output").exists());
    Ok(())
}

#[test]
fn runtime_never_creates_cache_directories_in_a_game_or_app() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    kit(&root)?;
    let windows = root.join("Windows files");
    fs::create_dir(&windows)?;
    fs::write(windows.join("Example.exe"), [])?;
    symlink(&windows, root.join("alias"))?;
    for path in ["alias/temp", "game/temp", "Example.APP/Contents/temp"] {
        invoke(&root, &["runtime", "--cache", path], 1)?;
        assert!(!root.join(path).exists());
    }
    assert!(!root.join("Example.APP").exists());
    assert!(!root.join("game").exists());
    Ok(())
}
