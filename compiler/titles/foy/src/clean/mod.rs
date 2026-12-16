//! Explicit housekeeping for earlier local test builds. This command never
//! treats the conversion cache, an install directory or a backup as disposable.
mod captures;
mod files;
mod obsolete;
mod references;

#[cfg(test)]
mod tests;

use std::{collections::BTreeMap, fs, path::Path};

use anyhow::{Result, ensure};
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};

use files::{Id, Inventory, directory, id, metadata};

const KIT: [&str; 3] = [
    "compiler/Cargo.toml",
    "compiler/titles/foy/Cargo.toml",
    "compiler/profiles/foy.json",
];

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
enum Group {
    Diagnostics,
    Candidates,
    Captures,
}

#[derive(Default, Serialize)]
struct Counts {
    items: u64,
    files: u64,
    logical_bytes: u64,
}

#[derive(Default)]
struct Plan {
    entries: Inventory,
    groups: BTreeMap<Group, Counts>,
    skipped: BTreeMap<&'static str, usize>,
}

impl Plan {
    fn scan(root: &Path, build: &Path, base: Id, captures: bool) -> Result<Self> {
        let held = references::held(root, build, base)?;
        let builds = Regex::new(r"\A(diag-previous|candidate)-[a-z0-9_]{8}\z")?;
        let mut targets = Vec::new();
        for entry in fs::read_dir(build)? {
            let entry = entry?;
            if let Some(name) = entry.file_name().to_str()
                && let Some(parts) = builds.captures(name)
            {
                let group = if &parts[1] == "diag-previous" {
                    Group::Diagnostics
                } else {
                    Group::Candidates
                };
                targets.push((entry.path(), group));
            }
        }
        let logs = build.join("logs");
        if captures && metadata(&logs)?.is_some() {
            directory(&logs)?;
            let runs = Regex::new(r"\Areload-[a-z0-9_]{8}\z")?;
            for entry in fs::read_dir(logs)? {
                let entry = entry?;
                if entry.file_name().to_str().is_some_and(|s| runs.is_match(s)) {
                    targets.push((entry.path(), Group::Captures));
                }
            }
        }
        let mut result = Self::default();
        for (path, group) in targets {
            let identity = id(&path.symlink_metadata()?);
            if held.contains(&identity) {
                *result.skipped.entry("referenced").or_default() += 1;
                continue;
            }
            let candidate = match group {
                Group::Captures => captures::inspect(&path),
                _ => obsolete::inspect(&path, group == Group::Diagnostics),
            };
            let entries = match candidate {
                Ok(items) if items.values().all(|e| e.id.0 == base.0) => items,
                _ => {
                    *result.skipped.entry("unverified").or_default() += 1;
                    continue;
                }
            };
            if !entries.is_empty() {
                let counts = result.groups.entry(group).or_default();
                counts.items += 1;
                for meta in entries.values().filter(|e| !e.directory) {
                    counts.files += 1;
                    counts.logical_bytes += meta.bytes;
                }
                result.entries.extend(entries);
            }
        }
        Ok(result)
    }

    fn summary(mut self, apply: bool, captures: bool) -> Value {
        for kind in [Group::Candidates, Group::Diagnostics, Group::Captures] {
            self.groups.entry(kind).or_default();
        }
        json!({
            "apply": apply,
            "captures": captures,
            "groups": self.groups,
            "skipped": self.skipped,
            "files": self.groups.values().map(|g| g.files).sum::<u64>(),
            "logical_bytes": self.groups.values().map(|g| g.logical_bytes).sum::<u64>(),
            "caveats": [
                "Logical size can exceed reclaimed space on APFS clones and sparse files.",
                "Rollback and referenced builds are retained. Captures require explicit opt-in."
            ]
        })
    }
}

/// The CLI checks that the player is idle and holds the shared build lock on apply.
pub fn clean(root: &Path, apply: bool, captures: bool) -> Result<Value> {
    directory(root)?;
    let root = root.canonicalize()?;
    for marker in KIT {
        let path = root.join(marker);
        ensure!(
            path.canonicalize()? == path && path.symlink_metadata()?.is_file(),
            "expected the FOY converter source kit"
        );
    }
    let build = root.join(".build");
    if metadata(&build)?.is_none() {
        return Ok(Plan::default().summary(apply, captures));
    }
    let base = directory(&build)?;
    let plan = Plan::scan(&root, &build, base, captures)?;
    if apply && !plan.entries.is_empty() {
        // Re-evaluate the entire selection, including references and metadata
        // that are never themselves selected (such as a capture summary).
        let confirmed = Plan::scan(&root, &build, base, captures)?;
        ensure!(
            plan.entries == confirmed.entries,
            "cache changed during cleanup"
        );
        files::remove(&build, base, &plan.entries)?;
    }
    Ok(plan.summary(apply, captures))
}
