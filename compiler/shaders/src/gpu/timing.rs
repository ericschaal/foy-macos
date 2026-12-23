//! Paired Metal timing reports from graphics/tests/shader_readback.m.
use super::*;

struct Timing {
    ratio: f64,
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
    let [rust, cpp] = samples.each_ref().map(|times| times.as_chunks::<2>().0);
    let mut ratios: Vec<_> = rust
        .iter()
        .zip(cpp)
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
        ratio: ratios[BLOCKS / 2],
        quartiles,
    })
}

pub(super) fn measure(id: &str, mut data: Value, batch: usize) -> Result<Option<f64>> {
    let probe = env::var_os("SHADER_READBACK").context("missing Metal probe")?;
    data["batch"] = json!(batch);
    let test = fixture(&data)?;
    let result = Command::new(probe)
        .arg(test.path())
        .env("MTL_DEBUG_LAYER", "0")
        .env("MTL_SHADER_VALIDATION", "0")
        .output()?;
    let log = String::from_utf8_lossy(&result.stderr);
    if result.status.code() == Some(3) && data["compareColor"] != true {
        eprintln!("{id} Rust matched CPU, C++ mismatch excluded from timing\n{log}");
        return Ok(None);
    }
    ensure!(
        result.status.success() && !log.to_lowercase().contains("validation enabled"),
        "{id}: {}\n{log}",
        result.status
    );
    let mut report: Value = serde_json::from_slice(&result.stdout)?;
    ensure!(report["batch"] == batch, "wrong batch size");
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
    let Timing { ratio, quartiles } = summarize(&report)?;
    report["unit"] = json!(unit);
    report["fixture_sha256"] = json!(Digest::read(fs::File::open(test.path())?)?);
    for (backend, [q1, median, q3]) in ["Rust", "C++"].into_iter().zip(quartiles) {
        println!("{id} {backend} median {median:.3} us/{unit} (quartiles {q1:.3}, {q3:.3})");
    }
    println!(
        "{id} paired Rust vs C++ GPU time {:+.2}%",
        (ratio - 1.) * 100.
    );
    println!("GPU_RESULT {report}");
    Ok(Some(ratio))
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
    assert_eq!(timing.ratio, 1.);
    assert_eq!(timing.quartiles, [[1., 2.5, 8.], [2., 3., 4.]]);
    report["samples_us"] = json!([vec![1.; 42], vec![2.; 42]]);
    report["samples_us"][0][0] = json!(1000.);
    assert_eq!(summarize(&report)?.ratio, 0.5);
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
