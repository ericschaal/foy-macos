//! Validate the exact packed programs with the native Metal device checker.
//! No application bundle, editor, game runtime or persistent sources are needed.
use std::{
    collections::{BTreeMap, btree_map::Entry},
    fs::{self, File},
    io::{BufRead, BufReader, Seek},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use tempfile::TempDir;
use unity_shader_plan::{Digest, Stage};

use crate::tools;

pub struct Check {
    executable: PathBuf,
    work: TempDir,
    programs: BTreeMap<Digest, Stage>,
}

#[derive(Deserialize)]
struct Report {
    sha256: Digest,
    error: String,
}

fn validate_reports(mut expected: BTreeMap<Digest, Stage>, reports: impl BufRead) -> Result<usize> {
    let count = expected.len();
    ensure!(count > 0, "no Metal sources to check");
    for line in reports.lines() {
        let report: Report =
            serde_json::from_str(&line?).context("invalid Metal checker output")?;
        let key = report.sha256;
        let stage = expected
            .remove(&key)
            .with_context(|| format!("unknown or repeated Metal result {key}"))?;
        ensure!(
            report.error.is_empty(),
            "Metal {stage:?} {key}: {}",
            report.error
        );
    }
    ensure!(
        expected.is_empty(),
        "{} of {count} Metal results missing",
        expected.len()
    );
    Ok(count)
}

impl Check {
    pub fn new(folder: Option<&Path>) -> Result<Self> {
        let checker = tools::directory(folder).join("check");
        let executable = checker.canonicalize().with_context(|| {
            format!(
                "open {} (build the check target or pass --tools)",
                checker.display()
            )
        })?;
        Ok(Self {
            executable,
            work: tempfile::Builder::new().prefix("unity-metal-").tempdir()?,
            programs: BTreeMap::new(),
        })
    }

    pub fn include(&mut self, stage: Stage, digest: Digest, source: &[u8]) -> Result<()> {
        match self.programs.entry(digest) {
            Entry::Occupied(entry) => {
                ensure!(*entry.get() == stage, "conflicting stages for {digest}")
            }
            Entry::Vacant(entry) => {
                fs::write(self.work.path().join(format!("{digest}.metal")), source)?;
                entry.insert(stage);
            }
        }
        Ok(())
    }

    pub fn run(self) -> Result<usize> {
        let path = self.work.path();
        serde_json::to_writer(File::create_new(path.join("sources.json"))?, &self.programs)?;
        let mut reports = tempfile::tempfile_in(path)?;
        let mut command = Command::new(self.executable);
        command.current_dir(path).stdout(reports.try_clone()?);
        let status = tools::run(&mut command, Duration::from_secs(30 * 60))?;
        ensure!(
            status.code() != Some(2),
            "Metal device or checker input unavailable"
        );
        reports.rewind()?;
        let checked = validate_reports(self.programs, BufReader::new(reports))
            .with_context(|| format!("Metal validation ended with {status}"))?;
        ensure!(status.success(), "Metal checker exited with {status}");
        Ok(checked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_exactly_one_success_per_source() -> Result<()> {
        let digest = Digest::of(b"test");
        let programs = BTreeMap::from([(digest, Stage::Vertex)]);
        let row = |hash, error| format!("{}\n", serde_json::json!({"sha256":hash,"error":error}));
        let success = row(digest, "");
        assert_eq!(validate_reports(programs.clone(), success.as_bytes())?, 1);
        for bad in [
            String::new(),
            success.repeat(2),
            row(digest, "compile failed"),
            row(Digest::of(b"other"), ""),
        ] {
            assert!(validate_reports(programs.clone(), bad.as_bytes()).is_err());
        }
        Ok(())
    }
}
