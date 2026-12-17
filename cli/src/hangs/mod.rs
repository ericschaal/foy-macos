//! Summarize an existing watchdog report. All raw paths, sample labels,
//! thread identifiers and addresses stay local to the parser.

mod graph;
mod managed;
mod native;
#[cfg(test)]
mod tests;
mod view;

pub use view::describe;

use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, ensure};
use regex::Regex;
use rustix::fs::{Mode, OFlags, open};
use serde_json::{Value, json};

use crate::profile::Profile;

struct SymbolSources<'a> {
    root: &'a Path,
    profile: &'a Profile,
    cache: &'a Path,
}

const MAX_BYTES: usize = 16 * 1024 * 1024;

fn regular(path: &Path) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(open(path, flags, Mode::empty())?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    Ok(file)
}

fn latest(folder: &Path) -> Option<PathBuf> {
    if !folder.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    fs::read_dir(folder)
        .ok()?
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let name = path.file_name()?.to_str()?;
            if !name.starts_with("Hang-") || !name.ends_with(".sample.txt") {
                return None;
            }
            let info = path.symlink_metadata().ok()?;
            info.is_file().then_some((info.modified().ok()?, path))
        })
        .max()
        .map(|(_, path)| path)
}

struct Reading {
    elapsed: u64,
    delay: u64,
    cpu: u64,
    mib: u64,
}

fn window(points: &[Reading]) -> Value {
    if points.len() < 2
        || points
            .windows(2)
            .any(|p| p[1].elapsed - p[0].elapsed > 3000 || p[1].cpu < p[0].cpu)
    {
        return Value::Null;
    }
    let first = &points[0];
    let last = &points[points.len() - 1];
    let duration = last.elapsed - first.elapsed;
    let cpu = 100.0 * (last.cpu - first.cpu) as f64 / duration as f64;
    json!({"duration_ms":duration,"cpu_percent":(cpu*100.0).round_ties_even()/100.0})
}

fn history(rows: &[Reading]) -> Value {
    // A fixed elapsed-minus-delay means no heartbeat advanced. Neither
    // comparison window may cross suspension or a CPU counter reset.
    let mut start = rows.len().saturating_sub(1);
    while start > 0 {
        let r = &rows[start];
        let p = &rows[start - 1];
        if r.elapsed - p.elapsed > 3000
            || i128::from(r.elapsed) - i128::from(r.delay)
                != i128::from(p.elapsed) - i128::from(p.delay)
        {
            break;
        }
        start -= 1;
    }
    let before = start.saturating_sub(rows.len() - start);
    json!({
        "readings":rows.len(),
        "main_delay_ms":rows.last().map(|r|r.delay),
        "physical_footprint_mib":rows.last().map(|r|r.mib),
        "recent_peak_mib":rows.iter().map(|r|r.mib).max(),
        "stall":window(&rows[start..]),
        "preceding":window(&rows[before..start]),
    })
}

fn parse(sources: &SymbolSources<'_>, text: &str, limited: bool) -> Result<Value> {
    let header = Regex::new(concat!(
        r"\AUnityPort local hang report v1\nUTC [0-9]{8}-[0-9]{6}, game PID ([1-9][0-9]{0,9}), ",
        r"threshold ([1-9][0-9]{0,9}) ms\n",
        r"Elapsed ms, main queue delay ms, cumulative process CPU ms, physical footprint MiB\n"
    ))?;
    let header = header
        .captures(text)
        .context("Expected a UnityPort local hang report v1")?;
    let mut sample = &text[header[0].len()..];
    let row = Regex::new(r"\A([0-9]{1,20}), ([0-9]{1,20}), ([0-9]{1,20}), ([0-9]{1,20})\n")?;
    let mut readings = Vec::<Reading>::new();
    while let Some(c) = row.captures(sample) {
        let field = |n: usize| {
            c[n].parse::<u64>()
                .map_err(|_| anyhow!("Invalid hang report history"))
        };
        let elapsed = field(1)?;
        ensure!(
            readings.len() < 30 && readings.last().is_none_or(|p| p.elapsed < elapsed),
            "Invalid hang report history"
        );
        readings.push(Reading {
            elapsed,
            delay: field(2)?,
            cpu: field(3)?,
            mib: field(4)?,
        });
        sample = &sample[c[0].len()..];
    }
    let mut report = history(&readings);
    report["threshold_ms"] = json!(header[2].parse::<u64>()?);
    let status = Regex::new(r"(?m)^UnityPort sample exit status (-?[0-9]{1,10})\n?\z")?
        .captures(sample)
        .and_then(|c| c[1].parse::<i64>().ok());
    let (intro, trace) = sample.split_once("\nCall graph:\n").unwrap_or((sample, ""));
    let (graph, images) = trace
        .split_once("\nBinary Images:\n")
        .unwrap_or((trace, ""));
    let graph = graph
        .split_once("\nTotal number in stack")
        .map_or(graph, |(g, _)| g);
    let wrong = Regex::new(r"(?m)^(?:Sampling process |Analysis of sampling [^\n]+ \(pid |Process: +[^\n]+ \[)([0-9]+)\b")?
        .captures_iter(intro).any(|m| m[1]!=header[1]);
    let index = if sample.contains("\nUnityPort managed invalidated\n") {
        "UnityPort managed invalidated\n"
    } else {
        intro
    };
    let mut data = if wrong {
        graph::summary(sources, "", "", "")?
    } else {
        graph::summary(sources, graph, images, index)?
    };
    let reason = if limited {
        "size_limit"
    } else if wrong {
        "pid_mismatch"
    } else if status.is_none() {
        "missing_footer"
    } else if status != Some(0) {
        "sampler_failed"
    } else if data["threads"] == 0
        || !intro.contains("Sampling completed")
        || !Regex::new(r"(?m)^ *0x[0-9a-fA-F]+ +- +0x")?.is_match(images)
    {
        "incomplete_sample"
    } else {
        "complete"
    };
    data["complete"] = json!(reason == "complete");
    data["status"] = json!(reason);
    data["exit_status"] = json!(status);
    report["sample"] = data;
    Ok(report)
}

pub fn summarize(
    root: &Path,
    file: Option<&Path>,
    profile: &Profile,
    cache: &Path,
) -> Result<Value> {
    let path = match file {
        Some(file) => file.to_path_buf(),
        None => {
            let folder = profile.player()?.log_directory();
            std::env::home_dir()
                .and_then(|home| latest(&home.join("Library/Logs").join(folder)))
                .context("No local hang report found for this title")?
        }
    };
    let mut bytes = Vec::new();
    regular(&path)
        .and_then(|f| f.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes))
        .map_err(|_| anyhow!("Cannot read the local hang report"))?;
    let limited = bytes.len() > MAX_BYTES;
    bytes.truncate(MAX_BYTES);
    let sources = SymbolSources {
        root,
        profile,
        cache: &std::path::absolute(cache)?,
    };
    parse(&sources, &String::from_utf8_lossy(&bytes), limited)
}
