//! Select a Unity Mono player from authenticated vendor archives. No package
//! installer, pre-install script or editor executable is run.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail, ensure};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde::Deserialize;
use unity_shader_plan::Digest;
use walkdir::WalkDir;

use crate::{fetch, files::relative, verify};

pub(super) const MODULE: &str = "module/TargetSupport.pkg.tmp/Payload";
const EDITOR: &str = "Unity/Unity.app/Contents";
const PLAYER: &str = "Variations/macos_arm64_player_nondevelopment_mono/UnityPlayer.app/Contents";
const PATCH: &str = "patched/UnityPlayer.dylib";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Inventory {
    module_sha256: String,
    editor_sha256: String,
    pub files: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    version: String,
    module_url: String,
    editor_url: String,
    patch_url: String,
    patch_sha256: String,
    compiler: BTreeMap<String, String>,
}

#[derive(Debug)]
pub struct Runtime {
    root: PathBuf,
    pub version: String,
}

impl Runtime {
    pub fn path(&self) -> &Path {
        &self.root
    }

    pub fn payload(&self) -> PathBuf {
        self.root.join(MODULE)
    }

    pub fn player(&self) -> PathBuf {
        self.payload().join(PLAYER)
    }

    pub fn template(&self) -> PathBuf {
        self.payload()
            .join("Source/Player/MacPlayer/MacPlayerEntryPoint")
    }

    pub fn patched_player(&self) -> PathBuf {
        self.root.join(PATCH)
    }

    /// The release fixes installer layout and compiler versions. The inventory
    /// selects the subset of Unity and BCL assemblies needed by the adapter.
    pub fn provision(
        cache: &Path,
        release: &[u8],
        inventory: &[u8],
        offline: bool,
    ) -> Result<Self> {
        let key = Digest::of_record(&(Digest::of(release), Digest::of(inventory)))?;
        let root = cache.join("unity-mac/runtime").join(key.to_string());
        let release: Release = serde_json::from_slice(release)?;
        let mut inventory: Inventory = serde_json::from_slice(inventory)?;
        for (entry, digest) in release.compiler {
            ensure!(
                inventory.files.insert(entry, digest).is_none(),
                "duplicate compiler entry"
            );
        }
        inventory
            .files
            .insert(PATCH.into(), release.patch_sha256.clone());
        let runtime = Self {
            root,
            version: release.version,
        };
        if !runtime.root.try_exists()? {
            eprintln!("Provisioning Unity {} for arm64", runtime.version);
            let archives = cache.join("runtime");
            let module = archives.join("module.pkg");
            let editor = archives.join("editor.pkg");
            let patch = archives.join(PATCH);
            fetch(
                &module,
                &release.module_url,
                &inventory.module_sha256,
                offline,
            )?;
            fetch(
                &editor,
                &release.editor_url,
                &inventory.editor_sha256,
                offline,
            )?;
            fetch(&patch, &release.patch_url, &release.patch_sha256, offline)?;
            let parent = runtime.root.parent().context("missing runtime directory")?;
            fs::create_dir_all(parent)?;
            ensure!(parent.canonicalize()? == parent, "linked runtime cache");
            let work = tempfile::tempdir_in(parent)?;
            let dist = work.path().join("runtime");
            let mut module_files = BTreeMap::new();
            let mut editor_files = BTreeMap::new();
            for name in inventory.files.keys() {
                let target = dist.join(relative(name)?);
                if name == PATCH {
                    crate::copy(&patch, &target)?;
                } else if let Some(path) = name.strip_prefix(&format!("{MODULE}/")) {
                    module_files.insert(path.to_owned(), target);
                } else {
                    editor_files.insert(editor_member(name)?, target);
                }
            }
            extract(
                &module,
                "TargetSupport.pkg.tmp/Payload",
                &module_files,
                work.path(),
            )?;
            extract(&editor, "Unity.pkg.tmp/Payload", &editor_files, work.path())?;
            check_tree(&dist, &inventory.files)?;
            renameat_with(CWD, &dist, CWD, &runtime.root, RenameFlags::NOREPLACE)?;
        } else {
            check_tree(&runtime.root, &inventory.files)?;
        }
        Ok(runtime)
    }
}

fn editor_member(name: &str) -> Result<String> {
    if let Some(path) = name.strip_prefix("monolibs/") {
        Ok(format!("{EDITOR}/MonoBleedingEdge/lib/mono/{path}"))
    } else if let Some(path) = name.strip_prefix("roslyn/") {
        Ok(format!("{EDITOR}/DotNetSdkRoslyn/{path}"))
    } else if name == "unity-4.8-api/mscorlib.dll" {
        Ok(format!("{EDITOR}/UnityReferenceAssemblies/{name}"))
    } else {
        bail!("unrecognized Unity editor component {name}")
    }
}

/// macOS bsdtar understands both the outer XAR and its compressed CPIO.
/// Stream between the two readers instead of expanding a multi-GB Editor.
fn extract(
    pkg: &Path,
    payload: &str,
    members: &BTreeMap<String, PathBuf>,
    parent: &Path,
) -> Result<()> {
    ensure!(
        !members.is_empty(),
        "refusing to expand an entire installer"
    );
    let raw = tempfile::tempdir_in(parent)?;
    let mut xar = Command::new("/usr/bin/tar")
        .arg("-xOf")
        .arg(pkg)
        .arg(payload)
        .stdout(Stdio::piped())
        .spawn()?;
    let result = Command::new("/usr/bin/tar")
        .args(["-xf", "-", "-C"])
        .arg(raw.path())
        .arg("--")
        .args(members.keys().map(|name| format!("./{name}")))
        .stdin(xar.stdout.take().context("no XAR stream")?)
        .output();
    let status = xar.wait()?;
    let result = result?;
    ensure!(
        status.success() && result.status.success(),
        "extracting {payload} from {} failed ({status}, {}): {}",
        pkg.display(),
        result.status,
        String::from_utf8_lossy(&result.stderr)
    );
    for (name, target) in members {
        let path = raw.path().join(name);
        ensure!(
            path.canonicalize()? == path && path.is_file(),
            "invalid archive entry {name}"
        );
        fs::create_dir_all(target.parent().context("missing directory")?)?;
        fs::rename(path, target)?;
    }
    Ok(())
}

fn check_tree(root: &Path, files: &BTreeMap<String, String>) -> Result<()> {
    ensure!(root.canonicalize()? == root, "linked Unity runtime");
    let mut remaining = files.keys().map(String::as_str).collect::<BTreeSet<_>>();
    for entry in WalkDir::new(root) {
        let entry = entry?;
        if entry.file_type().is_dir() {
            continue;
        }
        let name = entry
            .path()
            .strip_prefix(root)?
            .to_str()
            .context("non-UTF8 runtime member")?;
        let digest = files
            .get(name)
            .with_context(|| format!("unexpected runtime member {name}"))?;
        verify(entry.path(), digest)?;
        remaining.remove(name);
    }
    if let Some(missing) = remaining.first() {
        bail!("missing Unity runtime member {missing}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_runtime_inventory() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let inventory = BTreeMap::from([("lib".into(), Digest::of(b"valid").to_string())]);
        assert!(check_tree(&root, &inventory).is_err());
        fs::write(root.join("lib"), "valid")?;
        check_tree(&root, &inventory)?;
        fs::write(root.join("other"), "other")?;
        assert!(check_tree(&root, &inventory).is_err());
        Ok(())
    }
}
