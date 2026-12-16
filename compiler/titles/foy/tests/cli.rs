//! Exercise the public process contract with an empty, isolated source kit.
use std::{fs, os::unix::fs::symlink, path::Path, process::Command};

use anyhow::Result;
use serde_json::Value;

fn invoke(root: &Path, args: &[&str], code: i32) -> Result<Value> {
    let adapter = root.join("compiler/titles/foy");
    fs::create_dir_all(&adapter)?;
    fs::write(adapter.join("Cargo.toml"), [])?;
    let result = Command::new(env!("CARGO_BIN_EXE_foy-mac"))
        .current_dir(root)
        .env("FOY_ROOT", root)
        .env_remove("FOY_GAME_DIR")
        .env_remove("FOY_CACHE")
        .env_remove("FOY_OFFLINE")
        .arg("--offline")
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
fn argument_errors_and_failure_to_open_settings_have_distinct_exit_codes() -> Result<()> {
    let root = tempfile::tempdir()?;
    invoke(root.path(), &["fixes", "--reset", "--aa", "taa"], 2)?;
    invoke(
        root.path(),
        &["fixes", "-o", "missing output", "--aa", "taa"],
        1,
    )?;
    assert!(!root.path().join("missing output").exists());
    Ok(())
}

#[test]
fn runtime_never_creates_cache_directories_in_a_game_or_app() -> Result<()> {
    let kit = tempfile::tempdir()?;
    let root = kit.path().canonicalize()?;
    let windows = root.join("Windows files");
    fs::create_dir(&windows)?;
    fs::write(windows.join("Survival Fountain of Youth.exe"), [])?;
    symlink(&windows, root.join("alias"))?;
    for path in ["alias/temp", "game/temp", "Example.APP/Contents/temp"] {
        invoke(&root, &["runtime", "--cache", path], 1)?;
        assert!(!root.join(path).exists());
    }
    assert!(!root.join("Example.APP").exists());
    assert!(!root.join("game").exists());
    Ok(())
}
