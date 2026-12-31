//! Independent readback of the signed game, its embedded shader evidence and
//! the network-critical assets. Never starts the player or contacts Steam.
use std::{collections::BTreeSet, fs, path::Path};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use unity_integrations::foy;
use unity_packager::{
    Assembly, Bundle, Installation, SHADER_RECEIPT, audit_binaries, bundle, gpu, sha256, verify,
    verify_signature,
};
use unity_serialized::{instancer, settings, warmup};
use walkdir::WalkDir;

use crate::{
    convert::{self, CATALOG, PREFIX, PROGRESS},
    profile::{self, Profile},
    publish, saw_rack,
};

fn same_program(
    profile: &Profile,
    source: &Installation,
    app: &Bundle,
    report: &Value,
) -> Result<Value> {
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
    if let Some(coop) = &profile.coop {
        for folder in [&source.data, &app.data] {
            let version = settings::text_resource(folder, &coop.resource)?;
            ensure!(
                version.trim() == coop.version,
                "expected {} in {} for {}",
                coop.version,
                folder.display(),
                coop.resource
            );
        }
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
    let mut checks = json!({"matching_scenes":mac.scenes.len(), "matching_scene_streams":streams,
        "network_tested":false});
    if let Some(coop) = &profile.coop {
        checks["photon_version"] = json!(coop.version);
        let matching = coop
            .assemblies
            .iter()
            .filter(|name| report["managed"][name.as_str()]["source"] == "original")
            .count();
        checks["matching_assemblies"] = json!(matching);
        checks["auto_lights"] = json!(report["foy_auto_lights"] == true);
        checks["coop_patch"] = json!(report["coop_patch"] == true);
        checks["saw_rack"] = json!(report["foy_saw_rack"] == true);
    }
    if let Some(id) = &profile.steam_id {
        checks["steam_app_id"] = json!(id);
        checks["steam_build"] = json!(profile.build);
    }
    Ok(checks)
}

fn required_digest<'a>(value: &'a Value, name: &str) -> Result<&'a str> {
    value
        .as_str()
        .with_context(|| format!("missing hash for {name}"))
}

/// Check all files against their declared provenance. Only known categories
/// of converted records can differ. This includes the original scene streams.
fn assets(profile: &Profile, source: &Path, data: &Path, manifest: &Value) -> Result<usize> {
    let mut expected = BTreeSet::new();
    let prefix = format!("{}_Data/", profile.product);
    let mut managed = json!(profile.managed);
    if !manifest["foy_saw_rack"].is_null() {
        ensure!(
            manifest["foy_saw_rack"] == true,
            "invalid saw rack patch flag"
        );
        managed[saw_rack::DLL] = json!(saw_rack::assembly(profile)?);
        saw_rack::verify(source, data)?;
    }
    let mut patches = Vec::new();
    let mut add = |patch: foy::Patch, assembly: Assembly| -> Result<()> {
        let name = format!("Managed/{}", patch.dll);
        verify(&data.join(&name), &assembly.sha256)?;
        expected.insert(name);
        managed[patch.dll] = json!(assembly);
        patches.push(patch);
        Ok(())
    };
    if manifest["coop_patch"] == true {
        add(foy::COOP, profile.receive_patch()?)?;
    }
    if !manifest["foy_auto_lights"].is_null() {
        ensure!(
            manifest["foy_auto_lights"] == true,
            "invalid automatic lights patch flag"
        );
        add(foy::AUTO_LIGHTS, profile.auto_lights_patch()?)?;
    }
    let mut startup = foy::startup(source, &patches)?;
    ensure!(
        managed == manifest["managed"],
        "assembly inventory differs from the supported release"
    );
    for (name, (_, original)) in &profile.files {
        let Some(rel) = name.strip_prefix(&prefix) else {
            continue;
        };
        if rel.starts_with("Plugins/") {
            continue;
        }
        expected.insert(rel.to_owned());
        if let Some(bytes) = startup.remove(rel) {
            ensure!(
                fs::read(data.join(rel))? == bytes,
                "unexpected startup registration in {rel}"
            );
            continue;
        }
        let stock = original.to_string();
        let digest = if let Some(assembly) = rel.strip_prefix("Managed/") {
            required_digest(&managed[assembly]["sha256"], assembly)?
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
    }
    ensure!(
        startup.is_empty(),
        "missing startup files in source inventory"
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

#[cfg(test)]
#[test]
fn receive_patch_requires_the_pinned_dll_and_exact_startup_edits() -> Result<()> {
    let source = tempfile::tempdir()?;
    let app = tempfile::tempdir()?;
    let data = app.path();
    let mut profile = profile::test_profile();
    for (name, value) in [
        ("ScriptingAssemblies.json", json!({"names":[],"types":[]})),
        ("RuntimeInitializeOnLoads.json", json!({"root":[]})),
    ] {
        let file = source.path().join(name);
        let bytes = serde_json::to_vec(&value)?;
        fs::write(&file, &bytes)?;
        fs::write(data.join(name), &bytes)?;
        profile.files.insert(
            format!("{}_Data/{name}", profile.product),
            serde_json::from_value(json!([bytes.len(), sha256(&file)?]))?,
        );
    }
    let stock = json!({"managed":{}});
    assert_eq!(assets(&profile, source.path(), data, &stock)?, 2);
    fs::create_dir(data.join("Managed"))?;
    let dll = data.join("Managed").join(foy::COOP.dll);
    fs::write(&dll, b"expected")?;
    assert!(assets(&profile, source.path(), data, &stock).is_err());
    profile.coop = Some(profile::Coop {
        resource: "version".into(),
        version: "v1".into(),
        assemblies: vec!["Network.dll".into()],
        receive_patch_sha256: Some(sha256(&dll)?),
    });
    let mut report =
        json!({"coop_patch":true,"managed":{(foy::COOP.dll):profile.receive_patch()?}});
    assert!(assets(&profile, source.path(), data, &report).is_err());
    for (name, bytes) in foy::startup(source.path(), &[foy::COOP])? {
        fs::write(data.join(name), bytes)?;
    }
    assert_eq!(assets(&profile, source.path(), data, &report)?, 3);
    fs::write(&dll, b"other")?;
    report["managed"][foy::COOP.dll]["sha256"] = json!(sha256(&dll)?);
    assert!(assets(&profile, source.path(), data, &report).is_err());
    Ok(())
}

fn player_info(profile: &Profile, app: &Bundle, manifest: &Value) -> Result<()> {
    let info: plist::Dictionary = plist::from_file(app.contents.join("Info.plist"))?;
    for (field, expected) in [
        ("CFBundleName", profile.product.as_str()),
        ("CFBundleExecutable", profile.executable.as_str()),
        ("CFBundleIdentifier", profile.identifier.as_str()),
        ("CFBundleVersion", profile.build.as_str()),
        ("UnityBuildNumber", profile.unity.as_str()),
        ("LSMinimumSystemVersion", "11.0"),
    ] {
        ensure!(
            info.get(field).and_then(|v| v.as_string()) == Some(expected),
            "unexpected {field}"
        );
    }
    verify(
        &app.contents.join("MacOS").join(&profile.executable),
        required_digest(&manifest["entry"]["sha256"], &profile.executable)?,
    )?;
    if profile.runtime {
        let key = convert::warmup_key(manifest)?;
        ensure!(
            info.get("UnityPortShaderWarmupKey")
                .and_then(|v| v.as_string())
                == Some(&key),
            "unexpected shader warmup key"
        );
        let rows = manifest["warmup"]["rows"]
            .as_u64()
            .context("missing warmup rows")?;
        ensure!(
            rows > 0
                && info
                    .get("UnityPortShaderWarmupRows")
                    .and_then(|v| v.as_unsigned_integer())
                    == Some(rows),
            "wrong shader preparation size"
        );
        verify(
            &app.contents.join(PROGRESS),
            required_digest(&manifest["entry"]["progress_helper_sha256"], PROGRESS)?,
        )?;
        catalogue(app, manifest)?;
    } else {
        ensure!(
            manifest["warmup"].is_null() && !app.contents.join(PROGRESS).try_exists()?,
            "unexpected runtime artifacts"
        );
    }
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

pub fn application(
    dir: &Path,
    profile: &Profile,
    source: &Installation,
    gpu_root: Option<&Path>,
    current: &publish::Installed,
) -> Result<Value> {
    ensure!(source.summary.hashes, "source verification required");
    let dir = dir.canonicalize()?;
    let app = Bundle::at(&dir.join(profile.app()));
    eprintln!("Verifying signatures, arm64 deployment targets and protected data");
    verify_signature(&app.app)?;
    let binaries = audit_binaries(&app.contents, &profile.executable)?;
    let manifest_file = dir.join("manifest.json");
    ensure!(
        manifest_file.symlink_metadata()?.is_file()
            && manifest_file.metadata()?.len() <= 2 * 1024 * 1024,
        "invalid build report"
    );
    let report: Value = serde_json::from_slice(&fs::read(&manifest_file)?)?;
    ensure!(
        report["game"] == profile.product
            && report["converter"] == profile.converter()
            && report["schema"] == 1
            && report["player"] == profile.unity
            && report["arch"] == "arm64"
            && report[profile.build_field()] == profile.build
            && report["windows"]["inventory_sha256"] == profile.inventory_sha256
            && report["omitted_windows_plugins"] == json!(profile.windows_plugins)
            && report["photon_version"] == json!(profile.coop.as_ref().map(|c| &c.version))
            && report["diagnostic"] == false
            && report["bundle_identifier"] == profile.identifier,
        "installed build report does not match the selected profile"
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
    player_info(profile, &app, &report)?;
    let packages = profile.packages.verify_installed(&app.contents)?;
    for package in ["steam", "text", "input", "postprocessing"] {
        ensure!(
            packages[package] == report[package],
            "stale {package} report"
        );
    }
    let checked = assets(profile, &source.data, &app.data, &report)?;
    let valleys = &report["foy_roof_valleys"];
    ensure!(
        valleys.is_null() || (profile.patches.roof_valleys && valleys == true),
        "unexpected roof placement patch"
    );
    if profile.patches.roof_valleys {
        // Earlier installations have no manifest flag and retain the original bounds.
        crate::roofs::verify(&source.data, &app.data, valleys == true)?;
    }
    let crossplay = same_program(profile, source, &app, &report)?;
    let threads = if profile.gpu_instancer {
        let mut dispatch = instancer::verify(&app.data)?;
        // Only the pre-conversion state is historical.
        dispatch.changed = report["gpu_instancer"]["changed"]
            .as_bool()
            .context("missing GPU Instancer build record")?;
        ensure!(
            json!(dispatch) == report["gpu_instancer"],
            "GPU Instancer evidence mismatch"
        );
        Some(dispatch.metal_threads)
    } else {
        ensure!(
            report["gpu_instancer"].is_null(),
            "unexpected GPU Instancer edit"
        );
        None
    };
    let gpu = gpu_root
        .map(|root| gpu::Check::new(Some(&root.join(profile::COMPILER_TOOLS))))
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
            let probed = crate::gpu::verify(
                &app.data,
                &root.join("target/release"),
                profile.gpu_instancer,
                profile.crest,
            )?;
            if let Some(expected) = threads {
                ensure!(
                    probed["metalThreads"] == expected,
                    "GPU dispatch width does not match the installed SDK"
                );
            }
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
