//! Rank packed graphics functions across pipelines. The packer shortens the
//! digest in function names, so keep the full identity and reject collisions.
use super::*;
use std::collections::BTreeSet;
use unity_shader_plan::Stage;

#[derive(Serialize)]
pub struct Scene {
    #[serde(flatten)]
    frame: profile::Profile,
    graphics: Vec<Function>,
}

#[derive(Serialize, Deserialize)]
pub struct Function {
    pub symbol: String,
    pub stage: Stage,
    pub cost_pct: f64,
    invocations: u64,
    pipelines: usize,
    pub msl_sha256: Option<Digest>,
    #[serde(skip_deserializing)]
    unity_shaders: BTreeSet<String>,
    #[serde(skip_deserializing)]
    replay: Vec<replay::Reference>,
}

impl Function {
    fn bind(&mut self, stage: Stage, digest: Digest) -> Result<()> {
        ensure!(
            stage == self.stage && self.msl_sha256.is_none_or(|old| old == digest),
            "ambiguous packed Metal symbol {}",
            self.symbol
        );
        self.msl_sha256 = Some(digest);
        Ok(())
    }
}

fn grouped(rows: &[profile::Shader]) -> Result<BTreeMap<&str, Function>> {
    let mut groups = BTreeMap::new();
    for row in rows {
        let prefix = match row.stage {
            Stage::Fragment => 'f',
            Stage::Vertex => 'v',
            Stage::Compute => continue, // computeMain is shared across kernels.
        };
        let Some(id) = row.symbol.strip_prefix(prefix) else {
            continue;
        };
        if id.len() != 10 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let entry = groups
            .entry(row.symbol.as_str())
            .or_insert_with(|| Function {
                symbol: row.symbol.clone(),
                stage: row.stage,
                cost_pct: 0.,
                invocations: 0,
                pipelines: 0,
                msl_sha256: None,
                unity_shaders: BTreeSet::new(),
                replay: Vec::new(),
            });
        entry.cost_pct += row.cost_pct;
        entry.pipelines += 1;
        entry.invocations = entry
            .invocations
            .checked_add(row.invocations)
            .context("invocation count overflow")?;
    }
    Ok(groups)
}

pub fn describe(
    trace: &profile::Trace,
    embedded: Option<u32>,
    metal: Option<&Path>,
    bundle: Option<&Path>,
) -> Result<Scene> {
    let frame = profile::read(trace, embedded)?;
    let mut groups = grouped(&frame.shaders)?;
    if metal.is_some() || bundle.is_some() {
        let active = groups.keys().copied().collect();
        trace.sources(&active, |symbol, stage, digest| {
            groups
                .get_mut(symbol)
                .context("unknown graphics symbol")?
                .bind(stage, digest)
        })?;
    }
    if let Some(path) = metal {
        let data = unity_mac::paths::metal(path)?;
        unity_serialized::named_snapshot(&data, None, |name, stage, _, text| {
            if stage != Stage::Compute {
                let (header, source) = std::str::from_utf8(text)?
                    .split_once('\n')
                    .context("missing program header")?;
                let symbol = header
                    .strip_prefix("#define xlatMtlMain ")
                    .context("missing Unity symbol")?;
                if let Some(f) = groups.get_mut(symbol)
                    && f.msl_sha256.is_some()
                {
                    f.bind(stage, Digest::of(source.as_bytes()))?;
                    f.unity_shaders.insert(name.to_owned());
                }
            }
            Ok(())
        })?;
    }
    if let Some(path) = bundle {
        for reference in replay::references(path)? {
            let symbol = reference.stage.metal_entry(reference.msl_sha256);
            if let Some(f) = groups.get_mut(symbol.as_str())
                && f.msl_sha256.is_some()
            {
                f.bind(reference.stage, reference.msl_sha256)?;
                f.replay.push(reference);
            }
        }
    }
    let mut graphics: Vec<_> = groups.into_values().collect();
    graphics.sort_by(|a, b| b.cost_pct.total_cmp(&a.cost_pct));
    Ok(Scene { frame, graphics })
}

#[test]
fn groups_pipelines_without_merging_unrelated_kernels_or_aliases() -> Result<()> {
    let digest = Digest::of(b"source");
    let row = |stage: Stage, id: &str| profile::Shader {
        stage,
        symbol: stage.metal_entry(digest),
        pipeline: id.into(),
        cost_pct: 5.,
        invocations: 2,
        counters: BTreeMap::new(),
    };
    let rows = [
        row(Stage::Fragment, "a"),
        row(Stage::Fragment, "b"),
        row(Stage::Vertex, "c"),
        row(Stage::Compute, "d"),
        row(Stage::Compute, "e"),
    ];
    let mut entries = grouped(&rows)?;
    assert_eq!(entries.len(), 2);
    let fs = entries
        .get_mut(rows[0].symbol.as_str())
        .context("missing fragment")?;
    assert_eq!((fs.pipelines, fs.invocations, fs.cost_pct), (2, 4, 10.));
    fs.bind(Stage::Fragment, digest)?;
    fs.bind(Stage::Fragment, digest)?;
    assert!(fs.bind(Stage::Vertex, digest).is_err());
    assert!(fs.bind(Stage::Fragment, Digest::of(b"different")).is_err());
    Ok(())
}
