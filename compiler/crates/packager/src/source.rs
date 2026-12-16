//! Match an immutable Windows installation to a title-provided inventory.
use std::{
    collections::BTreeMap,
    fs::{self, File},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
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

impl Installation {
    /// Accept the game directory, its named Windows executable or its data
    /// directory. A single executable is never a substitute for the data.
    pub fn inspect(input: &Path, product: &str, files: &Inventory, full: bool) -> Result<Self> {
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
        ensure!(
            files.contains_key(&exe) && files.len() > 1,
            "incomplete source inventory"
        );
        for entry in WalkDir::new(&data).follow_root_links(false) {
            let entry = entry?;
            let ty = entry.file_type();
            let path = entry
                .path()
                .strip_prefix(&root)?
                .to_str()
                .context("non-UTF8 game path")?;
            ensure!(
                ty.is_dir()
                    || ty.is_file()
                        && (entry.file_name() == ".DS_Store" || files.contains_key(path)),
                "linked, special or unrecognized file in input: {path}"
            );
        }
        let mut bytes = 0u64;
        for (name, &(size, digest)) in files {
            let rel = relative(name)?;
            ensure!(
                name == &exe || rel.starts_with(&dir),
                "invalid player entry {name}"
            );
            let path = root.join(rel);
            let meta =
                fs::symlink_metadata(&path).with_context(|| format!("missing input {name}"))?;
            ensure!(
                size > 0 && meta.is_file() && meta.len() == size,
                "unexpected size for {name}"
            );
            if full {
                ensure!(
                    Digest::read(File::open(&path)?)? == digest,
                    "checksum mismatch for {name}"
                );
            }
            bytes = bytes
                .checked_add(size)
                .context("oversized Windows installation")?;
        }
        Ok(Self {
            root,
            executable,
            data,
            summary: SourceReport {
                files: files.len(),
                bytes,
                hashes: full,
            },
        })
    }

    /// Check new destinations before creating any directories. Canonicalizing
    /// the deepest existing ancestor resolves aliases to protected folders.
    pub fn destination(&self, path: &Path) -> Result<PathBuf> {
        let abs = std::path::absolute(path)?;
        let mut parent = abs.as_path();
        while !parent.try_exists()? {
            ensure!(
                !parent.is_symlink(),
                "dangling link at {}",
                parent.display()
            );
            parent = parent.parent().context("no existing parent")?;
        }
        let suffix = abs.strip_prefix(parent)?;
        ensure!(
            !suffix
                .components()
                .any(|c| c == std::path::Component::ParentDir),
            "ambiguous path through missing folder"
        );
        let target = parent.canonicalize()?.join(suffix);
        ensure!(
            !target.starts_with(&self.root)
                && !self.root.starts_with(&target)
                && !target
                    .ancestors()
                    .any(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("app"))),
            "cache and output must be separate from the input and existing apps"
        );
        Ok(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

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
        symlink(&root, data.join("linked"))?;
        assert!(Installation::inspect(&root, "Player", &files, false).is_err());
        Ok(())
    }
}
