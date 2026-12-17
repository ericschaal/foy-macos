//! A write-ahead record for independent, same-volume renames. Recovery
//! works after any prefix of the commit or a previous recovery attempt.
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde::{Deserialize, Serialize};
use tempfile::Builder;

use super::{
    BACKUP, Id, Inventory, JOURNAL, Layout, STAGE, directory_id, id,
    install::{Verification, identify, regular},
    internal_only, present, private,
};

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Journal {
    version: u8,
    source: String,
    backup: String,
    old: Inventory,
    new: Inventory,
    locations: [Id; 3],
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

pub(super) fn replace(root: &Path, source: &Path, layout: &Layout<'_>) -> Result<Option<PathBuf>> {
    let record = Journal::prepare(root, source, layout)?;
    let backup = root.join(&record.backup);
    if let Err(error) = record.apply(root, source, &backup, layout) {
        if present(&root.join(JOURNAL))? {
            restore(root, layout).with_context(|| {
                format!(
                    "publication failed ({error:#}). Run recover on {}",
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

pub(super) fn restore(root: &Path, layout: &Layout<'_>) -> Result<()> {
    let record = Journal::read(root)?;
    let (source, backup) = record.locations(root, layout)?;
    record.check_layout(root, &source, &backup, layout)?;
    for name in layout.members() {
        if let Some(&next) = record.new.get(name)
            && !present(&source.join(name))?
        {
            relocate(root, &source, name, next)?;
        }
    }
    for name in layout.members().rev() {
        if let Some(&prior) = record.old.get(name)
            && present(&backup.join(name))?
        {
            relocate(&backup, root, name, prior)?;
        }
    }
    ensure!(
        layout.inventory(root)? == record.old
            && layout.inventory(&source)? == record.new
            && layout.inventory(&backup)?.is_empty(),
        "recovery did not restore the expected files"
    );
    record.finish(root, &source, &backup, layout)?;
    let _ = fs::remove_dir(backup);
    Ok(())
}

impl Journal {
    fn read(root: &Path) -> Result<Self> {
        let data = regular(&root.join(JOURNAL), 16384)?;
        super::install::object(&data).context("invalid installation recovery record")
    }

    fn prepare(root: &Path, source: &Path, layout: &Layout<'_>) -> Result<Self> {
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
            old: layout.inventory(root)?,
            new: layout.inventory(source)?,
            locations: [
                directory_id(root)?,
                directory_id(source)?,
                directory_id(backup.path())?,
            ],
        };
        record.locations(root, layout)?;
        record.check_layout(root, source, backup.path(), layout)?;

        // Publish the complete record before the first move. Retain the
        // backup after this point even on a failed move or interrupted undo.
        let mut pending = Builder::new()
            .prefix(".unity-port-record-")
            .tempfile_in(root)?;
        serde_json::to_writer(&mut pending, &record)?;
        pending.flush()?;
        pending.as_file().sync_all()?;
        pending.persist_noclobber(root.join(JOURNAL))?;
        let _ = backup.keep();
        File::open(root)?.sync_all()?;
        Ok(record)
    }

    fn locations(&self, root: &Path, layout: &Layout<'_>) -> Result<(PathBuf, PathBuf)> {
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
            ids[1] != ids[2] && ids.iter().all(|id| id[0] == device) && self.locations == ids,
            "transaction directories changed"
        );
        for list in [&self.old, &self.new] {
            ensure!(
                list.iter()
                    .all(|(name, id)| layout.members().any(|m| name == m) && id[0] == device),
                "unexpected transaction member"
            );
        }
        Ok((source, backup))
    }

    // Validate the entire interrupted layout before the first recovery move.
    // For each item, either version can be in the live directory but never both.
    fn check_layout(
        &self,
        root: &Path,
        source: &Path,
        backup: &Path,
        layout: &Layout<'_>,
    ) -> Result<()> {
        internal_only(source, layout)?;
        internal_only(backup, layout)?;
        let live = layout.inventory(root)?;
        let staged = layout.inventory(source)?;
        let saved = layout.inventory(backup)?;
        for name in layout.members() {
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
        // A different profile may use the same file names. Check both identities before moving either.
        let check = |files, moved: &Inventory, dir: &Path| {
            let location = |name: &str| if moved.contains_key(name) { dir } else { root };
            identify(
                layout,
                files,
                location,
                Verification::Installed { signed: false },
            )
        };
        check(&self.new, &staged, source)?;
        if !self.old.is_empty() {
            check(&self.old, &saved, backup)?;
        }
        Ok(())
    }

    fn apply(&self, root: &Path, source: &Path, backup: &Path, layout: &Layout<'_>) -> Result<()> {
        for name in layout.members() {
            if let Some(&prior) = self.old.get(name) {
                relocate(root, backup, name, prior)?;
            }
        }
        for name in layout.members().rev() {
            if let Some(&next) = self.new.get(name) {
                relocate(source, root, name, next)?;
            }
        }
        ensure!(
            layout.inventory(root)? == self.new
                && layout.inventory(backup)? == self.old
                && layout.inventory(source)?.is_empty(),
            "publication did not install the expected files"
        );
        self.finish(root, source, backup, layout)
    }

    fn finish(&self, root: &Path, source: &Path, backup: &Path, layout: &Layout<'_>) -> Result<()> {
        self.locations(root, layout)?;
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
