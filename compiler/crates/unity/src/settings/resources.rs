//! Resource names are a multimap. Keep every original entry, including
//! sub-assets sharing a path, and use only unambiguous aliases for lookups.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use anyhow::{Context, Result, ensure};

use crate::schema::{ObjectReference, ResourceManager};

use super::records::{FILE, Managers};

fn valid_path(path: &str) -> bool {
    !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn root(name: &str) -> String {
    name.split_once('/')
        .map_or(name, |(root, _)| root)
        .to_lowercase()
}

pub(super) fn register(
    manager: &mut ResourceManager,
    files: &[&str],
    aliases: &[(String, String, i64)],
) -> Result<()> {
    let occupied = manager
        .container
        .iter()
        .map(|(key, _)| root(key))
        .collect::<BTreeSet<_>>();
    let mut keys = BTreeSet::new();
    let mut additions = Vec::with_capacity(aliases.len());
    for (alias, file, id) in aliases {
        ensure!(
            valid_path(alias)
                && !occupied.contains(&root(alias))
                && keys.insert(alias.to_lowercase()),
            "invalid or occupied resource alias {alias:?}"
        );
        ensure!(valid_path(file), "invalid resource external {file:?}");
        let mut indices = files
            .iter()
            .enumerate()
            .filter(|(_, name)| name.eq_ignore_ascii_case(file));
        let (index, _) = indices
            .next()
            .with_context(|| format!("missing resource external {file}"))?;
        ensure!(
            indices.next().is_none() && *id != 0,
            "ambiguous or null resource reference for {alias}"
        );
        additions.push((
            alias.clone(),
            ObjectReference {
                file_id: i32::try_from(index + 1)?,
                path_id: *id,
            },
        ));
    }
    ensure!(
        manager.container.is_sorted_by(|a, b| a.0 <= b.0),
        "unordered Unity resource table"
    );
    manager.container.extend(additions);
    // Stable sort preserves the original order of same-path sub-assets.
    manager.container.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(())
}

fn unique(manager: ResourceManager, files: &[&str]) -> Result<BTreeMap<String, (String, i64)>> {
    let mut result = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for (name, ptr) in manager.container {
        let path = name.to_lowercase();
        if !seen.insert(path.clone()) {
            result.remove(&path);
            continue;
        }
        if ptr.path_id == 0 {
            continue;
        }
        let file = match usize::try_from(ptr.file_id)? {
            0 => FILE,
            index => *files
                .get(index - 1)
                .with_context(|| format!("invalid external for {name}"))?,
        };
        ensure!(valid_path(file), "invalid resource external {file:?}");
        result.insert(path, (file.to_owned(), ptr.path_id));
    }
    Ok(result)
}

/// Resolve non-null, unambiguous resource paths by lowercase name. Paths with
/// several sub-assets require an explicit type and are omitted from this index.
pub fn resources(data: &Path) -> Result<BTreeMap<String, (String, i64)>> {
    let file = Managers::open(data)?;
    let table = file.read::<ResourceManager>()?;
    unique(table.value, &file.externals())
}
