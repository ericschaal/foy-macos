//! Independent readback of the signed game, its embedded shader evidence and
//! the network-critical assets. Never starts the player or contacts Steam.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use unity_packager::{
    Assembly, Bundle, Installation, Origin, SHADER_RECEIPT, audit_binaries, bundle,
    expected_assemblies, gpu, sha256, verify, verify_signature,
};
use unity_serialized::{instancer, settings, warmup};
use walkdir::WalkDir;

use crate::{
    convert::{self, CATALOG, PREFIX, PROGRESS},
    packages, publish,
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

fn managed_files(files: &unity_packager::Inventory) -> Result<BTreeMap<String, Assembly>> {
    let prefix = format!("{PRODUCT}_Data/Managed/");
    let originals = files
        .iter()
        .filter_map(|(name, (_, digest))| {
            Some((name.strip_prefix(&prefix)?.to_owned(), digest.to_string()))
        })
        .collect();
    expected_assemblies(originals, source::RUNTIME.inventory, packages::assemblies())
}

/// Check all files against their declared provenance. Only known categories
/// of converted records can differ. This includes the original scene streams.
fn assets(data: &Path, manifest: &Value) -> Result<usize> {
    let mut expected = BTreeSet::new();
    let mut protected = BTreeSet::new();
    let prefix = format!("{PRODUCT}_Data/");
    let inventory = source::inventory()?;
    let managed = managed_files(&inventory)?;
    ensure!(
        json!(managed) == manifest["managed"],
        "assembly inventory differs from the supported release"
    );
    for (name, (_, original)) in inventory {
        let Some(rel) = name.strip_prefix(&prefix) else {
            continue;
        };
        if rel.starts_with("Plugins/") {
            continue;
        }
        let stock = original.to_string();
        let digest = if let Some(assembly) = rel.strip_prefix("Managed/") {
            let item = managed
                .get(assembly)
                .context("missing assembly provenance")?;
            if COOP.contains(&assembly) {
                ensure!(
                    item.source == Origin::Original,
                    "changed co-op assembly {assembly}"
                );
                protected.insert(assembly.to_owned());
            }
            &item.sha256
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

#[test]
fn release_locks_define_all_mac_assemblies_without_a_build_cache() -> Result<()> {
    let files = managed_files(&source::inventory()?)?;
    assert_eq!(files.len(), 148);
    for (origin, count) in [
        (Origin::Mono, 22),
        (Origin::Player, 67),
        (Origin::Rebuilt, 4),
        (Origin::Original, 55),
    ] {
        assert_eq!(
            files.values().filter(|item| item.source == origin).count(),
            count
        );
    }
    for name in COOP {
        assert_eq!(files[*name].source, Origin::Original);
    }
    Ok(())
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

pub fn application(dir: &Path, source: &Installation, gpu_root: Option<&Path>) -> Result<Value> {
    ensure!(source.summary.hashes, "source verification required");
    let dir = dir.canonicalize()?;
    let current = publish::installed(&dir, false)?.context("no playable conversion")?;
    current.settings.validate_for(&current.controls)?;
    let app = Bundle::at(&dir.join(publish::APP));
    eprintln!("Verifying signatures, arm64 deployment targets and co-op data");
    verify_signature(&app.app)?;
    let binaries = audit_binaries(&app.contents, EXECUTABLE)?;
    if current.launcher == publish::Launcher::Separate {
        let launcher = dir.join(publish::LAUNCHER);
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
    let gpu = gpu_root
        .map(|root| gpu::Check::new(Some(&root.join(source::COMPILER_TOOLS))))
        .transpose()?;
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
    let hardware = match gpu_root {
        Some(root) => {
            eprintln!(
                "Testing game and engine compute pipelines and reading back GPU dispatch results"
            );
            let probed = crate::gpu::verify(
                &app.data,
                &root.join(source::ADAPTER).join("target/release"),
            )?;
            ensure!(
                probed["metalThreads"] == dispatch.metal_threads,
                "GPU dispatch width does not match the installed SDK"
            );
            probed
        }
        None => Value::Null,
    };
    Ok(json!({
        "format":1, "verified":true, "launcher":current.launcher.enabled(),
        "launcher_mode": current.launcher, "hardware":hardware,
        "manifest_sha256":sha256(&manifest_file)?, "source":source.summary,
        "data_files":checked,"crossplay":crossplay,"binaries":binaries,
        "warmup_rows":report["warmup"]["rows"],"shaders":shaders,
    }))
}
