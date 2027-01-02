use anyhow::{Context, Result};
use serde_json::Value;
use std::{env, fs, path::Path, process::Command};
use unity_shader_plan::Digest;

#[test]
#[ignore = "requires the Windows FoY shaders, native replay tools, Metal and gpudebug"]
fn frozen_rust_round_trip() -> Result<()> {
    let tool = env!("CARGO_BIN_EXE_shader-library");
    let data =
        env::var_os("PLAYER_DATA").context("set PLAYER_DATA to the Windows Data directory")?;
    let temp = tempfile::tempdir()?;
    let bundle = temp.path().join("bundle");
    assert!(
        Command::new(tool)
            .arg("freeze-islands")
            .arg(data)
            .arg(&bundle)
            .status()?
            .success()
    );
    for (case, stages) in [("Instanced grass shadows", 1), ("Grass cards blended", 2)] {
        let out = temp.path().join(case);
        check_capture(tool, &bundle, &out, case, stages)?;
    }
    Ok(())
}

fn check_capture(tool: &str, bundle: &Path, out: &Path, case: &str, stages: usize) -> Result<()> {
    assert!(
        Command::new(tool)
            .arg("replay")
            .arg(bundle)
            .arg(out)
            .args(["--baseline", "rust", "--case", case, "--profile"])
            .status()?
            .success()
    );
    let report: Value = serde_json::from_slice(&fs::read(out.join("report.json"))?)?;
    let bytes = fs::read(bundle.join("bundle.json"))?;
    assert_eq!(report["bundle_sha256"], Digest::of(&bytes).to_string());
    let manifest: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(manifest["rust_compiler_sha256"], report["compiler_sha256"]);
    assert_eq!(report["baseline"], "rust");
    let [draw] = report["cases"]
        .as_array()
        .context("missing cases")?
        .as_slice()
    else {
        anyhow::bail!("expected exactly one draw case");
    };
    assert_eq!(draw["id"], case);
    let inputs = draw["inputs"].as_object().context("missing input hashes")?;
    assert_eq!(inputs.len(), stages);
    for stage in ["vertex", "fragment"].iter().take(stages) {
        let hashes = &inputs[*stage];
        assert!(hashes["rust"].is_string());
        assert_eq!(hashes["rust"], hashes["frozen_rust"]);
    }
    for side in ["rust", "frozen_rust"] {
        let captured = &draw["profiles"][side];
        let path = out.join(captured["trace"].as_str().context("missing trace")?);
        let digest = Digest::read(fs::File::open(path.join("capture"))?)?;
        assert_eq!(captured["profile"]["capture_sha256"], digest.to_string());
        assert_eq!(captured["profile"]["commands"], draw["batch"]);
    }
    Ok(())
}
