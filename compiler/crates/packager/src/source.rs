//! Match an immutable Windows installation to a title-provided inventory.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use rustix::fs::{Mode, OFlags, open};
use serde::Serialize;
use unity_shader_plan::Digest;
use walkdir::WalkDir;

use crate::files::relative;

pub type Inventory = BTreeMap<String, (u64, Digest)>;

#[derive(Debug)]
pub struct Installation {
    pub root: PathBuf,
    pub executable: PathBuf,
    pub data: PathBuf,
    pub summary: SourceReport,
}

#[derive(Debug, Serialize)]
pub struct SourceReport {
    pub files: usize,
    pub bytes: u64,
    pub hashes: bool,
}

fn hash(path: &Path) -> Result<Digest> {
    let file = open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .with_context(|| format!("opening {}", path.display()))?;
    Ok(Digest::read(File::from(file))?)
}

impl Installation {
    /// Accept the game directory, its named Windows executable or its data
    /// directory. A single executable is never a substitute for the data.
    pub fn inspect(input: &Path, product: &str, files: &Inventory, full: bool) -> Result<Self> {
        let mut missing: BTreeSet<_> = files.keys().map(String::as_str).collect();
        let mut source = Self::visit(input, product, |name, path, size| {
            let (expected, digest) = files
                .get(name)
                .with_context(|| format!("unrecognized file in input: {name}"))?;
            ensure!(
                missing.remove(name) && size == *expected,
                "unexpected size or duplicate input {name}"
            );
            if full {
                ensure!(hash(path)? == *digest, "checksum mismatch for {name}");
            }
            Ok(())
        })?;
        if let Some(name) = missing.first() {
            anyhow::bail!("missing input {name}");
        }
        source.summary.hashes = full;
        Ok(source)
    }

    /// A measured inventory needs independent review before it can verify a build.
    pub fn inventory(input: &Path, product: &str) -> Result<(Self, Inventory)> {
        let mut files = Inventory::new();
        let source = Self::visit(input, product, |name, path, size| {
            let digest = hash(path)?;
            ensure!(
                files.insert(name.to_owned(), (size, digest)).is_none(),
                "duplicate input {name}"
            );
            Ok(())
        })?;
        Ok((source, files))
    }

    fn visit(
        input: &Path,
        product: &str,
        mut file: impl FnMut(&str, &Path, u64) -> Result<()>,
    ) -> Result<Self> {
        ensure!(
            relative(product)?.components().count() == 1,
            "invalid player name"
        );
        let exe = format!("{product}.exe");
        let dir = format!("{product}_Data");
        ensure!(
            !input.is_symlink(),
            "linked source selections are unsupported"
        );
        let mut root = input
            .canonicalize()
            .with_context(|| format!("opening {}", input.display()))?;
        if root
            .file_name()
            .is_some_and(|p| p == exe.as_str() || p == dir.as_str())
        {
            root.pop();
        }
        let executable = root.join(&exe);
        let data = root.join(&dir);
        ensure!(
            executable.is_file() && !executable.is_symlink() && data.is_dir() && !data.is_symlink(),
            "select the installation containing {exe} and {dir}"
        );
        let mut bytes = 0u64;
        let mut files = 0;
        let entries = WalkDir::new(&executable)
            .follow_root_links(false)
            .into_iter()
            .chain(WalkDir::new(&data).follow_root_links(false));
        for entry in entries {
            let entry = entry?;
            let ty = entry.file_type();
            if ty.is_dir() || ty.is_file() && entry.file_name() == ".DS_Store" {
                continue;
            }
            let path = entry.path();
            let name = path
                .strip_prefix(&root)?
                .to_str()
                .context("non-UTF8 game path")?;
            relative(name)?;
            let info = path.symlink_metadata()?;
            ensure!(
                ty.is_file() && info.is_file() && info.len() > 0,
                "linked, special or empty input: {name}"
            );
            file(name, path, info.len())?;
            bytes = bytes
                .checked_add(info.len())
                .context("oversized Windows installation")?;
            files += 1;
        }
        ensure!(files > 1, "incomplete source inventory");
        Ok(Self {
            root,
            executable,
            data,
            summary: SourceReport {
                files,
                bytes,
                hashes: false,
            },
        })
    }

    /// Check new destinations before creating any directories. Canonicalizing
    /// the deepest existing ancestor resolves aliases to protected folders.
    pub fn destination(&self, path: &Path) -> Result<PathBuf> {
        let target = unity_mac::paths::resolve_output(path)?;
        ensure!(
            !target.starts_with(&self.root) && !self.root.starts_with(&target),
            "cache and output must be separate from the input"
        );
        Ok(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn checks_entire_data_tree_and_rejects_writes_inside_input() -> Result<()> {
        let work = tempfile::tempdir()?;
        let root = work.path().join("game");
        let files = Inventory::from([
            ("Player.exe".into(), (1, Digest::of(b"x"))),
            ("Player_Data/test".into(), (1, Digest::of(b"x"))),
        ]);
        let data = root.join("Player_Data");
        fs::create_dir_all(&data)?;
        for name in files.keys() {
            fs::write(root.join(name), "x")?;
        }
        fs::write(data.join(".DS_Store"), "metadata")?;
        let (candidate, observed) = Installation::inventory(&data, "Player")?;
        assert_eq!(files, observed);
        assert!(!candidate.summary.hashes);
        let read = |p: &Path| Installation::inspect(p, "Player", &files, true);
        let source = read(&root.join("Player.exe"))?;
        assert_eq!(source.data, read(&data)?.data);
        assert!(source.destination(&root.join("output")).is_err());
        let alias = work.path().join("alias");
        symlink(&root, &alias)?;
        assert!(source.destination(&alias.join("output")).is_err());
        assert!(source.destination(&work.path().join("safe/output")).is_ok());
        fs::write(data.join("test"), "y")?;
        assert!(read(&root).is_err());
        assert!(Installation::inspect(&root, "Player", &files, false).is_ok());
        let mut extra = files.clone();
        extra.insert("Player_Data/missing".into(), (1, Digest::of(b"x")));
        assert!(Installation::inspect(&root, "Player", &extra, false).is_err());
        symlink(&root, data.join("linked"))?;
        assert!(Installation::inventory(&root, "Player").is_err());
        assert!(Installation::inspect(&root, "Player", &files, false).is_err());
        Ok(())
    }
}
