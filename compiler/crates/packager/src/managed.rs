//! Match the input player's assembly inventory to the installed Unity version.
//! A title can supply source-built replacements, but cannot add unrelated DLLs.
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use walkdir::WalkDir;

use crate::{Runtime, copy, sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Origin {
    Original,
    Player,
    Mono,
    Rebuilt,
}

#[derive(Debug, Serialize)]
pub struct Assembly {
    pub source: Origin,
    pub sha256: String,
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
    let engine = index(&runtime.payload().join("Variations/mono/Managed"))?;
    let win = index(&runtime.path().join("monolibs/unityjit-win32"))?;
    let mac = index(&runtime.path().join("monolibs/unityjit-macos"))?;
    let mut overrides = if rebuilt.try_exists()? {
        index(rebuilt)?
    } else {
        BTreeMap::new()
    };
    let mut installed = BTreeMap::new();
    for (name, original) in index(&data.join("Managed"))? {
        let (path, source) = if let Some(replacement) = overrides.remove(&name) {
            (replacement, Origin::Rebuilt)
        } else if let Some(unity) = engine.get(&name) {
            (unity.clone(), Origin::Player)
        } else if let Some(library) = win.get(&name) {
            ensure!(
                sha256(&original)? == sha256(library)?,
                "different Windows Mono library {name}"
            );
            let path = mac
                .get(&name)
                .with_context(|| format!("no Mac Mono library for {name}"))?;
            (path.clone(), Origin::Mono)
        } else {
            (original, Origin::Original)
        };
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
    ensure!(
        overrides.is_empty(),
        "replacements outside the original player inventory: {:?}",
        overrides.keys()
    );
    Ok(installed)
}

#[cfg(test)]
mod tests {
    use super::*;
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
