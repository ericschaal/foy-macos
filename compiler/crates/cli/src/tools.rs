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

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    clap::ValueEnum,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    /// Original HLSLcc worker for all stages.
    #[default]
    Cpp,
    /// Rust graphics and compute with the C++ worker for device buffers.
    Hybrid,
}

pub struct Toolchain {
    pub worker: PathBuf,
    pub identity: Tools,
    pub(crate) backend: Backend,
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

/// The worker and checkers travel with the CLI. Embedders may supply a separate folder.
pub fn directory(folder: Option<&Path>) -> Result<PathBuf> {
    if let Some(folder) = folder {
        return Ok(folder.to_owned());
    }
    let exe = std::env::current_exe()?;
    Ok(exe
        .parent()
        .context("missing executable directory")?
        .to_owned())
}

pub fn cache_directory() -> Result<PathBuf> {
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
        Self::using(folder, Backend::Cpp)
    }

    fn identity(worker: &Path, backend: Backend) -> Result<Tools> {
        let native = hash(worker)?;
        let digest = match backend {
            Backend::Cpp => native,
            // Either stage can invoke the native worker for device buffers.
            Backend::Hybrid => {
                Digest::of_record(&("hybrid", hash(&std::env::current_exe()?)?, native))?
            }
        };
        Ok(Tools {
            graphics: digest,
            compute: digest,
        })
    }

    pub(crate) fn using(folder: Option<&Path>, backend: Backend) -> Result<Self> {
        let root = directory(folder)?;
        let worker = root.join("unity-hlslcc");
        let identity = Self::identity(&worker, backend)?;
        Ok(Self {
            worker: worker.canonicalize()?,
            identity,
            backend,
        })
    }

    pub fn check(&self) -> Result<()> {
        ensure!(
            Self::identity(&self.worker, self.backend)? == self.identity,
            "translator changed during the build"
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
        let hybrid = Toolchain::using(Some(dir.path()), Backend::Hybrid)?;
        assert_ne!(tool.identity.graphics, hybrid.identity.graphics);
        assert_ne!(tool.identity.compute, hybrid.identity.compute);
        hybrid.check()?;
        assert_eq!(tool.identity.graphics, tool.identity.compute);
        tool.check()?;
        std::fs::write(&path, "changed")?;
        assert!(tool.check().is_err());
        assert!(hybrid.check().is_err());
        Ok(())
    }

    #[test]
    fn explicit_folder_overrides_the_executable_directory() -> Result<()> {
        let custom = Path::new("tools with spaces");
        assert_eq!(directory(Some(custom))?, custom);
        assert_eq!(
            directory(None)?,
            std::env::current_exe()?
                .parent()
                .context("missing parent")?
        );
        Ok(())
    }
}
