//! Match the input player's assembly inventory to the installed Unity version.
//! A title can supply source-built replacements, but cannot add unrelated DLLs.
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::{Runtime, copy, runtime, sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Origin {
    Original,
    Player,
    Mono,
    Rebuilt,
}

#[derive(Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Assembly {
    pub source: Origin,
    pub sha256: String,
}

const ENGINE: &str = "Variations/mono/Managed";
const WIN: &str = "monolibs/unityjit-win32";
const MAC: &str = "monolibs/unityjit-macos";

type Libraries<T> = BTreeMap<String, T>;

impl crate::UnityRelease<'_> {
    /// Eligible managed engine and class libraries, keyed by their paths
    /// relative to the runtime cache. Useful for matching debug images.
    pub fn mac_assemblies(self) -> Result<BTreeMap<PathBuf, String>> {
        let inventory: runtime::Inventory = serde_json::from_slice(self.inventory)?;
        let engine = Path::new(runtime::MODULE).join(ENGINE);
        let mut files = BTreeMap::new();
        for (name, digest) in inventory.files {
            let path = crate::files::relative(&name)?;
            if (path.starts_with(&engine) || path.starts_with(MAC))
                && path.extension().is_some_and(|ext| ext == "dll")
            {
                files.insert(path.to_owned(), digest);
            }
        }
        Ok(files)
    }
}

/// Resolve the same precedence over staged files and over trusted hash lists.
/// A report cannot change the origin of a game DLL to excuse a new digest.
fn resolve<T>(
    original: Libraries<T>,
    mut engine: Libraries<T>,
    win: Libraries<T>,
    mut mac: Libraries<T>,
    mut overrides: Libraries<T>,
    same: impl Fn(&T, &T) -> Result<bool>,
) -> Result<Libraries<(T, Origin)>> {
    let mut result = BTreeMap::new();
    for (name, value) in original {
        let item = if let Some(replacement) = overrides.remove(&name) {
            (replacement, Origin::Rebuilt)
        } else if let Some(player) = engine.remove(&name) {
            (player, Origin::Player)
        } else if let Some(library) = win.get(&name) {
            ensure!(
                same(&value, library)?,
                "different Windows Mono library {name}"
            );
            let target = mac
                .remove(&name)
                .with_context(|| format!("no Mac Mono library for {name}"))?;
            (target, Origin::Mono)
        } else {
            (value, Origin::Original)
        };
        result.insert(name, item);
    }
    ensure!(
        overrides.is_empty(),
        "replacements outside the original player inventory: {:?}",
        overrides.keys()
    );
    Ok(result)
}

/// Derive the complete managed inventory without a local runtime installation.
/// The caller supplies digests from its source and package locks.
pub fn expected_assemblies(
    original: Libraries<String>,
    runtime_lock: &[u8],
    rebuilt: Libraries<String>,
) -> Result<Libraries<Assembly>> {
    let inventory: runtime::Inventory = serde_json::from_slice(runtime_lock)?;
    let libraries = |base: &str| -> Result<Libraries<String>> {
        let mut result = BTreeMap::new();
        for (rel, digest) in &inventory.files {
            let path = crate::files::relative(rel)?;
            if path.starts_with(base) && path.extension().is_some_and(|ext| ext == "dll") {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .context("missing DLL name")?;
                ensure!(
                    result.insert(name.to_owned(), digest.clone()).is_none(),
                    "duplicate assembly {name}"
                );
            }
        }
        Ok(result)
    };
    let resolved = resolve(
        original,
        libraries(&format!("{}/{ENGINE}", runtime::MODULE))?,
        libraries(WIN)?,
        libraries(MAC)?,
        rebuilt,
        |a, b| Ok(a == b),
    )?;
    Ok(resolved
        .into_iter()
        .map(|(name, (sha256, source))| (name, Assembly { source, sha256 }))
        .collect())
}

fn index(folder: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let mut result = BTreeMap::new();
    for entry in WalkDir::new(folder).follow_root_links(false) {
        let entry = entry?;
        if entry.file_type().is_dir() || entry.file_name() == ".DS_Store" {
            continue;
        }
        let path = entry.into_path();
        ensure!(
            path.symlink_metadata()?.is_file() && path.extension().is_some_and(|ext| ext == "dll"),
            "unexpected managed input {}",
            path.display()
        );
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .context("invalid DLL name")?
            .to_owned();
        ensure!(!result.contains_key(&name), "duplicate assembly {name}");
        result.insert(name, path);
    }
    Ok(result)
}

pub(crate) fn stage(
    data: &Path,
    runtime: &Runtime,
    rebuilt: &Path,
    target: &Path,
) -> Result<BTreeMap<String, Assembly>> {
    let overrides = if rebuilt.try_exists()? {
        index(rebuilt)?
    } else {
        BTreeMap::new()
    };
    let mut installed = BTreeMap::new();
    let files = resolve(
        index(&data.join("Managed"))?,
        index(&runtime.payload().join(ENGINE))?,
        index(&runtime.path().join(WIN))?,
        index(&runtime.path().join(MAC))?,
        overrides,
        |a, b| Ok(sha256(a)? == sha256(b)?),
    )?;
    for (name, (path, source)) in files {
        let dest = target.join(&name);
        copy(&path, &dest)?;
        installed.insert(
            name,
            Assembly {
                source,
                sha256: sha256(&dest)?,
            },
        );
    }
    Ok(installed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_only_pinned_platform_and_package_replacements() -> Result<()> {
        let win = Libraries::from([("Base.dll".to_owned(), 1), ("Game.dll".to_owned(), 2)]);
        let installed = |src: Libraries<u32>, mac, extra| {
            resolve(
                src,
                Libraries::new(),
                Libraries::from([("Base.dll".to_owned(), 1)]),
                mac,
                extra,
                |a, b| Ok(a == b),
            )
        };
        let mac = Libraries::from([("Base.dll".to_owned(), 3)]);
        let expected = installed(win.clone(), mac.clone(), Libraries::new())?;
        assert_eq!(expected["Game.dll"], (2, Origin::Original));
        assert_eq!(expected["Base.dll"], (3, Origin::Mono));
        assert!(installed(win.clone(), Libraries::new(), Libraries::new()).is_err());
        assert!(
            installed(
                win.clone(),
                mac.clone(),
                Libraries::from([("Extra.dll".to_owned(), 8)])
            )
            .is_err()
        );
        let mut mismatched = win;
        mismatched.insert("Base.dll".to_owned(), 4);
        assert!(installed(mismatched, mac, Libraries::new()).is_err());
        Ok(())
    }

    #[test]
    fn ambiguous_libraries_are_errors() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        std::fs::create_dir(root.join("Facades"))?;
        std::fs::write(root.join("Core.dll"), "one")?;
        assert_eq!(index(root)?.len(), 1);
        std::fs::write(root.join("Facades/Core.dll"), "two")?;
        assert!(index(root).is_err());
        Ok(())
    }
}
