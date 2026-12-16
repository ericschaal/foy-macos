//! Independent readback of the signed game, its embedded shader evidence and
//! the network-critical assets. Never starts the player or contacts Steam.
use std::{collections::BTreeSet, fs, path::Path};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use unity_packager::{
    Bundle, Installation, SHADER_RECEIPT, audit_binaries, bundle, gpu, sha256, verify,
    verify_signature,
};
use unity_serialized::{instancer, settings, warmup};
use walkdir::WalkDir;

use crate::{
    convert::{self, CATALOG, PREFIX, PROGRESS},
    packages,
    source::{self, BUILD, EXECUTABLE, IDENTIFIER, PHOTON, PRODUCT, STEAM_ID, UNITY},
};

const COOP: &[&str] = &[
    "Assembly-CSharp.dll",
    "Assembly-CSharp-firstpass.dll",
    "Photon.Realtime.dll",
    "PhotonClient.dll",
    "Photon.Chat.dll",
    "Newtonsoft.Json.dll",
];

fn same_program(source: &Installation, app: &Bundle) -> Result<Value> {
    let win = settings::player(&source.data)?;
    let mac = settings::player(&app.data)?;
    ensure!(
        win.graphics_apis == [2]
            && win.shader_compilers == [4]
            && mac.graphics_apis == [16]
            && mac.shader_compilers == [14],
        "expected the Direct3D 11 to Metal transition"
    );
    ensure!(
        mac.product == win.product && mac.company == win.company,
        "player or save identity changed"
    );
    ensure!(
        win.scenes == mac.scenes && !win.scenes.is_empty(),
        "scene list or order changed"
    );
    for folder in [&source.data, &app.data] {
        let version = settings::text_resource(folder, "build_name")?;
        ensure!(
            version.trim() == PHOTON,
            "expected Photon {PHOTON} in {}",
            folder.display()
        );
    }
    let streams = (0..mac.scenes.len())
        .filter(|i| app.data.join(format!("level{i}.resS")).is_file())
        .count();
    for scene in 0..mac.scenes.len() {
        ensure!(
            app.data.join(format!("level{scene}")).is_file(),
            "missing game scene {scene}"
        );
    }
    Ok(
        json!({"photon_version":PHOTON,"matching_assemblies":COOP.len(),
        "matching_scenes":mac.scenes.len(),"matching_scene_streams":streams,
        "steam_app_id":STEAM_ID,"steam_build":BUILD,"network_tested":false}),
    )
}

fn required_digest<'a>(value: &'a Value, name: &str) -> Result<&'a str> {
    value
        .as_str()
        .with_context(|| format!("missing hash for {name}"))
}

/// Check all files against their declared provenance. Only known categories
/// of converted records can differ. This includes the original scene streams.
fn assets(data: &Path, manifest: &Value) -> Result<usize> {
    let mut expected = BTreeSet::new();
    let mut protected = BTreeSet::new();
    let prefix = format!("{PRODUCT}_Data/");
    for (name, (_, original)) in source::inventory()? {
        let Some(rel) = name.strip_prefix(&prefix) else {
            continue;
        };
        if rel.starts_with("Plugins/") {
            continue;
        }
        let stock = original.to_string();
        let digest = if let Some(assembly) = rel.strip_prefix("Managed/") {
            let item = &manifest["managed"][assembly];
            let kind = item["source"]
                .as_str()
                .context("missing assembly provenance")?;
            if COOP.contains(&assembly) {
                ensure!(kind == "original", "changed co-op assembly {assembly}");
                protected.insert(assembly.to_owned());
            }
            let recorded = required_digest(&item["sha256"], rel)?;
            if kind == "original" {
                ensure!(
                    recorded == stock,
                    "original assembly hash changed: {assembly}"
                );
            }
            recorded
        } else if rel == "globalgamemanagers"
            || rel == "Resources/unity default resources"
            || rel == "Resources/unity_builtin_extra"
            || rel.ends_with(".assets")
        {
            manifest["final_asset_sha256"][rel]
                .as_str()
                .unwrap_or(&stock)
        } else {
            &stock
        };
        verify(&data.join(rel), digest).with_context(|| format!("checking {rel}"))?;
        expected.insert(rel.to_owned());
    }
    ensure!(
        protected.len() == COOP.len(),
        "missing network-critical assembly"
    );
    let count = expected.len();
    for entry in WalkDir::new(data) {
        let entry = entry?;
        if entry.file_type().is_dir() {
            continue;
        }
        let name = entry
            .path()
            .strip_prefix(data)?
            .to_str()
            .context("invalid data file name")?;
        ensure!(
            entry.file_type().is_file() && expected.remove(name),
            "unexpected game file {name}"
        );
    }
    ensure!(expected.is_empty(), "missing game files {expected:?}");
    Ok(count)
}

fn player_info(app: &Bundle, manifest: &Value) -> Result<()> {
    let info: plist::Dictionary = plist::from_file(app.contents.join("Info.plist"))?;
    let key = convert::warmup_key(manifest)?;
    for (field, expected) in [
        ("CFBundleName", PRODUCT),
        ("CFBundleExecutable", EXECUTABLE),
        ("CFBundleIdentifier", IDENTIFIER),
        ("CFBundleVersion", BUILD),
        ("UnityBuildNumber", UNITY),
        ("LSMinimumSystemVersion", "11.0"),
        ("FOYShaderWarmupKey", &key),
    ] {
        ensure!(
            info.get(field).and_then(|v| v.as_string()) == Some(expected),
            "unexpected {field}"
        );
    }
    let rows = manifest["warmup"]["rows"]
        .as_u64()
        .context("missing warmup rows")?;
    ensure!(
        rows > 0
            && info
                .get("FOYShaderWarmupRows")
                .and_then(|v| v.as_unsigned_integer())
                == Some(rows),
        "wrong shader preparation size"
    );
    verify(
        &app.contents.join("MacOS").join(EXECUTABLE),
        required_digest(&manifest["entry"]["sha256"], EXECUTABLE)?,
    )?;
    verify(
        &app.contents.join(PROGRESS),
        required_digest(&manifest["entry"]["progress_helper_sha256"], PROGRESS)?,
    )?;
    let defaults = required_digest(&manifest["default_resources"], "default resources")?;
    verify(&app.resources.join("unity default resources"), defaults)?;
    verify(
        &app.data.join("Resources/unity default resources"),
        defaults,
    )?;
    Ok(())
}

fn catalogue(app: &Bundle, manifest: &Value) -> Result<()> {
    let work = tempfile::tempdir()?;
    let actual = warmup::build(&app.data, &work.path().join(CATALOG), PREFIX)?;
    ensure!(
        json!(actual) == manifest["warmup"],
        "warmup report differs from scene inventory"
    );
    verify(&app.resources.join(CATALOG), &actual.sha256)?;
    let aliases = settings::resources(&app.data)?;
    for (alias, file, id) in actual.shader_resources {
        ensure!(
            aliases.get(&alias) == Some(&(file, id)),
            "wrong shader binding at {alias}"
        );
    }
    Ok(())
}

pub fn application(dir: &Path, source: &Installation, tools: Option<&Path>) -> Result<Value> {
    ensure!(source.summary.hashes, "source verification required");
    let dir = dir.canonicalize()?;
    let app = Bundle::at(&dir.join(format!("{PRODUCT}.app")));
    eprintln!("Verifying signatures, arm64 deployment targets and co-op data");
    verify_signature(&app.app)?;
    let binaries = audit_binaries(&app.contents, EXECUTABLE)?;
    let launcher = dir.join("FOY Launcher.app");
    if launcher.try_exists()? {
        verify_signature(&launcher)?;
        audit_binaries(&launcher.join("Contents"), "FOYLauncher")?;
    }
    let manifest_file = dir.join("manifest.json");
    ensure!(
        manifest_file.symlink_metadata()?.is_file()
            && manifest_file.metadata()?.len() <= 2 * 1024 * 1024,
        "invalid build report"
    );
    let report: Value = serde_json::from_slice(&fs::read(&manifest_file)?)?;
    ensure!(
        report["game"] == PRODUCT
            && report["converter"] == "foy-mac"
            && report["schema"] == 1
            && report["player"] == UNITY
            && report["arch"] == "arm64"
            && report["steam_build"] == BUILD
            && report["photon_version"] == PHOTON
            && report["diagnostic"] == false
            && report["bundle_identifier"] == IDENTIFIER
            && report["fixes"]["controls"] == json!(convert::CONTROLS),
        "unexpected build report or legacy conversion, rebuild with the Rust converter"
    );
    ensure!(
        fs::read_to_string(dir.join("steam_appid.txt"))?.trim() == STEAM_ID,
        "expected the original Steam app ID"
    );
    for entry in WalkDir::new(&app.app).follow_root_links(false) {
        let entry = entry?;
        ensure!(
            !entry.file_type().is_symlink()
                && !entry.file_name().eq_ignore_ascii_case("steam_appid.txt"),
            "unexpected bundle entry {}",
            entry.path().display()
        );
    }
    player_info(&app, &report)?;
    let packages = packages::verify_installed(&app.contents)?;
    for package in ["steam", "text", "input", "postprocessing"] {
        ensure!(
            packages[package] == report[package],
            "stale {package} report"
        );
    }
    let checked = assets(&app.data, &report)?;
    let crossplay = same_program(source, &app)?;
    catalogue(&app, &report)?;
    let mut dispatch = instancer::verify(&app.data)?;
    // Whether the build made an edit is historical. Check every other field
    // against the effective runtime settings and linked kernel groups.
    dispatch.changed = report["gpu_instancer"]["changed"]
        .as_bool()
        .context("missing GPU Instancer build record")?;
    ensure!(
        json!(dispatch) == report["gpu_instancer"],
        "GPU Instancer evidence mismatch"
    );
    let gpu = tools.map(|path| gpu::Check::new(Some(path))).transpose()?;
    eprintln!("Reading back shader placements and render pipeline descriptors");
    let shaders = bundle::verify_receipt(
        &app.data,
        &app.resources.join(SHADER_RECEIPT),
        Some(&source.data),
        None,
        gpu,
    )?;
    ensure!(
        shaders["plan"] == report["graphics"]["summary"]["plan"]
            && shaders["render_pipeline_requests"]
                == report["graphics"]["render_pipeline_requests"],
        "shader receipt does not match the conversion"
    );
    let hardware = match tools {
        Some(path) => {
            eprintln!(
                "Testing game and engine compute pipelines and reading back GPU dispatch results"
            );
            let probed = crate::gpu::verify(&app.data, path)?;
            ensure!(
                probed["metalThreads"] == dispatch.metal_threads,
                "GPU dispatch width does not match the installed SDK"
            );
            probed
        }
        None => Value::Null,
    };
    Ok(json!({
        "format":1, "verified":true, "launcher":launcher.exists(), "hardware":hardware,
        "manifest_sha256":sha256(&manifest_file)?, "source":source.summary,
        "data_files":checked,"crossplay":crossplay,"binaries":binaries,
        "warmup_rows":report["warmup"]["rows"],"shaders":shaders,
    }))
}
