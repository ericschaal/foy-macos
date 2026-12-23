//! Identify only the compilers a build can invoke. Never search the game or PATH.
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
    /// Rust graphics and compute with the C++ worker for byte-address buffers.
    Hybrid,
    /// Translate every stage in Rust. Never load the C++ worker.
    Rust,
}

impl Backend {
    pub(crate) fn uses_rust(self) -> bool {
        matches!(self, Self::Rust | Self::Hybrid)
    }
}

pub struct Toolchain {
    worker: Option<PathBuf>,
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

    pub fn worker(&self) -> Result<&Path> {
        self.worker
            .as_deref()
            .context("Rust-only build has no C++ worker")
    }

    fn identity(worker: Option<&Path>, backend: Backend) -> Result<Tools> {
        let native = || hash(worker.context("missing C++ worker")?);
        let digest = match backend {
            Backend::Cpp => native()?,
            Backend::Hybrid => {
                Digest::of_record(&("hybrid", hash(&std::env::current_exe()?)?, native()?))?
            }
            Backend::Rust => Digest::of_record(&("rust", hash(&std::env::current_exe()?)?))?,
        };
        Ok(Tools {
            graphics: digest,
            compute: digest,
        })
    }

    pub(crate) fn using(folder: Option<&Path>, backend: Backend) -> Result<Self> {
        let worker = (backend != Backend::Rust)
            .then(|| directory(folder).map(|p| p.join("unity-hlslcc")))
            .transpose()?;
        let identity = Self::identity(worker.as_deref(), backend)?;
        Ok(Self {
            worker: worker.map(|p| p.canonicalize()).transpose()?,
            identity,
            backend,
        })
    }

    pub fn check(&self) -> Result<()> {
        ensure!(
            Self::identity(self.worker.as_deref(), self.backend)? == self.identity,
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
        let rust = Toolchain::using(Some(dir.path()), Backend::Rust)?;
        assert!(rust.worker().is_err());
        std::fs::write(&path, "first")?;
        let tool = Toolchain::load(Some(dir.path()))?;
        let hybrid = Toolchain::using(Some(dir.path()), Backend::Hybrid)?;
        assert_ne!(rust.identity, hybrid.identity);
        assert_ne!(rust.identity, tool.identity);
        assert_ne!(tool.identity.graphics, hybrid.identity.graphics);
        assert_ne!(tool.identity.compute, hybrid.identity.compute);
        hybrid.check()?;
        assert_eq!(tool.identity.graphics, tool.identity.compute);
        tool.check()?;
        std::fs::write(&path, "changed")?;
        assert!(tool.check().is_err());
        assert!(hybrid.check().is_err());
        rust.check()?;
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
