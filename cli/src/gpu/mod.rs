//! Exercise the shipped compute kernels on the current GPU. Unity and Steam
//! are never started. Temporary MSL files come directly from the signed app.
mod report;

#[cfg(test)]
mod tests;

use std::{
    io::{BufReader, Seek},
    path::Path,
    process::Command,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use serde::de::DeserializeOwned;
use serde_json::Value;
use unity_packager::run_bounded;
use unity_serialized::audit;

fn probe<T: DeserializeOwned>(tools: &Path, name: &str, folder: &Path) -> Result<T> {
    // The per-pipeline report can exceed a pipe's capacity. Use a private
    // temporary file so the child can always finish before we parse stdout.
    let binary = tools.join(name);
    ensure!(
        binary.symlink_metadata()?.is_file(),
        "missing native probe {name}"
    );
    let mut report = tempfile::tempfile_in(folder)?;
    let status = run_bounded(
        Command::new(binary).arg(folder).stdout(report.try_clone()?),
        Duration::from_secs(30 * 60),
    )?;
    ensure!(
        status.code() != Some(2),
        "{name}: Metal device or probe input unavailable"
    );
    ensure!(status.success(), "{name} failed ({status})");
    report.rewind()?;
    serde_json::from_reader(BufReader::new(report))
        .with_context(|| format!("invalid {name} report"))
}

pub fn verify(data: &Path, tools: &Path, gpu_instancer: bool, crest: bool) -> Result<Value> {
    let scratch = tempfile::tempdir()?;
    let game = scratch.path().join("compute");
    let programs = audit::extract(data, &game)?;
    eprintln!(
        "Checking {} game and {} Unity compute pipelines on Metal",
        programs.game.len(),
        programs.engine.len()
    );
    let pipelines = probe(tools, "metal_audit", &game).context("game compute pipelines")?;
    let engine =
        probe(tools, "metal_audit", &game.join("engine")).context("Unity compute pipelines")?;
    if gpu_instancer {
        eprintln!("Testing GPU Instancer dispatch");
    }
    if crest {
        eprintln!("Testing Crest displacement and FFT kernels");
    }
    report::Reports {
        pipelines,
        engine,
        dispatch: gpu_instancer
            .then(|| probe(tools, "dispatch", &game))
            .transpose()?,
        crest: crest.then(|| probe(tools, "crest", &game)).transpose()?,
        fft: crest.then(|| probe(tools, "fft", &game)).transpose()?,
    }
    .validate(&programs, gpu_instancer, crest)
}
