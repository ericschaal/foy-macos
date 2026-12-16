//! Resolve explicitly built native translators. Do not search the game or PATH.
use std::{
    fs::File,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use unity_shader_plan::{Digest, Tools};
use wait_timeout::ChildExt;

pub struct Toolchain {
    pub worker: PathBuf,
    pub identity: Tools,
}

fn hash(binary: &Path) -> Result<Digest> {
    let file = File::open(binary).with_context(|| {
        format!(
            "open {} (build the native tools or pass --tools)",
            binary.display()
        )
    })?;
    ensure!(
        file.metadata()?.is_file(),
        "expected a file at {}",
        binary.display()
    );
    Ok(Digest::read(file)?)
}

/// Development builds use the checkout's ignored .build directory. A copied
/// binary finds only its adjacent helpers and never falls back to the build host.
fn development_root(executable: &Path) -> Option<PathBuf> {
    let bin = executable.parent()?;
    if bin.ends_with(".build/unity-mac/bin") {
        return Some(bin.parent()?.to_owned());
    }
    let target = bin.parent()?;
    if target.ends_with("compiler/target") {
        return Some(target.parent()?.parent()?.join(".build/unity-mac"));
    }
    None
}

pub fn directory(folder: Option<&Path>) -> Result<PathBuf> {
    if let Some(folder) = folder {
        return Ok(folder.to_owned());
    }
    let exe = std::env::current_exe()?;
    if let Some(root) = development_root(&exe) {
        return Ok(root.join("bin"));
    }
    Ok(exe
        .parent()
        .context("missing executable directory")?
        .to_owned())
}

pub fn cache_directory() -> Result<PathBuf> {
    if let Some(root) = development_root(&std::env::current_exe()?) {
        return Ok(root.join("cache"));
    }
    Ok(std::env::home_dir()
        .context("cannot determine home directory, specify --cache")?
        .join("Library/Caches/unity-mac"))
}

/// Bound native subprocesses and always reap the child on a timeout or I/O error.
pub fn run(command: &mut Command, budget: Duration) -> Result<ExitStatus> {
    let mut child = command
        .stdin(Stdio::null())
        .spawn()
        .with_context(|| format!("start {:?}", command.get_program()))?;
    match child.wait_timeout(budget) {
        Ok(Some(status)) => Ok(status),
        short => {
            let _ = child.kill();
            child.wait()?;
            short?;
            bail!(
                "{:?} timed out after {} seconds",
                command.get_program(),
                budget.as_secs()
            )
        }
    }
}

impl Toolchain {
    pub fn load(folder: Option<&Path>) -> Result<Self> {
        let root = directory(folder)?;
        let worker = root.join("unity-hlslcc");
        let digest = hash(&worker)?;
        // Existing receipts identify the backend per stage. Both stages now
        // use the same executable. Prior receipts remain independently readable.
        let identity = Tools {
            graphics: digest,
            compute: digest,
        };
        Ok(Self {
            worker: worker.canonicalize()?,
            identity,
        })
    }

    pub fn check(&self) -> Result<()> {
        ensure!(
            hash(&self.worker)? == self.identity.graphics,
            "native translator changed during the build"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_stages_share_one_verified_worker() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("unity-hlslcc");
        std::fs::write(&path, "first")?;
        let tool = Toolchain::load(Some(dir.path()))?;
        assert_eq!(tool.identity.graphics, tool.identity.compute);
        tool.check()?;
        std::fs::write(&path, "changed")?;
        assert!(tool.check().is_err());
        Ok(())
    }

    #[test]
    fn portable_toolkits_do_not_assume_a_source_checkout() {
        for binary in [
            "/repo/compiler/target/release/unity-mac",
            "/repo/compiler/target/debug/unity-mac",
            "/repo/.build/unity-mac/bin/unity-mac",
        ] {
            assert_eq!(
                development_root(Path::new(binary)),
                Some("/repo/.build/unity-mac".into())
            );
        }
        assert!(development_root(Path::new("/local/tools/unity-mac")).is_none());
    }
}
