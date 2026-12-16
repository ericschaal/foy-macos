//! A write-ahead record for six independent, same-volume renames. Recovery
//! works after any prefix of the commit or a previous recovery attempt.
//! Versions written by the original converter record only member identities.
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde::{Deserialize, Serialize};
use tempfile::Builder;

use super::{
    APP, BACKUP, Id, JOURNAL, LAUNCHER, MEMBERS, REQUIRED, STAGE, directory_id, id,
    install::regular, internal_only, present, private,
};

type Inventory = BTreeMap<String, Id>;

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Journal {
    version: u8,
    source: String,
    backup: String,
    old: Inventory,
    new: Inventory,
    #[serde(skip_serializing_if = "Option::is_none")]
    locations: Option<[Id; 3]>,
}

fn inventory(dir: &Path) -> Result<Inventory> {
    let mut list = Inventory::new();
    for name in MEMBERS {
        let path = dir.join(name);
        if !present(&path)? {
            continue;
        }
        let info = path.symlink_metadata()?;
        let valid = if matches!(name, APP | LAUNCHER) {
            info.is_dir()
        } else {
            info.is_file() && std::os::unix::fs::MetadataExt::nlink(&info) == 1
        };
        ensure!(valid, "unexpected link or file type at {}", path.display());
        list.insert(name.to_owned(), id(&info));
    }
    Ok(list)
}

fn valid_name(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix).is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    })
}

fn relocate(from: &Path, to: &Path, name: &str, expected: Id) -> Result<()> {
    let source = from.join(name);
    let target = to.join(name);
    ensure!(
        id(&source.symlink_metadata()?) == expected,
        "source changed: {}",
        source.display()
    );
    renameat_with(CWD, &source, CWD, &target, RenameFlags::NOREPLACE)
        .with_context(|| format!("moving {} to {}", source.display(), target.display()))?;
    ensure!(
        id(&target.symlink_metadata()?) == expected,
        "destination changed: {}",
        target.display()
    );
    Ok(())
}

pub(super) fn replace(root: &Path, source: &Path) -> Result<Option<PathBuf>> {
    let record = Journal::prepare(root, source)?;
    let backup = root.join(&record.backup);
    if let Err(error) = record.apply(root, source, &backup) {
        if present(&root.join(JOURNAL))? {
            restore(root).with_context(|| {
                format!(
                    "publication failed ({error:#}). Run 'foy recover' on {}",
                    root.display()
                )
            })?;
        }
        return Err(error);
    }
    // Empty directories are harmless. Preserve Finder metadata if present.
    let _ = fs::remove_dir(source);
    if record.old.is_empty() {
        let _ = fs::remove_dir(backup);
        Ok(None)
    } else {
        Ok(Some(backup))
    }
}

pub(super) fn restore(root: &Path) -> Result<()> {
    let record = Journal::read(root)?;
    let (source, backup) = record.locations(root)?;
    record.check_layout(root, &source, &backup)?;
    for name in MEMBERS {
        if let Some(&next) = record.new.get(name)
            && !present(&source.join(name))?
        {
            relocate(root, &source, name, next)?;
        }
    }
    for name in MEMBERS.into_iter().rev() {
        if let Some(&prior) = record.old.get(name)
            && present(&backup.join(name))?
        {
            relocate(&backup, root, name, prior)?;
        }
    }
    ensure!(
        inventory(root)? == record.old
            && inventory(&source)? == record.new
            && inventory(&backup)?.is_empty(),
        "recovery did not restore the expected files"
    );
    record.finish(root, &source, &backup)?;
    let _ = fs::remove_dir(backup);
    Ok(())
}

impl Journal {
    fn read(root: &Path) -> Result<Self> {
        let data = regular(&root.join(JOURNAL), 16384)?;
        super::install::object(&data).context("invalid installation recovery record")
    }

    fn prepare(root: &Path, source: &Path) -> Result<Self> {
        ensure!(
            source.parent() == Some(root),
            "stage must be a child of the output"
        );
        let name = |p: &Path| {
            p.file_name()
                .and_then(|s| s.to_str())
                .map(str::to_owned)
                .context("invalid transaction directory")
        };
        let backup = private(root, BACKUP)?;
        let record = Self {
            version: 1,
            source: name(source)?,
            backup: name(backup.path())?,
            old: inventory(root)?,
            new: inventory(source)?,
            locations: Some([
                directory_id(root)?,
                directory_id(source)?,
                directory_id(backup.path())?,
            ]),
        };
        record.locations(root)?;
        record.check_layout(root, source, backup.path())?;

        // Publish the complete record before the first move. Retain the
        // backup after this point even on a failed move or interrupted undo.
        let mut pending = Builder::new().prefix(".foy-record-").tempfile_in(root)?;
        serde_json::to_writer(&mut pending, &record)?;
        pending.flush()?;
        pending.as_file().sync_all()?;
        pending.persist_noclobber(root.join(JOURNAL))?;
        let _ = backup.keep();
        File::open(root)?.sync_all()?;
        Ok(record)
    }

    fn locations(&self, root: &Path) -> Result<(PathBuf, PathBuf)> {
        ensure!(
            self.version == 1
                && self.source != self.backup
                && valid_name(&self.backup, BACKUP)
                && (valid_name(&self.source, STAGE) || valid_name(&self.source, BACKUP)),
            "invalid recovery directory names"
        );
        let source = root.join(&self.source);
        let backup = root.join(&self.backup);
        let ids = [
            directory_id(root)?,
            directory_id(&source)?,
            directory_id(&backup)?,
        ];
        let device = ids[0][0];
        ensure!(
            ids[1] != ids[2]
                && ids.iter().all(|id| id[0] == device)
                && self.locations.is_none_or(|saved| saved == ids),
            "transaction directories changed"
        );
        for list in [&self.old, &self.new] {
            ensure!(
                list.iter()
                    .all(|(name, id)| MEMBERS.contains(&name.as_str()) && id[0] == device),
                "unexpected transaction member"
            );
        }
        for name in REQUIRED {
            ensure!(
                self.new.contains_key(name) && (self.old.is_empty() || self.old.contains_key(name)),
                "incomplete transaction inventory"
            );
        }
        Ok((source, backup))
    }

    // Validate the entire interrupted layout before the first recovery move.
    // For each item, either version can be in the live directory but never both.
    fn check_layout(&self, root: &Path, source: &Path, backup: &Path) -> Result<()> {
        internal_only(source)?;
        internal_only(backup)?;
        let live = inventory(root)?;
        let staged = inventory(source)?;
        let saved = inventory(backup)?;
        for name in MEMBERS {
            let old = self.old.get(name);
            let new = self.new.get(name);
            let prior = saved.get(name);
            let next = staged.get(name);
            ensure!(
                (prior.is_none() || prior == old)
                    && (next.is_none() || next == new)
                    && (old.is_none() || old != new),
                "unexpected transaction files for {name}"
            );
            let from_old = old.filter(|_| prior.is_none());
            let from_new = new.filter(|_| next.is_none());
            ensure!(
                (from_old.is_none() || from_new.is_none())
                    && live.get(name) == from_old.or(from_new),
                "missing or changed transaction file {name}"
            );
        }
        Ok(())
    }

    fn apply(&self, root: &Path, source: &Path, backup: &Path) -> Result<()> {
        for name in MEMBERS {
            if let Some(&prior) = self.old.get(name) {
                relocate(root, backup, name, prior)?;
            }
        }
        for name in MEMBERS.into_iter().rev() {
            if let Some(&next) = self.new.get(name) {
                relocate(source, root, name, next)?;
            }
        }
        ensure!(
            inventory(root)? == self.new
                && inventory(backup)? == self.old
                && inventory(source)?.is_empty(),
            "publication did not install the expected files"
        );
        self.finish(root, source, backup)
    }

    fn finish(&self, root: &Path, source: &Path, backup: &Path) -> Result<()> {
        self.locations(root)?;
        ensure!(Self::read(root)? == *self, "recovery record changed");
        for dir in [source, backup, root] {
            File::open(dir)?.sync_all()?;
        }
        fs::remove_file(root.join(JOURNAL))?;
        File::open(root)?.sync_all()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
