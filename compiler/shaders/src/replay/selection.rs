//! A profile can select known fixtures. No shader code, paths or case labels
//! from the report are used to construct the workload.
use super::*;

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
    let mut matched = BTreeMap::new();
    let mut costs = BTreeMap::new();
    let mut symbols = std::collections::BTreeSet::new();
    for row in report.graphics {
        let Some(hash) = row.msl_sha256 else { continue };
        ensure!(
            row.stage.metal_entry(hash) == row.symbol
                && symbols.insert(row.symbol.clone())
                && (0.0..=100.0).contains(&row.cost_pct),
            "invalid profiled function {}",
            row.symbol
        );
        if row.stage != Stage::Fragment {
            continue;
        }
        for (id, shader) in shaders {
            if [&shader.rust, &shader.cpp]
                .iter()
                .any(|s| Digest::of(s.as_bytes()) == hash)
                && cases.iter().any(|c| c.fragment == id)
            {
                matched.insert(row.symbol.clone(), row.cost_pct);
                *costs.entry(id.as_str()).or_insert(0f64) += row.cost_pct;
            }
        }
    }
    cases.retain(|c| costs.contains_key(c.fragment));
    ensure!(
        !cases.is_empty(),
        "profile has no verified source match for the selected cases"
    );
    cases.sort_by(|a, b| costs[b.fragment].total_cmp(&costs[a.fragment]));
    Ok(Selection {
        capture_sha256: report.capture_sha256,
        profile_sha256: Digest::of(&bytes),
        matched,
    })
}

#[test]
fn selects_by_source_not_by_untrusted_case_names() -> Result<()> {
    let stage = Stage::Fragment;
    let row = |msl: &str, cost| {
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
    let mut cases = islands::cases().into_iter().collect::<Vec<_>>();
    let shaders = [(&cases[0], "blur"), (&cases[1], "ambient")]
        .map(|(case, name)| {
            (
                case.fragment.to_owned(),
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
                    cpp: "other".into(),
                },
            )
        })
        .into();
    let blur = row("blur", 2);
    let ambient = row("ambient", 10);
    write(json!([blur, ambient]))?;
    let selected = narrow(path.path(), &shaders, &mut cases)?;
    assert_eq!(selected.matched.len(), 2);
    assert_eq!(cases.len(), 3);
    assert_eq!(cases[2].id, "Cube blur");
    write(json!([blur, blur]))?;
    assert!(narrow(path.path(), &shaders, &mut cases).is_err());
    write(json!([row("unknown", 80)]))?;
    assert!(narrow(path.path(), &shaders, &mut cases).is_err());
    Ok(())
}
