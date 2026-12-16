//! A pack contains converted Unity asset files and a manifest for independent
//! validation. Only a fully read-back pack is renamed into its final location.
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::BufReader,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use unity_shader_plan::{Digest, Evidence, Tools, is_asset};

use crate::{driver::Compilation, gpu, paths, planning::Prepared};

const MANIFEST: &str = "shader-pack.json";
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    tools: Tools,
    windows: BTreeMap<String, Digest>,
    files: BTreeMap<String, Digest>,
    evidence: Evidence,
    profile: Option<Profile>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    version: u32,
    unity: String,
    identical_color_targets_tag: String,
}

impl Profile {
    fn load(path: &Path, unity: &str) -> Result<Self> {
        let profile: Self = serde_json::from_slice(&fs::read(path)?)?;
        ensure!(
            profile.version == 1 && profile.unity == unity,
            "profile does not match Unity {unity}"
        );
        let tag = &profile.identical_color_targets_tag;
        ensure!(
            (1..=128).contains(&tag.len())
                && tag.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
            "expected an identifier as the color capability tag"
        );
        Ok(profile)
    }
}

fn available(path: &Path) -> Result<()> {
    ensure!(
        matches!(path.symlink_metadata(), Err(e) if e.kind()==std::io::ErrorKind::NotFound),
        "choose a new output directory, {} is already present or inaccessible",
        path.display()
    );
    Ok(())
}

pub fn build(options: &Compilation, output: &Path, profile: Option<&Path>) -> Result<()> {
    let data = paths::windows(&options.input.source)?;
    paths::outside_install(output, &data)?;
    available(output)?;
    let parent = std::path::absolute(output)?
        .parent()
        .context("missing output parent")?
        .to_owned();
    fs::create_dir_all(&parent)?;
    let parent = parent.canonicalize()?;
    let resolved = parent.join(output.file_name().context("missing output name")?);
    let output = resolved.as_path();
    paths::outside_install(output, &data)?;
    let working = tempfile::Builder::new()
        .prefix(".unity-build-")
        .tempdir_in(parent)?;
    let prepared = Prepared::read(&options.input)?;
    let profile = profile
        .map(|path| Profile::load(path, &prepared.unity))
        .transpose()?;
    let color_tag = profile
        .as_ref()
        .map(|p| p.identical_color_targets_tag.as_str());
    let compiled = options.compile(&prepared)?;
    let summary = prepared.summary()?;
    let plan = prepared.plan;
    drop(prepared.code);
    eprintln!("Packing {} Unity files", plan.files().len());
    let files = unity_serialized::write_overlay(
        &data,
        working.path(),
        &plan,
        &compiled.programs,
        color_tag,
    )?;
    drop(compiled.programs);
    let windows = plan
        .files()
        .iter()
        .map(|(file, asset)| (file.clone(), asset.original))
        .collect();
    prepared.tools.check()?;
    let manifest = Manifest {
        version: 1,
        tools: plan.tools(),
        windows,
        files,
        evidence: compiled.evidence,
        profile,
    };
    eprintln!("Checking packed shader tables and each destination");
    manifest
        .evidence
        .verify(&unity_serialized::readback(working.path())?)?;
    let record = File::create_new(working.path().join(MANIFEST))?;
    serde_json::to_writer(&record, &manifest)?;
    record.sync_all()?;
    available(output)?;
    fs::rename(working.path(), output)?;
    let _ = working.keep();
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "output":output,"summary":summary,"cache_hits":compiled.hits,"packed_sources_verified":true,
        }))?
    );
    Ok(())
}

pub fn verify(folder: &Path, against: Option<&Path>, mut check: Option<gpu::Check>) -> Result<()> {
    let root = folder.canonicalize()?;
    let file = File::open(root.join(MANIFEST))?;
    ensure!(
        file.metadata()?.len() <= 64 * 1024 * 1024,
        "oversized shader pack manifest"
    );
    let manifest: Manifest = serde_json::from_reader(BufReader::new(file))?;
    ensure!(manifest.version == 1, "unsupported pack version");
    ensure!(
        manifest.files.keys().eq(manifest.windows.keys())
            && manifest.files.keys().eq(manifest.evidence.programs.keys()),
        "incomplete manifest"
    );
    for (name, expected) in &manifest.files {
        ensure!(is_asset(name), "invalid asset name");
        let path = root.join(name);
        ensure!(
            path.canonicalize()? == path && path.is_file(),
            "invalid asset {name}"
        );
        ensure!(
            Digest::read(File::open(path)?)? == *expected,
            "file digest mismatch for {name}"
        );
    }
    let snapshot = unity_serialized::snapshot(&root, |stage, digest, text| {
        if let Some(check) = &mut check {
            check.include(stage, digest, text)?;
        }
        Ok(())
    })?;
    manifest.evidence.verify(&snapshot.programs)?;
    if let Some(other) = against {
        snapshot.compare(&unity_serialized::snapshot(
            &paths::metal(other)?,
            |_, _, _| Ok(()),
        )?)?;
    }
    let checked = check.map(gpu::Check::run).transpose()?;
    println!(
        "{}",
        serde_json::json!({"verified":true,"assets":manifest.files.len(),
        "plan":manifest.evidence.plan,"compared":against.is_some(),"metal_programs_checked":checked})
    );
    Ok(())
}
