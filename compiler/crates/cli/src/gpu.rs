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
use unity_serialized::Request;
use unity_shader_plan::{Digest, Stage};

use crate::tools;

pub struct Check {
    tools: PathBuf,
    work: TempDir,
    programs: BTreeMap<Digest, Stage>,
}

#[derive(Deserialize)]
struct LinkReport {
    job: usize,
    name: String,
    requests_sha256: Digest,
    error: String,
}

fn validate_links(names: &[&str], digest: Digest, reports: impl BufRead) -> Result<()> {
    let mut seen = vec![false; names.len()];
    for line in reports.lines() {
        let row: LinkReport =
            serde_json::from_str(&line?).context("invalid Metal linker output")?;
        ensure!(
            row.requests_sha256 == digest && names.get(row.job) == Some(&row.name.as_str()),
            "Metal linker returned a stale or unknown job"
        );
        ensure!(
            !seen[row.job],
            "duplicate Metal pipeline result {}",
            row.job
        );
        ensure!(
            row.error.is_empty(),
            "pipeline {} in {}: {}",
            row.job,
            row.name,
            row.error
        );
        seen[row.job] = true;
    }
    ensure!(seen.iter().all(|ok| *ok), "incomplete Metal link report");
    Ok(())
}

fn run_checker<T>(
    tool: &Path,
    work: &Path,
    validate: impl FnOnce(BufReader<File>) -> Result<T>,
) -> Result<T> {
    let mut reports = tempfile::tempfile_in(work)?;
    let mut command = Command::new(tool);
    command.current_dir(work).stdout(reports.try_clone()?);
    let status = tools::run(&mut command, Duration::from_secs(30 * 60))?;
    ensure!(
        status.code() != Some(2),
        "Metal device or checker input unavailable"
    );
    reports.rewind()?;
    let checked = validate(BufReader::new(reports))
        .with_context(|| format!("{} returned {status}", tool.display()))?;
    ensure!(status.success(), "Metal checker exited with {status}");
    Ok(checked)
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
        let tools = tools::directory(folder)?
            .canonicalize()
            .context("open native tool directory")?;
        for tool in ["check", "check-links"] {
            ensure!(
                tools.join(tool).is_file(),
                "missing {tool} in {} (run make tools or pass --tools)",
                tools.display()
            );
        }
        let work = tempfile::Builder::new().prefix("unity-metal-").tempdir()?;
        fs::create_dir(work.path().join("msl"))?;
        Ok(Self {
            tools,
            work,
            programs: BTreeMap::new(),
        })
    }

    pub fn include(&mut self, stage: Stage, digest: Digest, source: &[u8]) -> Result<()> {
        match self.programs.entry(digest) {
            Entry::Occupied(entry) => {
                ensure!(*entry.get() == stage, "conflicting stages for {digest}")
            }
            Entry::Vacant(entry) => {
                fs::write(
                    self.work.path().join("msl").join(format!("{digest}.metal")),
                    source,
                )?;
                entry.insert(stage);
            }
        }
        Ok(())
    }

    pub fn run(self, requests: &[Request<'_>]) -> Result<usize> {
        let path = self.work.path().join("msl");
        serde_json::to_writer(File::create_new(path.join("sources.json"))?, &self.programs)?;
        let checked = run_checker(&self.tools.join("check"), &path, |reports| {
            validate_reports(self.programs, reports)
        })?;
        if !requests.is_empty() {
            let names = requests.iter().map(|r| r.0).collect::<Vec<_>>();
            let bytes = serde_json::to_vec(requests)?;
            let digest = Digest::of(&bytes);
            fs::write(self.work.path().join("link-requests.json"), bytes)?;
            run_checker(
                &self.tools.join("check-links"),
                self.work.path(),
                |reports| validate_links(&names, digest, reports),
            )?;
        }
        Ok(checked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn link_results_are_bound_to_the_exact_batch() -> Result<()> {
        let key = Digest::of(b"batch");
        let row = |job, hash| {
            format!(
                "{}\n",
                serde_json::json!({"job":job,"name":"shader","requests_sha256":hash,"error":""})
            )
        };
        let names = ["shader", "shader"];
        let a = row(0, key);
        let b = row(1, key);
        validate_links(&names, key, format!("{b}{a}").as_bytes())?;
        for bad in [
            a.repeat(2),
            b.clone(),
            format!("{a}{}", row(2, key)),
            format!("{a}{}", row(1, Digest::of(b"stale"))),
        ] {
            assert!(validate_links(&names, key, bad.as_bytes()).is_err());
        }
        Ok(())
    }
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
