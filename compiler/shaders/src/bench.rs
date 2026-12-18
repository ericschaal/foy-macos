//! Freeze the workload at the baseline's successes so coverage changes cannot skew timing.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    hint::black_box,
    path::Path,
    time::Instant,
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use unity_shader_plan::Digest;

#[derive(Deserialize)]
struct Run {
    version: u32,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    status: String,
    dxbc: Option<Digest>,
    metal: Option<Digest>,
}

pub fn run(dir: &Path) -> Result<()> {
    let baseline: Run = serde_json::from_slice(&fs::read(dir.join("cases.json"))?)?;
    ensure!(baseline.version == 1, "unsupported cases version");
    let mut inputs = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut gained = Vec::new();
    let (mut changed, mut size) = (0, 0);
    for case in baseline
        .cases
        .into_iter()
        .filter(|c| matches!(c.status.as_str(), "translated" | "unsupported"))
    {
        let id = case.id;
        ensure!(!id.contains('/') && !id.is_empty(), "invalid case id");
        let hash = case.dxbc.context("missing DXBC digest")?;
        if !seen.insert(hash) {
            continue;
        }
        let path = dir.join(format!("{id}.dxbc"));
        let bytes = crate::cases::verified_input(&path, hash)?;
        if case.status == "unsupported" {
            if hlslcc::translate(&bytes).is_ok() {
                gained.push(id);
            }
            continue;
        }
        let metal = case.metal.context("missing Metal digest")?;
        let result = hlslcc::translate(&bytes).with_context(|| format!("regression in {id}"))?;
        changed += usize::from(Digest::of(result.msl.as_bytes()) != metal);
        size += result.msl.len();
        inputs.insert(hash, bytes);
    }
    let count = inputs.len();
    println!(
        "{count}/{} distinct DXBC translated in the baseline, {} newly supported",
        seen.len(),
        gained.len()
    );
    for id in gained {
        println!("Newly supported {id}");
    }
    ensure!(count > 0, "no translated cases");
    let mut times = [0.; 11];
    for elapsed in &mut times {
        let start = Instant::now();
        for bytes in inputs.values() {
            black_box(hlslcc::translate(black_box(bytes))?);
        }
        *elapsed = start.elapsed().as_secs_f64();
    }
    times.sort_by(f64::total_cmp);
    let median = times[times.len() / 2];
    println!("{count} distinct DXBC, {size} MSL bytes, {changed} changed outputs");
    println!(
        "Median of {} single-threaded runs: {:.3} ms, {:.0} stages/s",
        times.len(),
        median * 1000.,
        count as f64 / median
    );
    Ok(())
}

#[test]
fn rejects_changed_input_before_timing() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let row = serde_json::json!({"id":"probe","status":"translated","dxbc":Digest::of(b"original"),"metal":Digest::of(b"msl")});
    fs::write(
        dir.path().join("cases.json"),
        serde_json::json!({"version":1,"cases":[row]}).to_string(),
    )?;
    fs::write(dir.path().join("probe.dxbc"), b"modified")?;
    let error = run(dir.path()).err().context("accepted changed DXBC")?;
    assert!(error.to_string().contains("saved input changed"));
    Ok(())
}
