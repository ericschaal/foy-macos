use std::{path::Path, process::Command};
use anyhow::Result;

use crate::run;

/// Sign nested code explicitly, from the inside out.
pub fn sign(path: &Path) -> Result<()> {
    run(Command::new("/usr/bin/codesign")
        .args(["--force", "--timestamp=none", "--sign", "-"])
        .arg(path))
}

pub fn verify_signature(app: &Path) -> Result<()> {
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(app))
}
