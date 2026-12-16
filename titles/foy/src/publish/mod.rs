//! Publish only the files owned by a local conversion. The expensive build
//! runs outside the directory lock, then a short journaled commit replaces
//! the install if the application and its settings are still unchanged.
mod install;
mod journal;

#[cfg(test)]
mod tests;

use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::ErrorKind,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use rustix::fs::{Mode, OFlags, open};
use tempfile::{Builder, TempDir};
use walkdir::WalkDir;

use crate::{options::FILE, source::EXECUTABLE};
pub use install::{Installed, Launcher, installed};

pub const APP: &str = "Survival Fountain of Youth.app";
// Managed only for upgrades and rollback from earlier two-app conversions.
pub const LAUNCHER: &str = "FOY Launcher.app";
const MANIFEST: &str = "manifest.json";
const ID_FILE: &str = "steam_appid.txt";
const RECEIPT: &str = "foy-checks.json";
const JOURNAL: &str = ".foy-transaction.json";
const STAGE: &str = ".foy-stage-";
const BACKUP: &str = ".foy-backup-";
// Move executable bundles out first and install them last.
const MEMBERS: [&str; 6] = [APP, LAUNCHER, MANIFEST, ID_FILE, RECEIPT, FILE];
const REQUIRED: [&str; 3] = [APP, MANIFEST, ID_FILE];

pub fn locked(directory: &Path) -> Result<File> {
    let dir = File::from(
        open(
            directory,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .with_context(|| format!("opening {}", directory.display()))?,
    );
    dir.try_lock().with_context(|| {
        format!(
            "another converter or launcher may be using {}",
            directory.display()
        )
    })?;
    Ok(dir)
}

pub fn ensure_idle() -> Result<()> {
    for name in [EXECUTABLE, "FOYLauncher", "IslandView"] {
        let out = Command::new("/usr/bin/pgrep").args(["-x", name]).output()?;
        match out.status.code() {
            Some(1) => (),
            Some(0) => bail!("close {name} before updating the game"),
            _ => bail!(
                "cannot check whether {name} is closed: {}",
                String::from_utf8_lossy(&out.stderr)
            ),
        }
    }
    Ok(())
}

pub struct Transaction {
    root: PathBuf,
    stage: TempDir,
    root_id: Id,
    stage_id: Id,
    before: Snapshot,
    current: Option<Installed>,
}

pub fn begin(output: &Path) -> Result<Transaction> {
    ensure_idle()?;
    Transaction::start(output)
}

impl Transaction {
    fn start(output: &Path) -> Result<Self> {
        fs::create_dir_all(output)?;
        let lock = locked(output)?;
        let root = output.canonicalize()?;
        let root_id = id(&lock.metadata()?);
        ensure!(directory_id(&root)? == root_id, "output directory changed");
        let before = snapshot(&root)?;
        let current = installed(&root, false)?;
        let stage = private(&root, STAGE)?;
        let stage_id = directory_id(stage.path())?;
        Ok(Self {
            root,
            stage,
            root_id,
            stage_id,
            before,
            current,
        })
    }

    pub fn current(&self) -> Option<&Installed> {
        self.current.as_ref()
    }

    pub fn stage(&self) -> &Path {
        self.stage.path()
    }

    fn verify_snapshot(&self) -> Result<()> {
        ensure!(
            directory_id(&self.root)? == self.root_id
                && directory_id(self.stage())? == self.stage_id,
            "output or staging directory was replaced"
        );
        ensure!(
            snapshot(&self.root)? == self.before,
            "the existing game or its settings changed during conversion. Rerun the conversion"
        );
        Ok(())
    }

    pub fn commit(self) -> Result<Option<PathBuf>> {
        // Signature verification can read the entire game. Do it before
        // reacquiring the lock so the user can still adjust their settings.
        let candidate = snapshot(self.stage())?;
        let staged = installed(self.stage(), true)?.context("missing staged app")?;
        staged.settings.validate_for(&staged.controls)?;
        ensure!(
            present(&self.stage().join(RECEIPT))? && present(&self.stage().join(FILE))?,
            "incomplete conversion. Expected {RECEIPT} and {FILE}"
        );
        let _lock = locked(&self.root)?;
        self.verify_snapshot()?;
        installed(&self.root, false)?;
        ensure!(
            snapshot(self.stage())? == candidate,
            "the release candidate changed during verification"
        );
        ensure_idle()?;
        journal::replace(&self.root, self.stage())
    }
}

impl Drop for Transaction {
    fn drop(&mut self) {
        // Do not clean up a replaced directory, unexpected extra files or
        // anything referenced by an unfinished recovery journal.
        let safe = directory_id(&self.root).ok() == Some(self.root_id)
            && directory_id(self.stage()).ok() == Some(self.stage_id)
            && matches!(present(&self.root.join(JOURNAL)), Ok(false))
            && matches!(present(&self.stage().join(".DS_Store")), Ok(false))
            && internal_only(self.stage()).is_ok();
        self.stage.disable_cleanup(!safe);
    }
}

pub fn recover(output: &Path) -> Result<()> {
    let _lock = locked(output)?;
    ensure_idle()?;
    journal::restore(output)
}

pub fn rollback(output: &Path) -> Result<()> {
    let _lock = locked(output)?;
    installed(output, false)?;
    let previous = latest(output)?;
    installed(&previous, true)?.context("empty previous installation")?;
    ensure_idle()?;
    journal::replace(output, &previous)?;
    Ok(())
}

fn latest(root: &Path) -> Result<PathBuf> {
    let mut candidates = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().starts_with(BACKUP) {
            continue;
        }
        let path = entry.path();
        directory_id(&path)?;
        if fs::read_dir(&path)?.any(|p| p.is_err() || p.is_ok_and(|e| e.file_name() != ".DS_Store"))
        {
            candidates.push(path);
        }
    }
    candidates
        .into_iter()
        .max()
        .context("no previous conversion available")
}

fn private(root: &Path, prefix: &str) -> Result<TempDir> {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    // Digits keep these names readable by earlier recovery tools. TempDir
    // creates the directory exclusively and never adopts an existing path.
    Ok(Builder::new()
        .prefix(&format!("{prefix}{stamp}-{}", std::process::id()))
        .rand_bytes(0)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(root)?)
}

fn internal_only(dir: &Path) -> Result<()> {
    for item in fs::read_dir(dir)? {
        let name = item?.file_name();
        ensure!(
            name == ".DS_Store" || MEMBERS.iter().any(|&m| m == name),
            "unexpected file in conversion stage: {name:?}"
        );
    }
    Ok(())
}

fn present(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

// Use file identity for recovery, and include change times for detecting
// in-place edits during a conversion. Reading 24 GiB again would be costly.
type Id = [u64; 2];
fn id(meta: &Metadata) -> Id {
    [meta.dev(), meta.ino()]
}

fn directory_id(path: &Path) -> Result<Id> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_dir(),
        "expected an unlinked directory at {}",
        path.display()
    );
    Ok(id(&meta))
}

#[derive(PartialEq, Eq)]
struct State {
    id: Id,
    size: u64,
    changed: (i64, i64),
    modified: (i64, i64),
}
type Snapshot = BTreeMap<PathBuf, State>;

fn snapshot(root: &Path) -> Result<Snapshot> {
    let mut entries = BTreeMap::new();
    for name in MEMBERS {
        let target = root.join(name);
        if !present(&target)? {
            continue;
        }
        for item in WalkDir::new(target).follow_root_links(false) {
            let item = item?;
            let meta = item.metadata()?;
            ensure!(
                meta.is_dir() || (meta.is_file() && meta.nlink() == 1),
                "unexpected link or special file {}",
                item.path().display()
            );
            entries.insert(
                item.into_path(),
                State {
                    id: id(&meta),
                    size: meta.len(),
                    changed: (meta.ctime(), meta.ctime_nsec()),
                    modified: (meta.mtime(), meta.mtime_nsec()),
                },
            );
        }
    }
    Ok(entries)
}
