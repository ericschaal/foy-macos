//! Attribute an overlapping Metal replay to compiled functions. Shader cost is
//! a sampled percentage. Timeline counters describe the entire captured workload.
use super::*;
use anyhow::bail;
use serde_json::Value;
use std::collections::BTreeSet;
use unity_shader_plan::Stage;

mod debugger;
mod source;
#[cfg(test)]
mod tests;
pub use debugger::Trace;

#[derive(Debug, Serialize)]
pub struct Profile {
    version: u32,
    capture_sha256: Digest,
    pub device: String,
    summary: String,
    gpu_ms: f64,
    recollected: bool,
    profiled_state: String,
    cores: String,
    encoders: u64,
    commands: u64,
    timeline_percent: BTreeMap<String, f64>,
    bandwidth_gib_s: BTreeMap<String, f64>,
    pub shaders: Vec<Shader>,
}

#[derive(Debug, Serialize)]
pub struct Shader {
    pub stage: Stage,
    pub symbol: String,
    pub pipeline: String,
    pub cost_pct: f64,
    pub invocations: u64,
    pub counters: BTreeMap<String, u64>,
}

impl Profile {
    /// The native probe labels the pipeline with the digest of the bytes it compiled.
    pub fn verify_draw(
        &self,
        device: &str,
        batch: u64,
        source: Digest,
    ) -> Result<(&Shader, &Shader)> {
        let label = format!(" \"{source}\"");
        ensure!(
            batch > 0 && self.device == device && self.encoders == batch && self.commands == batch,
            "expected {batch} draws on {device}, found {} on {}",
            self.summary,
            self.device
        );
        let [a, b] = self.shaders.as_slice() else {
            bail!("expected a single graphics pipeline");
        };
        let (vertex, fragment) = if a.stage == Stage::Vertex {
            (a, b)
        } else {
            (b, a)
        };
        ensure!(
            vertex.stage == Stage::Vertex
                && fragment.stage == Stage::Fragment
                && vertex.pipeline == fragment.pipeline
                && fragment.pipeline.ends_with(&label)
                && vertex.invocations == batch
                && fragment.invocations == batch,
            "unexpected shader or pipeline for {source}: {:?}",
            self.shaders
        );
        Ok((vertex, fragment))
    }
}

fn text<'a>(doc: &'a Value, key: &str) -> Result<&'a str> {
    doc[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .with_context(|| format!("missing Metal {key}"))
}

fn number(doc: &Value, key: &str) -> Result<u64> {
    text(doc, key)?
        .parse()
        .with_context(|| format!("invalid Metal {key}"))
}

fn quantity(value: &str, suffix: &str) -> Result<f64> {
    let n: f64 = value
        .strip_suffix(suffix)
        .with_context(|| format!("expected {suffix} in {value}"))?
        .parse()?;
    ensure!(
        n.is_finite() && n >= 0. && (suffix != "%" || n <= 100.),
        "invalid counter {value}"
    );
    Ok(n)
}

fn stage(name: &str) -> Result<Stage> {
    let (prefix, index) = name.split_at_checked(4).context("short shader ID")?;
    ensure!(
        !index.is_empty()
            && index.bytes().all(|b| b.is_ascii_digit())
            && index.parse::<u32>()? < 32768,
        "invalid shader ID {name}"
    );
    match prefix {
        "frag" => Ok(Stage::Fragment),
        "vert" => Ok(Stage::Vertex),
        "comp" => Ok(Stage::Compute),
        _ => bail!("unknown shader stage {name}"),
    }
}

// 'go' emits only the first page. Require a complete list, including any
// zero-cost shaders, before using a debugger ID in another command.
fn table(docs: &[Value], first: impl Fn(&str) -> bool) -> Result<&[Value]> {
    let mut result = None;
    for doc in docs {
        if let Some(rows) = doc["children"].as_array()
            && doc["totalCount"] == rows.len()
            && !rows.is_empty()
            && first(text(&rows[0], "name")?)
        {
            ensure!(
                result.is_none_or(|old| old == rows.as_slice()),
                "conflicting Metal tables"
            );
            result = Some(rows.as_slice());
        }
    }
    result.context("missing or incomplete Metal table")
}

fn ids(rows: &[Value]) -> Result<Vec<&str>> {
    let mut unique = BTreeSet::new();
    rows.iter()
        .map(|row| {
            let name = text(row, "name")?;
            stage(name)?;
            ensure!(unique.insert(name), "duplicate Metal shader ID");
            Ok(name)
        })
        .collect()
}

fn shader(row: &Value, info: &Value) -> Result<Shader> {
    let stage = stage(text(row, "name")?)?;
    let fields = row["values"].as_array().context("missing shader columns")?;
    ensure!(
        fields.iter().map(|v| v["type"].as_str()).eq([
            Some("string"),
            Some("string"),
            Some("percentage"),
            Some("string")
        ]),
        "unknown shader columns"
    );
    let cost = fields[2]["value"].as_f64().context("invalid shader cost")?;
    let invocations = number(&fields[3], "value")?;
    // The info response omits the function name. Check all repeated columns
    // including the displayed cost, which Xcode rounds to two decimal places.
    ensure!(
        serde_json::from_value::<Stage>(info["Stage"].clone())? == stage
            && invocations > 0
            && number(info, "Invocations")? == invocations
            && (0.0..=100.0).contains(&cost)
            && (quantity(text(info, "Cost")?, "%")? - cost).abs() <= 0.005001,
        "shader details disagree with {}",
        row["name"]
    );
    let mut counters = BTreeMap::new();
    for key in [
        "Instructions",
        "ALU",
        "Temp registers",
        "Uniform registers",
        "Texture reads",
        "Texture writes",
        "Spilled bytes",
    ] {
        counters.insert(key.to_owned(), number(info, key)?);
    }
    // Xcode omits the dynamic group count on rows with no samples.
    if cost > 0. || info.get("SIMD groups").is_some() {
        counters.insert("SIMD groups".into(), number(info, "SIMD groups")?);
    }
    Ok(Shader {
        stage,
        symbol: text(&fields[0], "value")?.to_owned(),
        pipeline: text(&fields[1], "value")?.to_owned(),
        cost_pct: cost,
        invocations,
        counters,
    })
}

// Only an explicit unstable device state permits a fresh counter collection.
fn timeline(docs: &[Value]) -> Result<Option<(&Value, f64)>> {
    let mut timelines = docs.iter().filter(|v| v.get("GPU time").is_some());
    let t = timelines.next().context("missing GPU timeline")?;
    ensure!(timelines.next().is_none(), "multiple GPU timelines");
    let gpu_ms = quantity(text(t, "GPU time")?, " ms")?;
    ensure!(gpu_ms > 0., "zero GPU time in Metal replay");
    ensure!(
        text(t, "Overlap")? == "yes",
        "expected overlapping GPU replay"
    );
    match text(t, "Consistent state")? {
        "yes" => Ok(Some((t, gpu_ms))),
        "no" => Ok(None),
        value => bail!("unknown Metal replay consistency flag {value}"),
    }
}

fn report(digest: Digest, docs: &[Value], rows: &[Value]) -> Result<Option<Profile>> {
    let status = docs.first().context("missing Metal status")?;
    let Some((t, gpu_ms)) = timeline(docs)? else {
        return Ok(None);
    };
    let mut bandwidth = BTreeMap::new();
    let mut counters = BTreeMap::new();
    for doc in docs {
        if doc["Scope"] == "timeline" {
            let name = text(doc, "Name")?;
            let value = quantity(text(doc, "Value")?, " GiB / Second")?;
            ensure!(
                bandwidth.insert(name.to_owned(), value).is_none(),
                "repeated GPU bandwidth"
            );
        }
        if let Some(entries) = doc["children"].as_array() {
            for x in entries {
                if x["actions"] == "info, fetch"
                    && let Some(s) = x["values"][0]["value"].as_str()
                    && s.ends_with('%')
                {
                    let name = text(x, "name")?;
                    ensure!(
                        counters
                            .insert(name.to_owned(), quantity(s, "%")?)
                            .is_none(),
                        "duplicate counter {name}"
                    );
                }
            }
        }
    }
    ensure!(
        bandwidth.len() == 3 && counters.contains_key("total_occupancy"),
        "incomplete timeline counters"
    );
    let details: Vec<_> = docs.iter().filter(|v| v.get("Stage").is_some()).collect();
    ensure!(details.len() == rows.len(), "incomplete shader details");
    let mut shaders = rows
        .iter()
        .zip(details)
        .map(|(row, info)| shader(row, info))
        .collect::<Result<Vec<_>>>()?;
    shaders.sort_by(|a, b| b.cost_pct.total_cmp(&a.cost_pct));
    Ok(Some(Profile {
        version: 1,
        capture_sha256: digest,
        device: text(status, "device")?.to_owned(),
        summary: text(status, "summary")?.to_owned(),
        gpu_ms,
        recollected: false,
        profiled_state: text(t, "Profiled state")?.to_owned(),
        cores: text(t, "Cores")?.to_owned(),
        encoders: number(t, "Encoders")?,
        commands: number(t, "Commands")?,
        timeline_percent: counters,
        bandwidth_gib_s: bandwidth,
        shaders,
    }))
}

pub fn read(trace: &Trace, embedded: Option<u32>) -> Result<Profile> {
    let index = match embedded {
        Some(i) => i,
        None => trace.collect()?,
    };
    if let Some(sample) = read_session(trace, index)? {
        return Ok(sample);
    }
    ensure!(
        embedded.is_none(),
        "embedded profile {index} reports inconsistent GPU state"
    );
    eprintln!("Discarding inconsistent GPU profile and collecting counters once more");
    let mut sample = read_session(trace, trace.collect()?)?
        .context("Xcode reported inconsistent GPU state twice")?;
    sample.recollected = true;
    Ok(sample)
}

fn read_session(trace: &Trace, index: u32) -> Result<Option<Profile>> {
    let shader_list = ["go /performance/shaders", "list 0-32767"];
    let mut first = vec!["go /performance/timeline/counters", "list 0-32767"];
    first.extend(shader_list);
    let discovery = trace.load(index, &first)?;
    let rows = table(&discovery, |s| stage(s).is_ok())?;
    let names = ids(rows)?;
    let groups = table(&discovery, |s| stage(s).is_err())?;
    let mut commands = vec!["go /performance/timeline".to_owned(), "info".to_owned()];
    for group in [
        "occupancy",
        "top_occupancy_target_influence",
        "instruction_throughput",
        "shader_launch_limiter",
        "alu",
        "texture_read",
        "texture_filtering",
        "texture_read_cache",
    ] {
        if groups.iter().any(|g| g["name"] == group) {
            commands.push(format!("go /performance/timeline/counters/{group}"));
        }
    }
    commands.push("go /performance/timeline/counters/bandwidth".to_owned());
    for name in ["gpu_bandwidth", "gpu_read_bandwidth", "gpu_write_bandwidth"] {
        commands.push(format!("info {name} --all"));
    }
    commands.extend(shader_list.map(str::to_owned));
    commands.extend(names.iter().map(|name| format!("info {name} --all")));
    let docs = trace.load(
        index,
        &commands.iter().map(String::as_str).collect::<Vec<_>>(),
    )?;
    ensure!(
        table(&docs, |s| stage(s).is_ok())? == rows,
        "shader inventory changed across profile reads"
    );
    report(trace.digest, &docs, rows)
}
