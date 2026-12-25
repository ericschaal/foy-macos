//! Freeze prepared Unity fragments, then exercise a new translator against the
//! same resources and compiled source inputs without reopening the game.
use super::*;
use serde_json::{Value, json};
use unity_shader_plan::{Job, Stage};

mod bundle;
mod islands;

#[derive(Clone, Copy, clap::ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Baseline {
    Cpp,
    Rust,
}

struct Case {
    id: &'static str,
    fragment: &'static str,
    batch: usize,
    draw: fn(usize) -> Value,
}

impl Case {
    fn fixture(&self) -> Value {
        let side = 320;
        let mut data = (self.draw)(side);
        data["reference"]["vertex"] = data["vertex"].clone();
        data["compareColor"] = json!(true);
        data["fastFragmentMath"] = json!(true);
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
    let tmp = tempfile::tempdir_in(parent)?;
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

pub fn run(root: &Path, output: &Path, baseline: Baseline, only: Option<&str>) -> Result<()> {
    let root = root.canonicalize()?;
    publish(output, &root, |dir| {
        let cases = islands::cases();
        let saved = bundle::load(&root, &cases)?;
        let mut reports = Vec::new();
        let mut compiled = BTreeMap::new();
        let (key, label) = match baseline {
            Baseline::Cpp => ("cpp", "C++"),
            Baseline::Rust => ("frozen_rust", "frozen Rust"),
        };
        for case in cases
            .into_iter()
            .filter(|c| only.is_none_or(|id| id == c.id))
        {
            let shader = &saved[case.fragment];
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
            let mut draw = case.fixture();
            let stimulus = Digest::of_record(&draw)?;
            draw["fragment"] = json!(msl);
            draw["reference"]["fragment"] = json!(reference);
            draw["inputs"]["fragment"] = json!({
                "dxbc":dxbc, "rust":digest, (key):Digest::of(reference.as_bytes())
            });
            probe::verify(case.id, &draw)?;
            let (_, mut report) = probe::timed(case.id, draw, case.batch, label)?
                .context("reference did not match")?;
            report["stimulus_sha256"] = json!(stimulus);
            println!("GPU_RESULT {report}");
            reports.push(report);
        }
        ensure!(!reports.is_empty(), "no matching replay case");
        let report = json!({
            "version":1, "baseline":baseline, "cases":reports,
            "probe_sha256":Digest::read(fs::File::open(probe::path()?)?)?,
            "compiler_sha256":Digest::read(fs::File::open(std::env::current_exe()?)?)?,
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
    assert!(publish(&dest, &input, |_| Ok(())).is_err());
    Ok(())
}
