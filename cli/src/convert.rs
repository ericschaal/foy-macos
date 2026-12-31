//! Assemble one player from a validated title profile in a private staging directory.
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Write,
    num::NonZeroUsize,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use plist::Dictionary;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use unity_integrations::foy;
use unity_packager::{Bundle, Compilation, Identity, Installation, Source, bundle, sha256};
use unity_serialized::{instancer, managed, mesh, settings, warmup};

use crate::profile::{self, Memory, Profile};
use unity_port_runtime::{
    launcher,
    options::{CONTROLS, Settings, VERSION},
};

pub const PROGRESS: &str = "Helpers/UnityPortShaderProgress";
pub const CATALOG: &str = "UnityPortWarmup.tsv";
pub const PREFIX: &str = "unityportshaderwarmup";

/// Keep the graphics cache dependent only on rendering inputs. Sorting keys
/// makes the result independent of insertion order or the location of the app.
pub fn warmup_key(report: &Value) -> Result<String> {
    let shaders = report["graphics"]["files"]
        .as_object()
        .context("missing shader inventory")?
        .iter()
        .map(|(name, file)| (name, &file["sha256"]))
        .collect::<BTreeMap<_, _>>();
    let mut recipe = json!({
        "version":1, "build":report["steam_build"], "unity":report["player"],
        "renderer":report["postprocessing"]["sha256"], "defaults":report["default_resources"],
        "plan":report["warmup"]["sha256"], "resources":report["warmup"]["shader_resources"],
        "shaders":shaders,
    });
    recipe.sort_all_objects();
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(&recipe)?)))
}

pub fn write_report(path: &Path, report: &Value) -> Result<()> {
    let mut file = File::create_new(path)?;
    serde_json::to_writer_pretty(&mut file, report)?;
    writeln!(file)?;
    file.sync_all()?;
    Ok(())
}

pub struct Build<'a> {
    pub root: &'a Path,
    pub profile: &'a Profile,
    pub cache: &'a Path,
    pub source: &'a Installation,
    pub offline: bool,
    pub settings: Settings,
}

impl Build<'_> {
    fn compile(&self, work: &Path) -> Result<bundle::Pack> {
        let options = Compilation {
            input: Source {
                source: self.source.data.clone(),
                tools: Some(self.root.join(profile::COMPILER_TOOLS)),
            },
            jobs: self
                .profile
                .defaults
                .jobs
                .or(NonZeroUsize::new(4))
                .context("jobs")?,
            cache: Some(self.cache.join("unity-mac/cache")),
        };
        bundle::build_with_backend(
            &options,
            &work.join("metal.shaderpack"),
            self.profile.shader_backend,
        )
    }

    /// The caller verifies and promotes the completed directory. Intermediates
    /// and temporary libraries never share a directory with ship-ready files.
    pub fn assemble(&self, stage: &Path) -> Result<()> {
        ensure!(self.source.summary.hashes, "source must be fully verified");
        let work = tempfile::Builder::new()
            .prefix(".unity-port-work-")
            .tempdir_in(stage.parent().context("missing output volume")?)?;
        let profile = self.profile;
        let runtime = profile::RUNTIME.provision(self.cache, self.offline)?;
        ensure!(runtime.version == profile.unity, "Unity release mismatch");
        let built = work.path().join("packages");
        if !profile.packages.is_empty() {
            eprintln!("Building and testing selected packages");
            profile.packages.build(
                self.root,
                self.cache,
                runtime.path(),
                &self.source.data,
                &built,
                self.offline,
            )?;
        }
        if profile.patches.saw_rack {
            eprintln!("Enabling saws on weapon racks. All co-op players need this option.");
            crate::saw_rack::build(&self.source.data, &built)?;
        }

        eprintln!("Compiling Metal shaders");
        let pack = self.compile(work.path())?;
        let app = Bundle::at(&stage.join(profile.app()));
        eprintln!("Staging the Apple silicon player and local game data");
        let contents = app.stage(self.source, &runtime, &pack, &built.join("Contents"))?;
        ensure!(
            contents.omitted_windows_plugins == profile.windows_plugins,
            "staged plug-ins differ from the profile"
        );
        let mut report = profile.packages.verify_installed(&app.contents)?;
        let metadata = report.as_object_mut().context("invalid package report")?;
        metadata.extend(
            serde_json::to_value(&contents)?
                .as_object()
                .context("invalid assembly inventory")?
                .clone(),
        );

        eprintln!("Resolving Unity mesh consumers and managed startup calls");
        let (reads, audit) = managed::analyze(&self.source.data)?;
        let meshes = mesh::convert(&self.source.data, &app.data, reads)?;
        eprintln!(
            "Prepared {} of {} meshes ({} bytes inlined)",
            meshes.changed, meshes.meshes, meshes.inline_bytes
        );
        let mut mesh_report = serde_json::to_value(&meshes)?;
        mesh_report["managed"] = serde_json::to_value(&audit)?;

        eprintln!("Configuring Metal and selected middleware");
        let warmup = profile
            .runtime
            .then(|| warmup::build(&app.data, &app.resources.join(CATALOG), PREFIX))
            .transpose()?;
        let config = settings::apply(
            &app.data,
            profile.defaults.memory == Memory::Compact,
            warmup
                .as_ref()
                .map_or(&[], |plan| plan.shader_resources.as_slice()),
            None,
        )?;
        if profile.patches.roof_valleys {
            crate::roofs::apply(&app.data)?;
            metadata.insert("foy_roof_valleys".into(), json!(true));
        }
        if profile.patches.saw_rack {
            crate::saw_rack::apply(&app.data)?;
            metadata.insert("foy_saw_rack".into(), json!(true));
        }
        let gpu = profile
            .gpu_instancer
            .then(|| instancer::apply(&app.data))
            .transpose()?;
        let mut hashes = BTreeMap::new();
        for name in pack
            .files()
            .keys()
            .chain(meshes.converted.keys())
            .map(String::as_str)
            .chain(["globalgamemanagers", "Resources/unity default resources"])
            .chain(profile.patches.roof_valleys.then_some(crate::roofs::FILE))
            .chain(profile.patches.saw_rack.then_some(crate::saw_rack::FILE))
            .chain(gpu.iter().map(|g| g.file.as_str()))
        {
            if !hashes.contains_key(name) {
                hashes.insert(name, sha256(&app.data.join(name))?);
            }
        }
        let shaders = pack
            .files()
            .iter()
            .map(|(name, hash)| (name, json!({"sha256":hash})))
            .collect::<BTreeMap<_, _>>();
        let mut windows = serde_json::to_value(&self.source.summary)?;
        windows["inventory_sha256"] = json!(profile.inventory_sha256);
        windows[profile.build_field()] = json!(profile.build);
        metadata.extend([
            ("schema".into(), json!(1)),
            ("converter".into(), json!(profile.converter())),
            ("game".into(), json!(profile.product)),
            (profile.build_field().into(), json!(profile.build)),
            ("arch".into(), json!("arm64")),
            ("player".into(), json!(profile.unity)),
            ("bundle_identifier".into(), json!(profile.identifier)),
            ("diagnostic".into(), json!(false)),
            ("memory".into(), json!(profile.defaults.memory)),
            (
                "graphics".into(),
                json!({
                    "backend": profile.shader_backend,
                    "files": shaders, "summary": pack.summary, "cache_hits": pack.cache_hits,
                    "render_pipeline_requests":pack.render_pipeline_requests,
                    "unmatched_fragment_variants":pack.unmatched_fragment_variants,
                }),
            ),
            ("windows".into(), windows),
            ("meshes".into(), mesh_report),
            ("settings".into(), json!(config)),
            ("final_asset_sha256".into(), json!(hashes)),
        ]);
        if let Some(coop) = &profile.coop {
            report["photon_version"] = json!(coop.version);
        }
        if profile.patches.coop {
            let patch = profile.receive_patch()?;
            eprintln!("Building and verifying the co-op patch");
            foy::COOP.build(self.root, runtime.path(), &app.data, &patch.sha256)?;
            report["managed"][foy::COOP.dll] = json!(patch);
            report["coop_patch"] = json!(true);
        }
        if profile.patches.auto_lights {
            let patch = profile.auto_lights_patch()?;
            eprintln!("Building and verifying automatic lights");
            foy::AUTO_LIGHTS.build(self.root, runtime.path(), &app.data, &patch.sha256)?;
            report["managed"][foy::AUTO_LIGHTS.dll] = json!(patch);
            report["foy_auto_lights"] = json!(true);
        }
        if let Some(dispatch) = gpu {
            report["gpu_instancer"] = json!(dispatch);
        }
        let mut extra = Dictionary::new();
        if let Some(plan) = warmup {
            report["warmup"] = json!(plan);
            report["fixes"] = json!({"version":VERSION,"controls":CONTROLS});
            let embedded = profile.defaults.launcher;
            report["embedded_launcher"] = json!(embedded);
            extra.insert(
                "UnityPortShaderWarmupKey".into(),
                warmup_key(&report)?.into(),
            );
            extra.insert(
                "UnityPortShaderWarmupRows".into(),
                u64::try_from(plan.rows)?.into(),
            );
            extra.insert(launcher::EMBEDDED_KEY.into(), embedded.into());
            eprintln!("Building native player entry");
            launcher::entry(self.root, &app.contents, profile.player()?, embedded)?;
            self.settings.write(stage)?;
        }
        let identity = Identity {
            name: &profile.product,
            executable: &profile.executable,
            identifier: &profile.identifier,
            build: &profile.build,
            version: "1.0",
        };
        app.finish(&runtime, &identity, extra, pack)?;
        let binary = app.contents.join("MacOS").join(&profile.executable);
        if profile.runtime {
            report["entry"] = json!({
                "option":"-max-async-pso-job-count", "value":"1", "target":"arm64-apple-macos11",
                "progress_helper_sha256":sha256(&app.contents.join(PROGRESS))?,
            });
        }
        report["entry"]["sha256"] = json!(sha256(&binary)?);
        if let Some(id) = &profile.steam_id {
            fs::write(stage.join("steam_appid.txt"), format!("{id}\n"))?;
        }
        write_report(&stage.join("manifest.json"), &report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origins(profile: &Profile) -> Value {
        let mut counts = BTreeMap::new();
        for dll in profile.managed.values() {
            *counts.entry(dll.source).or_insert(0usize) += 1;
        }
        json!(counts)
    }

    #[test]
    fn bundled_profiles_match_assembly_baselines_without_a_build_cache() -> Result<()> {
        let titles = Path::new(env!("CARGO_MANIFEST_DIR")).join("../titles");
        if !titles.try_exists()? {
            return Ok(());
        }
        for entry in titles.read_dir()? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let folder = entry.path();
            let path = folder.join("profile.toml");
            if !path.try_exists()? {
                continue;
            }
            let profile = Profile::load(&path)?;
            let baseline = folder.join("expected.json");
            if baseline.try_exists()? {
                let expected: Value = serde_json::from_slice(&fs::read(baseline)?)?;
                if let Some(value) = expected.get("/assembly_origins") {
                    assert_eq!(&origins(&profile), value, "{}", path.display());
                }
            }
        }
        Ok(())
    }

    #[test]
    fn warmup_cache_follows_rendering_inputs() -> Result<()> {
        let mut report = json!({"graphics":{"files":{"a":{"sha256":"one"}}},
            "warmup":{"sha256":"source","shader_resources":[]},
            "default_resources":"builtins","postprocessing":{"sha256":"rendering"},
            "steam_build":"build","player":"engine"});
        let key = warmup_key(&report)?;
        report["embedded_launcher"] = json!(true);
        assert_eq!(warmup_key(&report)?, key);
        report["graphics"]["files"]["a"]["sha256"] = json!("two");
        assert_ne!(warmup_key(&report)?, key);
        Ok(())
    }

    #[test]
    #[ignore = "requires a verified Windows install and offline cache"]
    fn offline_application() -> Result<()> {
        use crate::publish;
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .context("project root")?;
        let path =
            root.join(std::env::var_os("UNITY_PORT_PROFILE").context("set UNITY_PORT_PROFILE")?);
        let profile = Profile::load(&path)?;
        let input =
            root.join(std::env::var_os("UNITY_PORT_GAME_DIR").unwrap_or_else(|| "game".into()));
        let source = profile.inspect(&input, true)?;
        let cache = source.destination(
            &root.join(std::env::var_os("UNITY_PORT_CACHE").unwrap_or_else(|| ".build".into())),
        )?;
        let stage = tempfile::tempdir_in(&cache)?;
        let build = Build {
            root,
            profile: &profile,
            cache: &cache,
            source: &source,
            offline: true,
            settings: profile.defaults.settings(),
        };
        build.assemble(stage.path())?;
        let current = publish::staged(stage.path(), &profile)?;
        let checked = crate::verify::application(stage.path(), &profile, &source, None, &current)?;
        assert_eq!(checked["launcher"], profile.defaults.launcher);
        assert_eq!(current.settings, profile.defaults.settings());
        assert!(checked["hardware"].is_null());
        let report: Value = serde_json::from_slice(&fs::read(stage.path().join("manifest.json"))?)?;
        let results =
            json!({"manifest":report,"verification":checked,"assembly_origins":origins(&profile)});
        let baseline = path.with_file_name("expected.json");
        if baseline.try_exists()? {
            let expected: BTreeMap<String, Value> = serde_json::from_slice(&fs::read(baseline)?)?;
            for (key, value) in expected {
                assert_eq!(results.pointer(&key), Some(&value), "{key}");
            }
        }
        Ok(())
    }
}
