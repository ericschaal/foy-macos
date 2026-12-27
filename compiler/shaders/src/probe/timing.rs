//! Paired Metal timing reports from graphics/tests/shader_readback.m.
use super::*;

struct Timing {
    paired: [f64; 3],
    quartiles: [[f64; 3]; 2],
}

fn summarize(report: &Value) -> Result<Timing> {
    const BLOCKS: usize = 21;
    let samples = <[Vec<f64>; 2]>::deserialize(&report["samples_us"])?;
    ensure!(
        report["order"] == "ABBA/BAAB"
            && report["warmup_blocks"] == 1
            && samples
                .iter()
                .all(|times| times.len() == 2 * BLOCKS
                    && times.iter().all(|t| t.is_finite() && *t > 0.)),
        "bad GPU timestamps"
    );
    // Keep the original pairs together before sorting either backend.
    let [rust, reference] = samples.each_ref().map(|times| times.as_chunks::<2>().0);
    let mut ratios: Vec<_> = rust
        .iter()
        .zip(reference)
        .map(|(r, c)| ((r[0] * r[1]) / (c[0] * c[1])).sqrt())
        .collect();
    ensure!(
        ratios.iter().all(|r| r.is_finite() && *r > 0.),
        "bad GPU time ratio"
    );
    ratios.sort_by(f64::total_cmp);
    let quartiles = samples.map(|mut times| {
        times.sort_by(f64::total_cmp);
        let n = times.len();
        [
            times[n / 4],
            times[n / 2 - 1].midpoint(times[n / 2]),
            times[3 * n / 4],
        ]
    });
    Ok(Timing {
        paired: [
            ratios[BLOCKS / 4],
            ratios[BLOCKS / 2],
            ratios[3 * BLOCKS / 4],
        ],
        quartiles,
    })
}

pub struct Measurement {
    pub ratio: f64,
    pub report: Value,
    fixture: tempfile::NamedTempFile,
}

fn submit(test: &Path, traces: Option<&[PathBuf; 2]>) -> Result<Output> {
    let mut command = Command::new(path()?);
    command
        .arg(test)
        .env("MTL_DEBUG_LAYER", "0")
        .env("MTL_SHADER_VALIDATION", "0");
    if let Some(paths) = traces {
        command
            .arg("--capture")
            .args(paths)
            .env("MTL_CAPTURE_ENABLED", "1");
    } else {
        command.env("MTL_CAPTURE_ENABLED", "0");
    }
    let output = execute(&mut command)?;
    let log = String::from_utf8_lossy(&output.stderr);
    ensure!(
        !log.to_lowercase().contains("validation enabled"),
        "unexpected instrumentation\n{log}"
    );
    Ok(output)
}

impl Measurement {
    pub fn capture(&self, traces: &[PathBuf; 2]) -> Result<()> {
        let test = self.fixture.path();
        ensure!(
            self.report["fixture_sha256"] == json!(Digest::read(fs::File::open(test)?)?),
            "timed fixture changed"
        );
        let output = submit(test, Some(traces))?;
        ensure!(
            output.status.success(),
            "GPU capture failed: {}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        let color = std::str::from_utf8(&output.stdout)?.trim();
        ensure!(
            self.report["rgba32float_sha256"] == color,
            "capture readback differs from timing"
        );
        Ok(())
    }
}

pub fn timed(
    id: &str,
    mut data: Value,
    batch: usize,
    reference: &str,
) -> Result<Option<Measurement>> {
    data["batch"] = json!(batch);
    let test = fixture(&data)?;
    let result = submit(test.path(), None)?;
    let log = String::from_utf8_lossy(&result.stderr);
    if result.status.code() == Some(3) && data["compareColor"] != true {
        eprintln!("{id} Rust matched CPU, C++ mismatch excluded from timing\n{log}");
        return Ok(None);
    }
    ensure!(result.status.success(), "{id}: {}\n{log}", result.status);
    let mut report: Value = serde_json::from_slice(&result.stdout)?;
    ensure!(report["batch"] == batch, "wrong batch size");
    if data["compareColor"] == true {
        Digest::deserialize(&report["rgba32float_sha256"]).context("missing readback digest")?;
    }
    report["id"] = json!(id);
    report["inputs"] = data["inputs"].take();
    let unit = if let Some(kernel) = data.get("kernel") {
        let actual = report
            .as_object_mut()
            .and_then(|obj| obj.remove("threads_per_threadgroup"))
            .context("missing Metal launch shapes")?;
        let logical = &kernel["threads"];
        ensure!(
            actual.as_array().is_some_and(|pair| pair.len() == 2)
                && (actual[0] == *logical || Some(&actual[0]) == kernel.get("metal_threads"))
                && actual[1] == *logical
                && data["reference"]["kernel"].get("metal_threads").is_none(),
            "unexpected Metal launch shapes {actual}"
        );
        report["dispatch"] = json!({
            "groups": data["groups"],
            "threads": logical,
            "metal_threads": actual[0],
            "cpp_threads": actual[1],
        });
        "dispatch"
    } else {
        "pass"
    };
    let Timing { paired, quartiles } = summarize(&report)?;
    let ratio = paired[1];
    report["unit"] = json!(unit);
    report["fixture_sha256"] = json!(Digest::read(fs::File::open(test.path())?)?);
    report["paired_ratio"] = json!(ratio);
    report["paired_quartiles"] = json!(paired);
    report["quartiles_us"] = json!(quartiles);
    for (backend, [q1, median, q3]) in ["Rust", reference].into_iter().zip(quartiles) {
        println!("{id} {backend} median {median:.3} us/{unit} (quartiles {q1:.3}, {q3:.3})");
    }
    let result = Measurement {
        ratio,
        report,
        fixture: test,
    };
    println!(
        "{id} paired Rust vs {reference} GPU time {:+.2}%",
        (result.ratio - 1.) * 100.
    );
    Ok(Some(result))
}

#[test]
fn median_uses_paired_blocks_before_sorting() -> Result<()> {
    // All block ratios are one, despite different marginal medians.
    let rust = [1., 4., 1., 8., 1., 16.].repeat(7);
    let cpp = [2., 2., 2., 4., 4., 4.].repeat(7);
    let mut report = json!({
        "order":"ABBA/BAAB", "warmup_blocks":1,
        "samples_us":[rust, cpp],
    });
    let timing = summarize(&report)?;
    assert_eq!(timing.paired, [1.; 3]);
    assert_eq!(timing.quartiles, [[1., 2.5, 8.], [2., 3., 4.]]);
    report["samples_us"] = json!([vec![1.; 42], vec![2.; 42]]);
    report["samples_us"][0][0] = json!(1000.);
    assert_eq!(summarize(&report)?.paired, [0.5; 3]);
    Ok(())
}

#[test]
fn rejects_incomplete_or_invalid_pairs() {
    let mut report = json!({
        "order":"ABBA/BAAB", "warmup_blocks":1,
        "samples_us":[vec![1.; 42], vec![2.; 42]],
    });
    for invalid in [json!(0.), json!(-1.), json!(null)] {
        report["samples_us"][0][0] = invalid;
        assert!(summarize(&report).is_err());
    }
    report["samples_us"][0] = json!(vec![1e300; 42]);
    assert!(summarize(&report).is_err());
    report["samples_us"][0] = json!(vec![1.; 41]);
    assert!(summarize(&report).is_err());
    report["samples_us"][0] = json!(vec![1.; 42]);
    report["warmup_blocks"] = json!(0);
    assert!(summarize(&report).is_err());
    report["warmup_blocks"] = json!(1);
    report["order"] = json!("AABB");
    assert!(summarize(&report).is_err());
}
