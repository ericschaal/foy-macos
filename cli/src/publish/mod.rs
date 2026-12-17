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

use crate::profile::Profile;
pub use install::{Installed, installed, staged};
use unity_port_runtime::options::FILE;

const MANIFEST: &str = "manifest.json";
const ID_FILE: &str = "steam_appid.txt";
// Shared with the integrated settings panel, which blocks writes during recovery.
const JOURNAL: &str = ".foy-transaction.json";
const STAGE: &str = ".unity-port-stage-";
const BACKUP: &str = ".unity-port-backup-";

pub fn receipt(profile: &Profile) -> String {
    format!("{}-checks.json", profile.id)
}

type Inventory = BTreeMap<String, Id>;

struct Layout<'a> {
    profile: &'a Profile,
    app: String,
    receipt: String,
}

impl<'a> Layout<'a> {
    fn new(profile: &'a Profile) -> Self {
        Self {
            profile,
            app: profile.app(),
            receipt: receipt(profile),
        }
    }

    // Move the executable bundle out first and install it last.
    fn members(&self) -> impl DoubleEndedIterator<Item = &str> {
        [
            Some(self.app.as_str()),
            Some(MANIFEST),
            self.profile.steam_id.as_ref().map(|_| ID_FILE),
            Some(self.receipt.as_str()),
            self.profile.runtime.then_some(FILE),
        ]
        .into_iter()
        .flatten()
    }

    fn inventory(&self, dir: &Path) -> Result<Inventory> {
        for (name, enabled) in [
            (ID_FILE, self.profile.steam_id.is_some()),
            (FILE, self.profile.runtime),
        ] {
            ensure!(
                enabled || !present(&dir.join(name))?,
                "unexpected {name} for this profile"
            );
        }
        let mut list = Inventory::new();
        for name in self.members() {
            let path = dir.join(name);
            if !present(&path)? {
                continue;
            }
            let info = path.symlink_metadata()?;
            let valid = if name == self.app {
                info.is_dir()
            } else {
                info.is_file() && info.nlink() == 1
            };
            ensure!(valid, "unexpected link or file type at {}", path.display());
            list.insert(name.to_owned(), id(&info));
        }
        Ok(list)
    }
}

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

pub fn ensure_idle(profile: &Profile) -> Result<()> {
    let name = &profile.executable;
    let out = Command::new("/usr/bin/pgrep")
        .args(["-x", "--"])
        .arg(regex::escape(name))
        .output()?;
    match out.status.code() {
        Some(1) => Ok(()),
        Some(0) => bail!("close {name} before updating the game"),
        _ => bail!(
            "cannot check whether {name} is closed: {}",
            String::from_utf8_lossy(&out.stderr)
        ),
    }
}

pub struct Transaction<'a> {
    layout: Layout<'a>,
    root: PathBuf,
    stage: TempDir,
    root_id: Id,
    stage_id: Id,
    before: Snapshot,
    current: Option<Installed>,
}

pub fn begin<'a>(output: &Path, profile: &'a Profile) -> Result<Transaction<'a>> {
    ensure_idle(profile)?;
    Transaction::start(output, profile)
}

impl<'a> Transaction<'a> {
    fn start(output: &Path, profile: &'a Profile) -> Result<Self> {
        let layout = Layout::new(profile);
        fs::create_dir_all(output)?;
        let lock = locked(output)?;
        let root = output.canonicalize()?;
        let root_id = id(&lock.metadata()?);
        ensure!(directory_id(&root)? == root_id, "output directory changed");
        let before = snapshot(&root, &layout)?;
        let current = installed(&root, false, profile)?;
        let stage = private(&root, STAGE)?;
        let stage_id = directory_id(stage.path())?;
        Ok(Self {
            layout,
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
            snapshot(&self.root, &self.layout)? == self.before,
            "the existing game or its settings changed during conversion. Rerun the conversion"
        );
        Ok(())
    }

    pub fn commit(self) -> Result<Option<PathBuf>> {
        // Signature verification can read the entire game. Do it before
        // reacquiring the lock so the user can still adjust their settings.
        let profile = self.layout.profile;
        let candidate = snapshot(self.stage(), &self.layout)?;
        let staged = installed(self.stage(), true, profile)?.context("missing staged app")?;
        staged.settings.validate_for(&staged.controls)?;
        let _lock = locked(&self.root)?;
        self.verify_snapshot()?;
        installed(&self.root, false, profile)?;
        ensure!(
            snapshot(self.stage(), &self.layout)? == candidate,
            "the release candidate changed during verification"
        );
        ensure_idle(profile)?;
        journal::replace(&self.root, self.stage(), &self.layout)
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        // Do not clean up a replaced directory, unexpected extra files or
        // anything referenced by an unfinished recovery journal.
        let safe = directory_id(&self.root).ok() == Some(self.root_id)
            && directory_id(self.stage()).ok() == Some(self.stage_id)
            && matches!(present(&self.root.join(JOURNAL)), Ok(false))
            && matches!(present(&self.stage().join(".DS_Store")), Ok(false))
            && internal_only(self.stage(), &self.layout).is_ok();
        self.stage.disable_cleanup(!safe);
    }
}

pub fn recover(output: &Path, profile: &Profile) -> Result<()> {
    let _lock = locked(output)?;
    ensure_idle(profile)?;
    journal::restore(output, &Layout::new(profile))
}

pub fn rollback(output: &Path, profile: &Profile) -> Result<()> {
    let _lock = locked(output)?;
    installed(output, false, profile)?;
    let previous = latest(output)?;
    installed(&previous, true, profile)?.context("empty previous installation")?;
    ensure_idle(profile)?;
    journal::replace(output, &previous, &Layout::new(profile))?;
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
    // The timestamp orders backups. TempDir creates each directory exclusively.
    Ok(Builder::new()
        .prefix(&format!("{prefix}{stamp}-{}", std::process::id()))
        .rand_bytes(0)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(root)?)
}

fn internal_only(dir: &Path, layout: &Layout<'_>) -> Result<()> {
    for item in fs::read_dir(dir)? {
        let name = item?.file_name();
        ensure!(
            name == ".DS_Store" || layout.members().any(|m| m == name),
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

fn snapshot(root: &Path, layout: &Layout<'_>) -> Result<Snapshot> {
    let mut entries = BTreeMap::new();
    for name in layout.members() {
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
