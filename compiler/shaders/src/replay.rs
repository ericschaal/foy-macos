//! Freeze prepared Unity graphics jobs, then exercise a new translator against the
//! same resources and compiled source inputs without reopening the game.
use super::*;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use unity_shader_plan::{Job, Stage};

mod bundle;
mod islands;
mod selection;

fn compiler_digest() -> Result<Digest> {
    let exe = fs::File::open(std::env::current_exe()?)?;
    Digest::read(exe).context("fingerprint Rust compiler")
}

#[derive(Default, clap::Args)]
pub struct Options {
    #[arg(long, value_enum, default_value_t = Baseline::Cpp)]
    baseline: Baseline,
    /// Only replay this exact case name.
    #[arg(long)]
    case: Option<String>,
    /// Run only jobs with frozen Metal source present in a saved profile, hottest first.
    #[arg(long)]
    from_profile: Option<PathBuf>,
    /// After timing, save and profile a Metal capture of each side of each pair.
    #[arg(long)]
    profile: bool,
}

#[derive(Clone, Copy, Default, clap::ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
enum Baseline {
    #[default]
    Cpp,
    Rust,
}

#[derive(Serialize)]
pub struct Reference {
    pub stage: Stage,
    pub msl_sha256: Digest,
    dxbc: Digest,
    baseline: Baseline,
    cases: Vec<&'static str>,
}

pub fn references(root: &Path) -> Result<Vec<Reference>> {
    let cases = islands::cases();
    let mut references = Vec::new();
    let saved = bundle::load(root, &cases)?;
    for (id, shader) in saved.shaders {
        for (baseline, source) in [(Baseline::Rust, shader.rust), (Baseline::Cpp, shader.cpp)] {
            references.push(Reference {
                stage: shader.job.stage,
                msl_sha256: Digest::of(source.as_bytes()),
                dxbc: shader.job.bytecode,
                baseline,
                cases: saved
                    .cases
                    .iter()
                    .filter(|c| c.jobs().any(|(dxbc, _)| dxbc == id))
                    .map(|c| c.id)
                    .collect(),
            });
        }
    }
    Ok(references)
}

#[derive(Clone, Copy, PartialEq)]
enum Pipeline {
    Vertex(&'static str),
    Fragment(&'static str),
    Linked {
        vertex: &'static str,
        fragment: &'static str,
    },
}

#[derive(Clone, Copy)]
struct Case {
    id: &'static str,
    pipeline: Pipeline,
    batch: usize,
    draw: fn(usize) -> Value,
}

impl Case {
    fn jobs(&self) -> impl Iterator<Item = (&'static str, Stage)> + use<> {
        let (vertex, fragment) = match self.pipeline {
            Pipeline::Vertex(v) => (Some(v), None),
            Pipeline::Fragment(f) => (None, Some(f)),
            Pipeline::Linked { vertex, fragment } => (Some(vertex), Some(fragment)),
        };
        vertex
            .into_iter()
            .map(|id| (id, Stage::Vertex))
            .chain(fragment.map(|id| (id, Stage::Fragment)))
    }

    fn fixture(&self) -> Value {
        let side = 320;
        let mut data = (self.draw)(side);
        match self.pipeline {
            Pipeline::Vertex(_) => data["reference"]["fragment"] = data["fragment"].clone(),
            Pipeline::Fragment(_) => data["reference"]["vertex"] = data["vertex"].clone(),
            Pipeline::Linked { .. } => (),
        }
        for (_, stage) in self.jobs() {
            data[if stage == Stage::Vertex {
                "fastVertexMath"
            } else {
                "fastFragmentMath"
            }] = json!(true);
        }
        data["compareColor"] = json!(true);
        data["side"] = json!(side);
        data
    }
}

fn publish(output: &Path, source: &Path, write: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let path = resolve_output(output)?;
    ensure!(
        !path.starts_with(source) && !path.try_exists()?,
        "choose a new directory outside the input"
    );
    let parent = path.parent().context("missing output parent")?;
    fs::create_dir_all(parent)?;
    let tmp = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)?;
    fs::write(tmp.path().join(".gitignore"), "*\n")?;
    write(tmp.path())?;
    ensure!(!path.try_exists()?, "output appeared during replay");
    fs::rename(tmp.path(), &path)?;
    println!("{}", path.display());
    Ok(())
}

pub fn freeze(data: &Path, output: &Path) -> Result<()> {
    let data = data.canonicalize()?;
    let output = unity_mac::paths::destination(output, &data)?;
    publish(&output, &data, |dir| bundle::freeze(&data, dir))
}

fn profile_pair(
    dir: &Path,
    index: usize,
    key: &str,
    case: &Case,
    result: &mut probe::Measurement,
) -> Result<()> {
    let folder = dir.join(format!("case-{index}"));
    fs::create_dir(&folder)?;
    let paths = ["rust", key].map(|name| folder.join(format!("{name}.gputrace")));
    result.capture(&paths)?;
    let report = &mut result.report;
    for (name, path) in ["rust", key].into_iter().zip(paths) {
        let inputs = &report["inputs"];
        let hash = |stage: &str| Digest::deserialize(&inputs[stage][name]);
        let source = match case.pipeline {
            Pipeline::Vertex(_) => hash("vertex")?,
            Pipeline::Fragment(_) => hash("fragment")?,
            Pipeline::Linked { .. } => {
                let key = format!("{}{}", hash("vertex")?, hash("fragment")?);
                Digest::of(key.as_bytes())
            }
        };
        let profile = profile::read(&profile::Trace::open(&path)?, None)
            .with_context(|| format!("profiling {} ({name})", case.id))?;
        let (vs, fs) = profile.verify_draw(
            report["device"].as_str().context("missing Metal device")?,
            report["batch"].as_u64().context("missing batch size")?,
            source,
        )?;
        for (_, stage) in case.jobs() {
            let c = if stage == Stage::Vertex {
                &vs.counters
            } else {
                &fs.counters
            };
            println!(
                "  {name} {stage:?}  {} instructions, {} texture reads, {} temp registers, {} spilled bytes",
                c["Instructions"], c["Texture reads"], c["Temp registers"], c["Spilled bytes"]
            );
        }
        report["profiles"][name] = json!({
            "trace":path.strip_prefix(dir)?,
            "profile":profile
        });
    }
    Ok(())
}

pub fn run(root: &Path, output: &Path, options: Options) -> Result<()> {
    let root = root.canonicalize()?;
    let Options {
        baseline,
        case,
        profile,
        from_profile,
    } = options;
    publish(output, &root, |dir| {
        let tools = || -> Result<_> {
            Ok([
                Digest::read(fs::File::open(probe::path()?)?)?,
                compiler_digest()?,
            ])
        };
        let binaries = tools()?;
        let cases = islands::cases();
        let saved = bundle::load(&root, &cases)?;
        let mut selected: Vec<_> = saved
            .cases
            .iter()
            .copied()
            .filter(|c| case.as_ref().is_none_or(|id| id == c.id))
            .collect();
        let frame = from_profile
            .as_deref()
            .map(|path| selection::narrow(path, &saved.shaders, &mut selected))
            .transpose()?;
        ensure!(!selected.is_empty(), "no matching replay case");
        let mut reports = Vec::new();
        let mut compiled = BTreeMap::new();
        let (key, label) = match baseline {
            Baseline::Cpp => ("cpp", "C++"),
            Baseline::Rust => ("frozen_rust", "frozen Rust"),
        };
        for case in selected {
            let mut draw = case.fixture();
            let stimulus = Digest::of_record(&draw)?;
            for (id, stage) in case.jobs() {
                let shader = &saved.shaders[id];
                let dxbc = shader.job.bytecode;
                if let std::collections::btree_map::Entry::Vacant(slot) = compiled.entry(dxbc) {
                    let product =
                        unity_serialized::translation::rust_graphics(&shader.job, &shader.code)?
                            .context("Rust translation requires a fallback")?;
                    product.validate(&shader.job)?;
                    let digest = Digest::of(product.msl.as_bytes());
                    fs::write(dir.join(format!("{digest}.metal")), &product.msl)?;
                    slot.insert((product.msl, digest));
                }
                let (msl, digest) = &compiled[&dxbc];
                let reference = match baseline {
                    Baseline::Cpp => &shader.cpp,
                    Baseline::Rust => &shader.rust,
                };
                let stage = if stage == Stage::Vertex {
                    "vertex"
                } else {
                    "fragment"
                };
                if draw[stage].is_object() {
                    draw["reference"][stage] = draw[stage].clone();
                    draw[stage]["msl"] = json!(msl);
                    draw["reference"][stage]["msl"] = json!(reference);
                } else {
                    draw[stage] = json!(msl);
                    draw["reference"][stage] = json!(reference);
                }
                draw["inputs"][stage] = json!({
                    "dxbc":dxbc, "rust":digest, (key):Digest::of(reference.as_bytes())
                });
            }
            #[cfg(test)]
            islands::verify_controls(&case, &draw)?;
            probe::verify(case.id, &draw)?;
            let mut result = probe::timed(case.id, draw, case.batch, label)?
                .context("reference did not match")?;
            result.report["stimulus_sha256"] = json!(stimulus);
            #[cfg(test)]
            println!("GPU_RESULT {}", result.report);
            reports.push((case, result));
        }
        // Keep profiling overhead and debugger replays out of every timed pair.
        if profile {
            for (index, (case, result)) in reports.iter_mut().enumerate() {
                println!("Profiling {}", result.report["id"]);
                profile_pair(dir, index, key, case, result)?;
            }
        }
        let reports: Vec<_> = reports.into_iter().map(|(_, r)| r.report).collect();
        ensure!(
            binaries == tools()?,
            "replay tools changed during measurement"
        );
        let report = json!({
            "version":1, "baseline":baseline, "cases":reports, "from_profile":frame,
            "bundle_sha256":saved.digest, "probe_sha256":binaries[0], "compiler_sha256":binaries[1],
        });
        fs::write(dir.join("report.json"), serde_json::to_vec_pretty(&report)?)?;
        Ok(())
    })
}

#[test]
fn never_overwrites_an_input_or_publishes_a_partial_run() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let input = root.join("source");
    fs::create_dir(&input)?;
    let alias = root.join("alias");
    std::os::unix::fs::symlink(&input, &alias)?;
    let dest = root.join("results");
    assert!(publish(&alias.join("output"), &input, |_| Ok(())).is_err());
    assert!(publish(&dest, &input, |_| anyhow::bail!("readback mismatch")).is_err());
    assert!(!dest.try_exists()?);
    publish(&dest, &input, |_| Ok(()))?;
    assert_eq!(dest.metadata()?.permissions().mode() & 0o077, 0);
    assert!(publish(&dest, &input, |_| Ok(())).is_err());
    Ok(())
}
