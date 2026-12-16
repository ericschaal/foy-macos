//! Keep old render-lab links alive even if the linked leaf is already absent.
use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result};
use walkdir::WalkDir;

use super::files::{Id, directory, id, metadata};
use crate::publish::APP;

/// Like canonicalize, with missing tail components retained. Handle '..' only
/// after expanding links so relative targets have their filesystem meaning.
fn resolve(path: &Path, remaining: &mut usize) -> Result<PathBuf> {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        if component == Component::ParentDir {
            resolved.pop();
            continue;
        }
        resolved.push(component);
        if metadata(&resolved)?.is_some_and(|meta| meta.is_symlink()) {
            *remaining = remaining.checked_sub(1).context("cache link cycle")?;
            let target = fs::read_link(&resolved)?;
            resolved.pop();
            resolved = resolve(&resolved.join(target), remaining)?;
        }
    }
    Ok(resolved)
}

pub(super) fn held(root: &Path, build: &Path, build_id: Id) -> Result<BTreeSet<Id>> {
    let mut links = Vec::new();
    for entry in fs::read_dir(build)? {
        let entry = entry?;
        if entry.file_type()?.is_symlink() {
            links.push(entry.path());
        }
    }
    for location in [
        root.join("out"),
        build.join("test"),
        build.join("working"),
        build.join("current"),
    ] {
        let Some(meta) = metadata(&location)? else {
            continue;
        };
        if meta.is_symlink() {
            links.push(location);
        } else if meta.is_dir() {
            let app = location.join(APP);
            if metadata(&app)?.is_some_and(|meta| meta.is_symlink()) {
                links.push(app);
            }
        }
    }
    let lab = build.join("renderlab");
    if metadata(&lab)?.is_some() {
        directory(&lab)?;
        for entry in WalkDir::new(lab).follow_root_links(false) {
            let entry = entry?;
            if entry.file_type().is_symlink() {
                links.push(entry.into_path());
            }
        }
    }

    let mut held = BTreeSet::new();
    for link in links {
        let target = resolve(&link, &mut 40)?;
        // Keep both a referenced build and any nested capture run. Compare
        // directory identities to handle alternate spellings on APFS.
        for ancestor in target.ancestors() {
            let Some(meta) = metadata(ancestor)? else {
                continue;
            };
            if id(&meta) == build_id {
                break;
            }
            if meta.is_dir() {
                held.insert(id(&meta));
            }
        }
    }
    Ok(held)
}
