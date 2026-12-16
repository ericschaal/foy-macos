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

/// A pinned Unity distribution and a selection of its Mono player files.
/// Additional releases or class library selections can be provided by the caller.
#[derive(Clone, Copy)]
pub struct UnityRelease<'a> {
    pub descriptor: &'a [u8],
    pub inventory: &'a [u8],
}

/// Apple silicon Mono player, matching Windows and macOS class libraries,
/// compiler files and the vendor's player update. No game files are included.
pub const UNITY_2022_3_7F1: UnityRelease<'static> = UnityRelease {
    descriptor: include_bytes!("../../../runtime/2022.3.7f1.json"),
    inventory: include_bytes!("../../../runtime/2022.3.7f1-mono.json"),
};

impl UnityRelease<'_> {
    pub fn provision(self, cache: &Path, offline: bool) -> Result<Runtime> {
        Runtime::provision(cache, self.descriptor, self.inventory, offline)
    }
}

/// Pre-existing archives are read-only inputs. A new download belongs to
/// the temporary extraction directory, never to the persistent runtime.
struct Installers<'a> {
    supplied: PathBuf,
    scratch: &'a Path,
    offline: bool,
}

impl Installers<'_> {
    fn get(&self, name: &str, url: &str, digest: &str) -> Result<PathBuf> {
        let name = relative(name)?;
        let input = self.supplied.join(name);
        if self.offline || input.try_exists()? || input.is_symlink() {
            fetch(&input, url, digest, true)?;
            return Ok(input);
        }
        let download = self.scratch.join(name);
        fetch(&download, url, digest, false)?;
        Ok(download)
    }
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
            let parent = runtime.root.parent().context("missing runtime directory")?;
            crate::cache_directory(parent)?;
            let work = tempfile::tempdir_in(parent)?;
            let installers = Installers {
                supplied: cache.join("runtime"),
                scratch: work.path(),
                offline,
            };
            let module =
                installers.get("module.pkg", &release.module_url, &inventory.module_sha256)?;
            let editor =
                installers.get("editor.pkg", &release.editor_url, &inventory.editor_sha256)?;
            let patch = installers.get(PATCH, &release.patch_url, &release.patch_sha256)?;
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
    fn pinned_release_has_a_complete_player_and_paired_class_libraries() -> Result<()> {
        let version = UNITY_2022_3_7F1;
        let release: Release = serde_json::from_slice(version.descriptor)?;
        let inventory: Inventory = serde_json::from_slice(version.inventory)?;
        assert_eq!(release.version, "2022.3.7f1");
        assert!(release.compiler.contains_key("roslyn/csc.dll"));
        for member in [
            "MacOS/UnityPlayer",
            "Frameworks/UnityPlayer.dylib",
            "Resources/unity default resources",
        ] {
            assert!(
                inventory
                    .files
                    .contains_key(&format!("{MODULE}/{PLAYER}/{member}"))
            );
        }
        let classes = |os: &str| {
            let prefix = format!("monolibs/unityjit-{os}/");
            inventory
                .files
                .keys()
                .filter_map(|path| path.strip_prefix(&prefix))
                .collect::<BTreeSet<_>>()
        };
        let mac = classes("macos");
        assert!(mac.contains("mscorlib.dll"));
        assert_eq!(mac, classes("win32"));
        for digest in inventory
            .files
            .values()
            .chain(release.compiler.values())
            .chain([
                &release.patch_sha256,
                &inventory.editor_sha256,
                &inventory.module_sha256,
            ])
        {
            assert!(digest.len() == 64 && digest.bytes().all(|c| c.is_ascii_hexdigit()));
        }
        let managed = version.mac_assemblies()?;
        assert!(
            managed
                .keys()
                .any(|f| f.ends_with("UnityEngine.CoreModule.dll"))
        );
        assert!(managed.keys().any(|f| f.ends_with("mscorlib.dll")));
        assert!(
            managed
                .keys()
                .all(|f| !f.starts_with("monolibs/unityjit-win32"))
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires a verified Unity runtime or original installers in UNITY_MAC_CACHE"]
    fn offline_player() -> Result<()> {
        let cache =
            PathBuf::from(std::env::var_os("UNITY_MAC_CACHE").context("set UNITY_MAC_CACHE")?)
                .canonicalize()?;
        let player = UNITY_2022_3_7F1.provision(&cache, true)?;
        assert!(player.player().join("MacOS/UnityPlayer").is_file());
        assert!(player.patched_player().is_file());
        assert!(player.template().join("Info.plist").is_file());
        assert!(player.path().join("roslyn/csc.dll").is_file());
        for (path, hash) in UNITY_2022_3_7F1.mac_assemblies()? {
            verify(&player.path().join(path), &hash)?;
        }
        Ok(())
    }

    #[test]
    fn installer_downloads_are_temporary_and_supplied_archives_are_preserved() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cache = dir.path().canonicalize()?;
        let supplied = cache.join("runtime");
        let name = "editor.pkg";
        let digest = Digest::of(b"valid").to_string();
        let input = supplied.join(name);
        let download;
        {
            let work = tempfile::tempdir_in(&cache)?;
            let mut installers = Installers {
                supplied: supplied.clone(),
                scratch: work.path(),
                offline: true,
            };
            // Stand in for a completed download, without network access.
            download = work.path().join(name);
            fs::write(&download, b"valid")?;
            assert!(installers.get(name, "", &digest).is_err());
            assert!(!supplied.exists());
            installers.offline = false;
            assert_eq!(installers.get(name, "", &digest)?, download);
            fs::create_dir(&supplied)?;
            fs::write(&input, b"wrong")?;
            assert!(installers.get(name, "", &digest).is_err());
            assert_eq!(fs::read(&input)?, b"wrong");
            fs::write(&input, b"valid")?;
            assert_eq!(installers.get(name, "", &digest)?, input);
            installers.offline = true;
            assert_eq!(installers.get(name, "", &digest)?, input);
        }
        assert!(!download.exists());
        verify(&input, &digest)?;
        Ok(())
    }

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
