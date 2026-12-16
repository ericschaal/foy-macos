//! Snapshot only ordinary files and directories. Every removal is relative to
//! a verified directory descriptor and rejects replacement parent links.
use std::{
    cmp::Reverse,
    collections::BTreeMap,
    fs::{File, Metadata},
    io::{ErrorKind, Read},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use rustix::fs::{AtFlags, Mode, OFlags, open, openat, unlinkat};

pub(super) type Id = (u64, u64);
pub(super) type Inventory = BTreeMap<PathBuf, Entry>;
type Time = (i64, i64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Entry {
    pub id: Id,
    pub directory: bool,
    pub bytes: u64,
    pub modified: Time,
    pub changed: Time,
}

pub(super) fn id(meta: &Metadata) -> Id {
    (meta.dev(), meta.ino())
}

impl Entry {
    pub fn from(meta: &Metadata) -> Result<Self> {
        ensure!(
            meta.is_dir() || (meta.is_file() && meta.nlink() == 1),
            "linked or special cache entry"
        );
        Ok(Self {
            id: id(meta),
            directory: meta.is_dir(),
            bytes: meta.len(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        })
    }

    pub fn file(path: &Path) -> Result<Self> {
        let entry = Self::from(&path.symlink_metadata()?)?;
        ensure!(!entry.directory, "expected a regular file");
        Ok(entry)
    }
}

pub(super) fn metadata(path: &Path) -> Result<Option<Metadata>> {
    match path.symlink_metadata() {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn directory(path: &Path) -> Result<Id> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_dir(),
        "expected an unlinked directory at {}",
        path.display()
    );
    Ok(id(&meta))
}

fn flags(directory: bool) -> OFlags {
    let base = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    if directory {
        base | OFlags::DIRECTORY
    } else {
        base | OFlags::NONBLOCK
    }
}

/// Metadata is small even when a sibling archive is many gigabytes.
pub(super) fn read(path: &Path) -> Result<Vec<u8>> {
    const LIMIT: u64 = 1024 * 1024;
    let before = Entry::file(path)?;
    ensure!(before.bytes <= LIMIT, "oversized cache metadata");
    let file = File::from(open(path, flags(false), Mode::empty())?);
    let mut bytes = Vec::new();
    (&file).take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(
        before == Entry::from(&file.metadata()?)? && bytes.len() as u64 == before.bytes,
        "cache metadata changed while reading"
    );
    Ok(bytes)
}

pub(super) fn remove(build: &Path, expected: Id, entries: &Inventory) -> Result<()> {
    let base = File::from(open(build, flags(true), Mode::empty())?);
    ensure!(
        id(&base.metadata()?) == expected,
        "cache directory replaced"
    );
    let mut paths: Vec<_> = entries.iter().collect();
    paths.sort_by_key(|(path, _)| Reverse(path.components().count()));
    for (path, before) in paths {
        let rel = path.strip_prefix(build)?;
        let mut parts = rel.components();
        let Some(Component::Normal(name)) = parts.next_back() else {
            anyhow::bail!("invalid cache path");
        };
        let mut parent = base.try_clone()?;
        for component in parts {
            let Component::Normal(part) = component else {
                anyhow::bail!("invalid cache parent")
            };
            parent = File::from(openat(&parent, part, flags(true), Mode::empty())?);
        }
        let file = File::from(openat(
            &parent,
            name,
            flags(before.directory),
            Mode::empty(),
        )?);
        let now = Entry::from(&file.metadata()?)?;
        // Directory times and sizes can change as their children are removed.
        ensure!(
            now == *before || (before.directory && now.directory && before.id == now.id),
            "cache entry changed during cleanup: {}",
            path.display()
        );
        let options = if before.directory {
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        unlinkat(&parent, name, options).with_context(|| format!("removing {}", path.display()))?;
    }
    Ok(())
}
