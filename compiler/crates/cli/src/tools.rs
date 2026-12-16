//! Resolve explicitly built native translators. Do not search the game or PATH.
use std::{
    fs::File,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use unity_shader_plan::{Digest, Tools};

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

impl Toolchain {
    pub fn load(folder: Option<&Path>) -> Result<Self> {
        let root = folder.map_or_else(|| workspace().join("bin"), Path::to_path_buf);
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
