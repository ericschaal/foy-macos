//! HLSLcc runs in a separate process. Keep source and reflection from one
//! invocation together and drain diagnostics without blocking on pipe capacity.
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::{self, File},
    io::{Read, Seek, Write},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use tempfile::{TempDir, tempfile_in};
use unity_shader_plan::{GRAPHICS_FLAGS, Job, Product, Reflection, Relocation, Stage};
use wait_timeout::ChildExt;

use crate::tools::Toolchain;

const MAX_RESULT: u64 = 32 * 1024 * 1024;
const BUDGET: Duration = Duration::from_secs(60);

fn run(mut command: Command, work: &Path) -> Result<Vec<u8>> {
    let mut output = tempfile_in(work)?;
    let mut errors = tempfile_in(work)?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(errors.try_clone()?)
        .spawn()
        .with_context(|| format!("start {:?}", command.get_program()))?;
    let status = match child.wait_timeout(BUDGET) {
        Ok(Some(status)) => status,
        short => {
            let _ = child.kill();
            child.wait()?;
            short?;
            bail!(
                "native compiler timed out after {} seconds",
                BUDGET.as_secs()
            )
        }
    };
    if !status.success() {
        errors.rewind()?;
        let mut detail = Vec::new();
        errors.take(4096).read_to_end(&mut detail)?;
        bail!(
            "translator exited with {status}: {}",
            String::from_utf8_lossy(&detail).trim()
        );
    }
    output.rewind()?;
    ensure!(
        output.metadata()?.len() <= MAX_RESULT,
        "oversized compiler output"
    );
    let mut bytes = Vec::new();
    output.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn graphics(bytes: &[u8]) -> Result<Product> {
    let mut lines = bytes.splitn(2, |&b| b == b'\n');
    let header = lines.next().context("missing graphics reflection")?;
    let source = lines.next().context("missing graphics program")?;
    Ok(Product {
        msl: std::str::from_utf8(source)?.to_owned(),
        reflection: Reflection::Graphics(
            serde_json::from_slice(header).context("graphics reflection")?,
        ),
    })
}

fn bounded(path: &Path) -> Result<Vec<u8>> {
    ensure!(
        fs::metadata(path)?.len() <= MAX_RESULT,
        "oversized compiler record"
    );
    Ok(fs::read(path)?)
}

pub fn translate(tool: &Toolchain, work: &Path, job: &Job, code: &[u8]) -> Result<Product> {
    let folder = TempDir::new_in(work)?;
    let input = folder.path().join("input.dxbc");
    File::create_new(&input)?.write_all(code)?;
    match job.stage {
        Stage::Compute => {
            let metal = folder.path().join("output.metal");
            let bindings = folder.path().join("bindings.json");
            let mut command = Command::new(&tool.compute);
            command.arg(input).arg(&metal).arg(&bindings);
            run(command, folder.path())?;
            Ok(Product {
                msl: String::from_utf8(bounded(&metal)?)?,
                reflection: Reflection::Compute(
                    serde_json::from_slice(&bounded(&bindings)?).context("compute reflection")?,
                ),
            })
        }
        Stage::Fragment | Stage::Vertex => {
            let mut command = Command::new(&tool.graphics);
            command.arg(input).args([GRAPHICS_FLAGS, "--bindings"]);
            for Relocation(cb, register, lane, target) in &job.moves {
                command.arg(format!("{cb}:{register}:{lane}:{target}"));
            }
            graphics(&run(command, folder.path())?)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_truncated_reflection() {
        assert!(graphics(br#"{"bindings":[], "point_size":false}"#).is_err());
        assert!(graphics(b"{}\nvoid xlatMtlMain() {}").is_err());
    }
}
