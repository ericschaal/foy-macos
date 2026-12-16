//! A pack contains converted Unity asset files and a manifest for independent
//! validation. Only a fully read-back pack is renamed into its final location.
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::BufReader,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use rustix::fs::{CWD, RenameFlags, renameat_with};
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

fn publish(working: tempfile::TempDir, output: &Path) -> Result<()> {
    // Another builder can finish at any time. Never replace even an empty directory.
    renameat_with(CWD, working.path(), CWD, output, RenameFlags::NOREPLACE)
        .with_context(|| format!("publish new pack at {}", output.display()))?;
    let _ = working.keep();
    Ok(())
}

pub fn build(options: &Compilation, output: &Path, profile: Option<&Path>) -> Result<()> {
    let data = paths::windows(&options.input.source)?;
    available(output)?;
    let output = paths::output(output, &options.cache_root(), &data)?;
    let parent = output.parent().context("missing output parent")?;
    fs::create_dir_all(parent)?;
    ensure!(
        parent.canonicalize()? == parent,
        "output parent changed during build"
    );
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
    let tag = manifest
        .profile
        .as_ref()
        .map(|p| p.identical_color_targets_tag.as_str());
    let snapshot = unity_serialized::snapshot(working.path(), tag, |_, _, _| Ok(()))?;
    manifest.evidence.verify(&snapshot.programs)?;
    let pipelines = snapshot.pipelines.requests()?.len();
    let record = File::create_new(working.path().join(MANIFEST))?;
    serde_json::to_writer(&record, &manifest)?;
    record.sync_all()?;
    publish(working, &output)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "output":output,"summary":summary,"cache_hits":compiled.hits,"packed_sources_verified":true,
            "render_pipeline_requests":pipelines,"unmatched_fragment_variants":snapshot.pipelines.unmatched,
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
    let tag = manifest
        .profile
        .as_ref()
        .map(|p| p.identical_color_targets_tag.as_str());
    let snapshot = unity_serialized::snapshot(&root, tag, |stage, digest, text| {
        if let Some(check) = &mut check {
            check.include(stage, digest, text)?;
        }
        Ok(())
    })?;
    manifest.evidence.verify(&snapshot.programs)?;
    if let Some(other) = against {
        snapshot.compare(&unity_serialized::snapshot(
            &paths::metal(other)?,
            tag,
            |_, _, _| Ok(()),
        )?)?;
    }
    let requests = snapshot.pipelines.requests()?;
    let checked = check.map(|checker| checker.run(&requests)).transpose()?;
    println!(
        "{}",
        serde_json::json!({"verified":true,"assets":manifest.files.len(),
        "render_pipeline_requests":requests.len(),"requests_sha256":Digest::of_record(&requests)?,
        "render_pipelines_linked":checked.map(|_| requests.len()),
        "unmatched_fragment_variants":snapshot.pipelines.unmatched,
        "plan":manifest.evidence.plan,"compared":against.is_some(),"metal_programs_checked":checked})
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn competing_output_is_never_replaced() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let output = temp.path().join("pack");
        available(&output)?;
        let working = tempfile::tempdir_in(temp.path())?;
        fs::write(working.path().join("file"), b"new data")?;
        fs::create_dir(&output)?;
        assert!(publish(working, &output).is_err());
        assert_eq!(fs::read_dir(output)?.count(), 0);
        Ok(())
    }

    #[test]
    fn profiles_require_matching_unity_and_a_valid_tag() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("profile.json");
        let save = |tag| {
            fs::write(
                &file,
                serde_json::json!({
                    "version":1,"unity":"2022.3.18f1","identical_color_targets_tag":tag
                })
                .to_string(),
            )
        };
        save("SharedTarget")?;
        Profile::load(&file, "2022.3.18f1")?;
        assert!(Profile::load(&file, "2022.3.1f1").is_err());
        save("invalid value")?;
        assert!(Profile::load(&file, "2022.3.18f1").is_err());
        Ok(())
    }
}
