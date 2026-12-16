//! File and tool boundaries shared by the runtime and title adapters.
use std::{
    fs::{self, File},
    path::Path,
    process::Command,
};

use anyhow::{Context, Result, ensure};
use tempfile::NamedTempFile;
use unity_shader_plan::Digest;
use walkdir::WalkDir;

pub fn sha256(path: &Path) -> Result<String> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    Ok(Digest::read(file)?.to_string())
}

fn checked(command: &mut Command) -> Result<Vec<u8>> {
    let output = command
        .output()
        .with_context(|| format!("starting {command:?}"))?;
    ensure!(
        output.status.success(),
        "{command:?} exited with {}\n{}{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output.stdout)
}

pub fn run(command: &mut Command) -> Result<()> {
    checked(command).map(drop)
}

pub fn output(command: &mut Command) -> Result<String> {
    String::from_utf8(checked(command)?).context("tool did not return UTF-8 output")
}

pub fn verify(path: &Path, expected: &str) -> Result<()> {
    ensure!(
        path.symlink_metadata()?.is_file() && sha256(path)? == expected,
        "expected SHA-256 {expected} for a regular file at {}",
        path.display()
    );
    Ok(())
}

/// The caller resolves the cache root once. Never follow a link *inside*
/// that root to create directories under a source install or a signed app.
pub fn cache_directory(path: &Path) -> Result<()> {
    ensure!(
        unity_mac::paths::resolve_output(path)? == path,
        "expected an absolute, unlinked cache directory at {}",
        path.display()
    );
    fs::create_dir_all(path)?;
    ensure!(path.canonicalize()? == path, "cache directory changed");
    Ok(())
}

/// Only publish authenticated downloads. A broken or linked cache entry is a
/// hard error even in online mode, so it can be inspected before retrying.
pub fn fetch(file: &Path, url: &str, expected: &str, offline: bool) -> Result<()> {
    let parent = file.parent().context("missing archive directory")?;
    let missing = !file.try_exists()? && !file.is_symlink();
    ensure!(
        !missing || !offline,
        "missing offline input {}",
        file.display()
    );
    cache_directory(parent)?;
    if missing {
        let tmp = NamedTempFile::new_in(parent)?;
        eprintln!("Downloading {}", file.display());
        run(Command::new("/usr/bin/curl")
            .args([
                "-q",
                "--fail",
                "--location",
                "--retry",
                "3",
                "--proto",
                "=https",
                "--silent",
                "--show-error",
                "--output",
            ])
            .arg(tmp.path())
            .arg("--")
            .arg(url))?;
        verify(tmp.path(), expected).with_context(|| format!("download from {url}"))?;
        tmp.persist_noclobber(file)?;
        return Ok(());
    }
    verify(file, expected)
}

pub(crate) fn relative(name: &str) -> Result<&Path> {
    ensure!(
        !name.contains(['\\', '\0'])
            && name.split('/').all(|part| !matches!(part, "" | "." | "..")),
        "invalid relative path {name:?}"
    );
    Ok(Path::new(name))
}

/// Rust's file copy uses clonefile on APFS when the destination does not
/// exist. Never hard-link mutable staging files to the user's installation.
pub fn copy(from: &Path, to: &Path) -> Result<()> {
    ensure!(
        from.symlink_metadata()?.is_file(),
        "not a regular file: {}",
        from.display()
    );
    ensure!(
        !to.try_exists()? && !to.is_symlink(),
        "destination exists: {}",
        to.display()
    );
    fs::create_dir_all(to.parent().context("missing copy destination")?)?;
    fs::copy(from, to)
        .with_context(|| format!("copying {} to {}", from.display(), to.display()))?;
    Ok(())
}

pub fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    for entry in WalkDir::new(from).follow_root_links(false) {
        let entry = entry?;
        let dest = to.join(entry.path().strip_prefix(from)?);
        if entry.file_type().is_dir() {
            fs::create_dir_all(dest)?;
        } else {
            copy(entry.path(), &dest)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn offline_cache_requires_verified_bytes_and_regular_files() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().canonicalize()?.join("archive");
        let digest = Digest::of(b"authentic").to_string();
        let check = || fetch(&path, "https://invalid.invalid/", &digest, true);
        assert!(check().is_err());
        fs::write(&path, b"wrong")?;
        assert!(check().is_err());
        fs::write(&path, b"authentic")?;
        check()?;
        let alias = path.with_extension("alias");
        symlink(&path, &alias)?;
        assert!(fetch(&alias, "", &digest, true).is_err());
        assert!(copy(&path, &alias).is_err());
        let target = tmp.path().canonicalize()?.join("original");
        fs::create_dir(&target)?;
        let link = path.with_extension("linked-directory");
        symlink(&target, &link)?;
        assert!(fetch(&link.join("unexpected/file"), "", &digest, false).is_err());
        assert!(!target.join("unexpected").exists());
        Ok(())
    }

    #[test]
    fn inventory_names_must_be_unambiguous() {
        for name in [
            "",
            "/",
            "../loose",
            "a//b",
            "local/./b",
            "a\\b",
            "a/\0b",
            "/tmp",
        ] {
            assert!(relative(name).is_err());
        }
        assert!(relative("a folder/asset.dat").is_ok());
    }
}
