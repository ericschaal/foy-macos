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
    pub graphics: PathBuf,
    pub compute: PathBuf,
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

pub fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../.build/unity-mac")
}

pub fn directory(folder: Option<&Path>) -> PathBuf {
    folder.map_or_else(|| workspace().join("bin"), Path::to_path_buf)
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
        let root = directory(folder);
        let graphics = root.join("h2m");
        let compute = root.join("dxbc2msl");
        let identity = Tools {
            graphics: hash(&graphics)?,
            compute: hash(&compute)?,
        };
        Ok(Self {
            graphics: graphics.canonicalize()?,
            compute: compute.canonicalize()?,
            identity,
        })
    }

    pub fn check(&self) -> Result<()> {
        ensure!(
            hash(&self.graphics)? == self.identity.graphics
                && hash(&self.compute)? == self.identity.compute,
            "native translators changed during the build"
        );
        Ok(())
    }
}
