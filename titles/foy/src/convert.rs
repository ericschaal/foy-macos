//! This is the title recipe. The framework has no default game, SDK plugins,
//! network version, startup code, launcher or persistent graphics policy.
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Write,
    num::NonZeroUsize,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use plist::Dictionary;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use unity_packager::{Bundle, Compilation, Identity, Installation, Source, bundle, sha256};
use unity_serialized::{instancer, managed, mesh, settings, warmup};

use crate::{
    launcher,
    options::Settings,
    packages,
    source::{self, BUILD, EXECUTABLE, IDENTIFIER, PHOTON, PRODUCT, STEAM_ID, UNITY},
};

pub const CONTROLS: &[&str] = &[
    "aa",
    "prewarm",
    "prepare-shaders",
    "automatic-prewarm",
    "hang-reports",
    "taa-shared",
];
pub const PROGRESS: &str = "Helpers/FOYShaderProgress";
pub const CATALOG: &str = "FOYWarmup.tsv";
pub const PREFIX: &str = "foyshaderwarmup";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Memory {
    #[default]
    Game,
    Compact,
}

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
    pub cache: &'a Path,
    pub source: &'a Installation,
    pub jobs: NonZeroUsize,
    pub offline: bool,
    pub memory: Memory,
    pub launcher: bool,
    pub settings: Settings,
}

impl Build<'_> {
    fn compile(&self, work: &Path) -> Result<bundle::Pack> {
        let options = Compilation {
            input: Source {
                source: self.source.data.clone(),
                tools: Some(self.root.join(source::COMPILER_TOOLS)),
            },
            jobs: self.jobs,
            cache: Some(self.cache.join("unity-mac/cache")),
        };
        let profile = self.root.join(source::ADAPTER).join("profile.json");
        ensure!(
            serde_json::from_slice::<Value>(&fs::read(&profile)?)?
                == serde_json::from_str::<Value>(include_str!("../profile.json"))?,
            "shader profile changed since the adapter was built"
        );
        bundle::build(&options, &work.join("metal.shaderpack"), Some(&profile))
    }

    /// The caller verifies and promotes the completed directory. Intermediates
    /// and temporary libraries never share a directory with ship-ready files.
    pub fn assemble(&self, stage: &Path) -> Result<()> {
        ensure!(self.source.summary.hashes, "source must be fully verified");
        let work = tempfile::Builder::new()
            .prefix(".foy-work-")
            .tempdir_in(stage.parent().context("missing output volume")?)?;
        let runtime = source::RUNTIME.provision(self.cache, self.offline)?;
        ensure!(runtime.version == UNITY, "Unity release mismatch");
        eprintln!("Building and testing Steamworks, text, input and rendering packages");
        let built = work.path().join("packages");
        packages::build(
            self.root,
            self.cache,
            runtime.path(),
            &self.source.data,
            &built,
            true,
            self.offline,
        )?;

        eprintln!("Compiling Metal shaders");
        let pack = self.compile(work.path())?;
        let app = Bundle::at(&stage.join(format!("{PRODUCT}.app")));
        eprintln!("Staging the Apple silicon player and local game data");
        let contents = app.stage(self.source, &runtime, &pack, &built.join("Contents"))?;
        let mut report = packages::verify_installed(&app.contents)?;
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

        eprintln!("Building the scene-wide shader catalogue and configuring Metal");
        let warmup = warmup::build(&app.data, &app.resources.join(CATALOG), PREFIX)?;
        let config = settings::apply(
            &app.data,
            self.memory == Memory::Compact,
            &warmup.shader_resources,
            None,
        )?;
        let gpu = instancer::apply(&app.data)?;
        let mut hashes = BTreeMap::new();
        for name in pack
            .files()
            .keys()
            .chain(meshes.converted.keys())
            .map(String::as_str)
            .chain([
                "globalgamemanagers",
                "Resources/unity default resources",
                &gpu.file,
            ])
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
        windows["inventory_sha256"] = json!(hex::encode(Sha256::digest(source::LOCK)));
        windows["steam_build"] = json!(BUILD);
        metadata.extend([
            ("schema".into(), json!(1)),
            ("converter".into(), json!("foy-mac")),
            ("game".into(), json!(PRODUCT)),
            ("steam_build".into(), json!(BUILD)),
            ("photon_version".into(), json!(PHOTON)),
            ("arch".into(), json!("arm64")),
            ("player".into(), json!(UNITY)),
            ("bundle_identifier".into(), json!(IDENTIFIER)),
            ("diagnostic".into(), json!(false)),
            ("memory".into(), json!(self.memory)),
            (
                "fixes".into(),
                json!({"version":1, "aa":true, "controls":CONTROLS}),
            ),
            (
                "graphics".into(),
                json!({
                    "files": shaders, "summary": pack.summary, "cache_hits": pack.cache_hits,
                    "render_pipeline_requests":pack.render_pipeline_requests,
                    "unmatched_fragment_variants":pack.unmatched_fragment_variants,
                }),
            ),
            ("windows".into(), windows),
            ("meshes".into(), mesh_report),
            ("warmup".into(), json!(warmup)),
            ("settings".into(), json!(config)),
            ("gpu_instancer".into(), json!(gpu)),
            ("final_asset_sha256".into(), json!(hashes)),
        ]);
        let mut extra = Dictionary::new();
        extra.insert("FOYShaderWarmupKey".into(), warmup_key(&report)?.into());
        extra.insert(
            "FOYShaderWarmupRows".into(),
            u64::try_from(warmup.rows)?.into(),
        );
        eprintln!("Building the native player entry and checking the final shader objects");
        extra.insert(launcher::EMBEDDED_KEY.into(), self.launcher.into());
        report["embedded_launcher"] = json!(self.launcher);
        launcher::entry(self.root, &app.contents, self.launcher)?;
        let identity = Identity {
            name: PRODUCT,
            executable: EXECUTABLE,
            identifier: IDENTIFIER,
            build: BUILD,
            version: "1.0",
        };
        app.finish(&runtime, &identity, extra, pack)?;
        report["entry"] = json!({
            "option":"-max-async-pso-job-count", "value":"1", "target":"arm64-apple-macos11",
            "sha256":sha256(&app.contents.join("MacOS").join(EXECUTABLE))?,
            "progress_helper_sha256":sha256(&app.contents.join(PROGRESS))?,
        });
        write_report(&stage.join("manifest.json"), &report)?;
        fs::write(stage.join("steam_appid.txt"), format!("{STEAM_ID}\n"))?;
        self.settings.write(stage)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()?;
        let input = root.join(std::env::var_os("FOY_GAME_DIR").unwrap_or_else(|| "game".into()));
        let source = source::inspect(&input, true)?;
        let cache = source.destination(
            &root.join(std::env::var_os("FOY_CACHE").unwrap_or_else(|| ".build".into())),
        )?;
        let stage = tempfile::tempdir_in(&cache)?;
        let build = Build {
            root: &root,
            cache: &cache,
            source: &source,
            jobs: NonZeroUsize::new(4).context("jobs")?,
            offline: true,
            launcher: true,
            memory: Memory::Game,
            settings: Settings::default(),
        };
        build.assemble(stage.path())?;
        // These are reference results for this one pinned Windows release.
        // The generic library never uses them when selecting assets or passes.
        let report: Value = serde_json::from_slice(&fs::read(stage.path().join("manifest.json"))?)?;
        let mesh = &report["meshes"];
        assert_eq!(mesh["meshes"], 5070);
        assert_eq!(mesh["changed"], 7);
        assert_eq!(mesh["inline_bytes"], 101376);
        let scripts = &mesh["managed"];
        assert_eq!(scripts["meshes"], 4);
        let references = scripts["references"].as_object().context("missing reads")?;
        assert_eq!(
            references.values().filter_map(Value::as_u64).sum::<u64>(),
            15
        );
        assert_eq!(report["warmup"]["rows"], 1702);
        assert_eq!(
            report["warmup"]["sha256"],
            "1b3a37b366681d7a3dfad9984b14a7cb6a5c1fae02d8901deb14d3a808f7409a"
        );
        assert_eq!(report["graphics"]["summary"]["placements"], 52083);
        let app = Bundle::at(&stage.path().join(format!("{PRODUCT}.app")));
        let player = settings::player(&app.data)?;
        assert_eq!(player.graphics_apis, [16]);
        assert_eq!(player.shader_compilers, [14]);
        assert_eq!(
            settings::text_resource(&app.data, "build_name")?.trim(),
            PHOTON
        );
        let checked = crate::verify::application(stage.path(), &source, None)?;
        assert_eq!(checked["launcher"], true);
        assert_eq!(checked["launcher_mode"], "embedded");
        assert!(!stage.path().join(crate::publish::LAUNCHER).exists());
        assert_eq!(checked["crossplay"]["matching_assemblies"], 6);
        assert_eq!(checked["data_files"], 219);
        assert!(checked["hardware"].is_null());
        Ok(())
    }
}
