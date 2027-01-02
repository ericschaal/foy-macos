use std::{env, process::Command};

use anyhow::Context;
use unity_packager::{copy, run};
use unity_serialized::settings;

use super::*;

#[test]
fn requires_the_pinned_gameplay_assembly() -> Result<()> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../titles/foy/profile.toml");
    let mut profile = Profile::load(&path)?;
    profile.patches.saw_rack = true;
    let patch = assembly(&profile)?;
    profile.build = "27436499".into();
    assert!(assembly(&profile).is_err());
    profile.build = FOY_BUILD.into();
    profile.managed.get_mut(DLL).context(DLL)?.sha256 = patch.sha256;
    assert!(assembly(&profile).is_err());
    Ok(())
}

#[test]
#[ignore = "requires the profiled FoY build and the cached Unity runtime"]
fn saw_rack_transfers_and_display() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("project root")?;
    let mut profile = Profile::load(&root.join("titles/foy/profile.toml"))?;
    profile.patches.saw_rack = true;
    let game = root.join(env::var_os("UNITY_PORT_GAME_DIR").unwrap_or_else(|| "game".into()));
    let input = profile.inspect(&game, true)?;
    let cache = input.destination(
        &root.join(env::var_os("UNITY_PORT_CACHE").unwrap_or_else(|| ".build".into())),
    )?;
    let source = input.data;
    let runtime = crate::profile::RUNTIME.provision(&cache, true)?;
    let work = tempfile::tempdir()?;
    let dir = work.path();
    build(&source, dir)?;
    let staged = dir.join("Contents/Resources/Data");
    let patched = staged.join("Managed");
    unity_packager::verify(&patched.join(DLL), &assembly(&profile)?.sha256)?;
    assert!(build(&staged, &dir.join("invalid")).is_err());
    copy(&source.join(FILE), &staged.join(FILE))?;
    assert!(verify(&source, &staged).is_err());
    apply(&staged)?;
    verify(&source, &staged)?;
    assert!(apply(&staged).is_err());
    let before = managed::components(&source.join(FILE), &VIEWS)?;
    for (id, bytes) in managed::components(&staged.join(FILE), &VIEWS)? {
        assert_eq!(bytes[..72], before[&id][..72]);
        assert_eq!(f32::from_le_bytes(bytes[92..96].try_into()?).abs(), 90.);
    }

    // Run the two versions in separate Unity Mono processes with an in-memory catalog.
    let managed = source.join("Managed");
    let frameworks = runtime.player().join("Frameworks");
    let runner = dir.join("mono-check");
    run(Command::new("clang")
        .arg(root.join("integrations/src/mono-check.c"))
        .arg("-o")
        .arg(&runner))?;
    copy(
        &frameworks.join("libmono-native.dylib"),
        &dir.join("libmono-native.dylib"),
    )?;
    fs::write(
        dir.join("mono.config"),
        r#"<configuration><dllmap dll="System.Native" target="./libmono-native.dylib"/></configuration>"#,
    )?;
    fs::write(
        dir.join("items.json"),
        settings::text_resource(&source, "storage/static/items")?,
    )?;
    let mut compiler = Command::new("dotnet");
    compiler
        .current_dir(dir)
        .args(["--roll-forward", "Major"])
        .arg(runtime.path().join("roslyn/csc.dll"))
        .args([
            "-noconfig",
            "-nostdlib+",
            "-out:Check.dll",
            "-resource:items.json,items",
        ])
        .arg(root.join("cli/src/saw_rack/Check.cs"));
    for name in [
        "mscorlib",
        "netstandard",
        "System",
        "System.Core",
        "Assembly-CSharp",
        "Newtonsoft.Json",
        "UnityEngine.CoreModule",
        "PhotonClient",
        "Photon.Realtime",
    ] {
        compiler.arg(format!("-r:{}/{name}.dll", managed.display()));
    }
    run(&mut compiler)?;
    let libs = runtime.path().join("monolibs/unityjit-macos");
    for (mode, patch) in [("stock", None), ("patched", Some(&patched))] {
        let paths = patch.into_iter().chain([&libs, &managed]);
        run(Command::new(&runner)
            .current_dir(dir)
            .env_remove("MONO_ENV_OPTIONS")
            .env("MONO_CONFIG", dir.join("mono.config"))
            .env("MONO_PATH", env::join_paths(paths)?)
            .arg(frameworks.join("libmonobdwgc-2.0.dylib"))
            .args(["Check.dll", mode]))?;
    }
    Ok(())
}
