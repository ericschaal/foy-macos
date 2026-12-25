//! A profile can select known fixtures. No shader code, paths or case labels
//! from the report are used to construct the workload.
use super::*;
use std::collections::BTreeSet;

#[derive(Deserialize)]
struct Report {
    version: u32,
    capture_sha256: Digest,
    graphics: Vec<scene::Function>,
}

#[derive(Serialize)]
pub(super) struct Selection {
    capture_sha256: Digest,
    profile_sha256: Digest,
    matched: BTreeMap<String, f64>,
}

pub(super) fn narrow(
    path: &Path,
    shaders: &BTreeMap<String, bundle::Shader>,
    cases: &mut Vec<Case>,
) -> Result<Selection> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= 64 * 1024 * 1024,
        "invalid scene profile"
    );
    let bytes = fs::read(path)?;
    let report: Report = serde_json::from_slice(&bytes)?;
    ensure!(report.version == 1, "unsupported scene profile");
    let mut active = BTreeMap::new();
    for row in &report.graphics {
        let Some(hash) = row.msl_sha256 else { continue };
        ensure!(
            row.stage != Stage::Compute
                && row.stage.metal_entry(hash) == row.symbol
                && (0.0..=100.0).contains(&row.cost_pct),
            "invalid profiled function {}",
            row.symbol
        );
        let prior = active.insert(row.symbol.as_str(), (hash, row.cost_pct));
        ensure!(
            prior.is_none(),
            "duplicate profiled function {}",
            row.symbol
        );
    }
    ensure!(
        !active.is_empty(),
        "no verified graphics sources. Run profile with --bundle on a trace retaining packed Metal source"
    );
    let mut matched = BTreeMap::new();
    let mut costs = BTreeMap::new();
    let jobs = cases.iter().flat_map(Case::jobs).map(|(id, _)| id);
    for id in jobs.collect::<BTreeSet<_>>() {
        let shader = &shaders[id];
        // A job can have several stimuli and both translators can emit identical source.
        let hashes = [&shader.rust, &shader.cpp].map(|s| Digest::of(s.as_bytes()));
        for hash in BTreeSet::from(hashes) {
            let symbol = shader.job.stage.metal_entry(hash);
            if let Some(&(found, cost)) = active.get(symbol.as_str())
                && found == hash
            {
                matched.insert(symbol, cost);
                *costs.entry(id).or_insert(0f64) += cost;
            }
        }
    }
    let cost = |case: &Case| case.jobs().filter_map(|(id, _)| costs.get(id)).sum::<f64>();
    cases.retain(|c| c.jobs().any(|(id, _)| costs.contains_key(id)));
    ensure!(
        !cases.is_empty(),
        "profile has no verified source match for the selected cases"
    );
    cases.sort_by(|a, b| cost(b).total_cmp(&cost(a)));
    Ok(Selection {
        capture_sha256: report.capture_sha256,
        profile_sha256: Digest::of(&bytes),
        matched,
    })
}

#[test]
fn selects_by_source_not_by_untrusted_case_names() -> Result<()> {
    let row = |stage: Stage, msl: &str, cost| {
        let hash = Digest::of(msl.as_bytes());
        json!({"symbol":stage.metal_entry(hash), "stage":stage, "cost_pct":cost,
            "msl_sha256":hash, "invocations":1,"pipelines":1,"replay":[{"cases":["unrelated"]}]})
    };
    let path = tempfile::NamedTempFile::new()?;
    let write = |rows| {
        fs::write(
            path.path(),
            json!({
                "version":1,"capture_sha256":Digest::of(b"trace"),"graphics":rows
            })
            .to_string(),
        )
    };
    let mut cases: Vec<_> = islands::cases().into_iter().take(3).collect();
    let make = |case: &Case, name: &str, cpp: &str| -> Result<_> {
        let (id, stage) = case.jobs().next().context("missing stage")?;
        Ok((
            id.to_owned(),
            bundle::Shader {
                job: Job {
                    stage,
                    bytecode: Digest::of(name.as_bytes()),
                    moves: vec![],
                    samplers: vec![],
                    instances: vec![],
                },
                code: vec![],
                rust: name.into(),
                cpp: cpp.into(),
            },
        ))
    };
    let vertex = Case {
        pipeline: Pipeline::Vertex("vertex"),
        ..cases[0]
    };
    let linked = Case {
        id: "linked",
        pipeline: Pipeline::Linked {
            vertex: "vertex",
            fragment: cases[0].jobs().next().context("missing fragment")?.0,
        },
        ..cases[0]
    };
    let shaders = [
        make(&cases[0], "blur", "blur")?,
        make(&cases[1], "ambient", "old")?,
        make(&vertex, "position", "position")?,
    ]
    .into();
    let blur = row(Stage::Fragment, "blur", 2);
    let ambient = row(Stage::Fragment, "ambient", 3);
    let position = row(Stage::Vertex, "position", 2);
    let mut both = vec![cases[0], cases[1], linked];
    write(json!([blur, ambient, position]))?;
    narrow(path.path(), &shaders, &mut both)?;
    assert_eq!(both[0].id, linked.id);
    write(json!([position]))?;
    narrow(path.path(), &shaders, &mut both)?;
    assert_eq!(both.len(), 1);
    assert_eq!(both[0].id, linked.id);
    write(json!([blur, ambient]))?;
    let selected = narrow(path.path(), &shaders, &mut cases)?;
    assert_eq!(selected.matched.len(), 2);
    assert_eq!(cases.len(), 3);
    assert_eq!(cases[2].id, "Cube blur");
    let mut unverified = blur.clone();
    unverified["msl_sha256"] = Value::Null;
    write(json!([unverified]))?;
    let error = narrow(path.path(), &shaders, &mut cases)
        .err()
        .context("accepted a label alone")?;
    assert!(error.to_string().contains("--bundle"));
    let mut wrong_stage = blur.clone();
    wrong_stage["stage"] = json!("vertex");
    write(json!([wrong_stage]))?;
    assert!(narrow(path.path(), &shaders, &mut cases).is_err());
    write(json!([blur, blur]))?;
    assert!(narrow(path.path(), &shaders, &mut cases).is_err());
    write(json!([row(Stage::Fragment, "unknown", 80)]))?;
    assert!(narrow(path.path(), &shaders, &mut cases).is_err());
    Ok(())
}
