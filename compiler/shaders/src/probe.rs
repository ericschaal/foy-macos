//! Native Metal readback is the correctness gate for every measured pair.
use super::*;
use serde_json::{Value, json};
use std::io::{BufWriter, Read, Seek, Write};
use std::process::Output;
use std::time::Duration;

mod timing;
pub use timing::{Measurement, timed};

pub fn path() -> Result<PathBuf> {
    #[cfg(test)]
    if let Some(probe) = std::env::var_os("SHADER_READBACK") {
        return Ok(probe.into());
    }
    Ok(std::env::current_exe()?.with_file_name("shader_readback"))
}

fn execute(command: &mut Command) -> Result<Output> {
    let stdout = tempfile::tempfile()?;
    let stderr = tempfile::tempfile()?;
    command
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?);
    let status = unity_mac::run_bounded(command, Duration::from_secs(120))?;
    let bytes = |mut file: fs::File| -> Result<_> {
        ensure!(
            file.metadata()?.len() <= 4 * 1024 * 1024,
            "oversized probe output"
        );
        file.rewind()?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)?;
        Ok(buf)
    };
    Ok(Output {
        status,
        stdout: bytes(stdout)?,
        stderr: bytes(stderr)?,
    })
}

fn fixture(data: &Value) -> Result<tempfile::NamedTempFile> {
    let file = tempfile::NamedTempFile::new()?;
    let mut buffer = BufWriter::new(file.as_file());
    serde_json::to_writer(&mut buffer, data)?;
    buffer.flush()?;
    drop(buffer);
    Ok(file)
}

pub fn verify(id: &str, data: &Value) -> Result<()> {
    let test = fixture(data)?;
    let mut command = Command::new(path()?);
    command.arg(test.path());
    verify_instrumented(id, &mut command, true)?;
    // Shader instrumentation can change fast-math reassociation in either stage.
    if data["fastVertexMath"] == true || data["fastFragmentMath"] == true {
        verify_instrumented(id, &mut command, false)?;
    }
    Ok(())
}

pub fn verify_instrumented(id: &str, command: &mut Command, instrument: bool) -> Result<()> {
    command
        .env("MTL_DEBUG_LAYER", "1")
        .env("MTL_SHADER_VALIDATION", if instrument { "1" } else { "0" })
        .env("MTL_SHADER_VALIDATION_REPORT_TO_STDERR", "1")
        .env("MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING", "1")
        .env("MTL_CAPTURE_ENABLED", "0");
    let output = execute(command).with_context(|| format!("running Metal probe for {id}"))?;
    let log = String::from_utf8_lossy(&output.stderr);
    // Shader validation can double the FFT's 24 KiB of threadgroup storage.
    // Retry only that specific capacity failure, keeping API validation and the oracle.
    if instrument && output.status.code() == Some(4) {
        eprintln!("{id} exceeds the device limit with instrumentation\n{log}");
        return verify_instrumented(id, command, false);
    }
    ensure!(output.status.success(), "{id}: {}\n{log}", output.status);
    let messages = log.to_lowercase();
    ensure!(
        messages.contains("metal api validation enabled")
            && messages.contains("metal gpu validation enabled") == instrument,
        "{id}: unexpected Metal validation state\n{log}"
    );
    for issue in [
        "invalid metal usage",
        "shader validation error",
        "errors validation",
    ] {
        ensure!(!messages.contains(issue), "{id}: {log}");
    }
    let note = if instrument {
        ""
    } else {
        " (API validation only)"
    };
    println!("{id} readback passed{note}");
    Ok(())
}
