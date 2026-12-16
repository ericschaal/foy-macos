use super::*;
use serde_json::json;
use unity_serialized::audit::{Kernel, Programs};

fn cases() -> (Programs, Value) {
    let workloads = [
        ("visibility", [512, 1, 1], [1031, 1, 1], [3, 1, 1]),
        ("copy", [16, 16, 1], [29, 17, 1], [2, 2, 1]),
        ("grass", [16, 1, 16], [21, 1, 21], [2, 1, 2]),
    ];
    let game = workloads
        .iter()
        .map(|(name, group, _, _)| Kernel {
            asset: "Synthetic".into(),
            kernel: (*name).into(),
            thread_group: *group,
        })
        .collect();
    let engine = vec![Kernel {
        asset: "BuiltIn".into(),
        kernel: "native".into(),
        thread_group: [32, 32, 1],
    }];
    let programs = Programs { game, engine };
    let limits = |threads| {
        json!({"bufferSlotSpan":3,"textureSlotSpan":2,"samplerSlotSpanIncludingInline":1,
        "threadsPerGroup":threads,"staticThreadgroupBytes":0})
    };
    let pipelines = |kernels: &[Kernel], maximum: u32| {
        let rows = kernels.iter().enumerate().map(|(id,k)| json!({
            "asset":k.asset,"kernel":k.kernel,"id":id,"passed":true,"pipelineMaxThreads":1024,
            "requirements":limits(k.thread_group.into_iter().product::<u32>())
        })).collect::<Vec<_>>();
        json!({
            "device":"test","msl":"2.3","physicalM1":false,"apple7OrLater":true,"bcCompression":true,
            "unifiedMemory":true,"systemMemoryBytes":1,"apple7Ceilings":limits(1024),"observedMaxima":limits(maximum),
            "total":rows.len(),"passed":rows.len(),"pipelines":rows
        })
    };
    let dispatch = workloads.map(|(name,threads,extent,groups)|
        json!({"kernel":name,"threads":threads,"extent":extent,"groups":groups}));
    let crest = ["flat", "constant", "layered", "sloped"]
        .map(|case| json!({"case":case,"vectors":64,"maxAbsError":0.001}));
    let fft = [8,16,32,64,128,256,512].map(|size|
        json!({"size":size,"cascades":16,"staticThreadgroupBytes":0,"vectors":size*size*16,"maxAbsError":0.0005}));
    let value = json!({
        "pipelines":pipelines(&programs.game,512),
        "engine":pipelines(&programs.engine,1024),
        "dispatch":{"device":"test","msl":"2.3","passed":dispatch},
        "crest":{"device":"test","msl":"2.3","tolerance":0.002,"passed":crest},
        "fft":{"device":"test","msl":"2.3","tolerance":0.001,"passed":fft},
    });
    (programs, value)
}

#[test]
fn device_proof_requires_complete_and_consistent_results() -> Result<()> {
    let (programs, value) = cases();
    let check = |data: Value| serde_json::from_value::<report::Reports>(data)?.validate(&programs);
    let summary = check(value.clone())?;
    assert_eq!(summary["metalThreads"], 512);
    assert_eq!(summary["crest"]["vectors"], 256);
    assert_eq!(summary["fft"]["vectors"], 5_592_064);
    for (field, bad) in [
        ("/pipelines/bcCompression", json!(false)),
        ("/pipelines/pipelines/1/kernel", json!("unknown")),
        ("/pipelines/observedMaxima/threadsPerGroup", json!(16)),
        ("/engine/pipelines/0/pipelineMaxThreads", json!(64)),
        ("/engine/passed", json!(0)),
        ("/dispatch/passed/0/groups/0", json!(2)),
        ("/dispatch/passed/2/extent/0", json!(32)),
        ("/crest/device", json!("other GPU")),
        ("/crest/passed/1/case", json!("flat")),
        ("/crest/passed/1/maxAbsError", json!(0.003)),
        ("/fft/passed/3/vectors", json!(1)),
        ("/fft/tolerance", json!(0.1)),
    ] {
        let mut modified = value.clone();
        *modified
            .pointer_mut(field)
            .context("missing synthetic field")? = bad;
        assert!(check(modified).is_err(), "accepted {field}");
    }
    Ok(())
}

#[test]
#[ignore = "set UNITY_AUDIT_DATA and FOY_AUDIT_REFERENCE to compare an existing hardware run offline"]
fn compare_hardware_inventory() -> Result<()> {
    let input = |key| {
        std::env::var_os(key)
            .map(std::path::PathBuf::from)
            .with_context(|| format!("set {key}"))
    };
    let data = input("UNITY_AUDIT_DATA")?;
    let reference = input("FOY_AUDIT_REFERENCE")?;
    let work = tempfile::tempdir()?;
    let dir = work.path().join("compute");
    let programs = audit::extract(&data, &dir)?;
    let read =
        |file: &Path| -> Result<Value> { Ok(serde_json::from_slice(&std::fs::read(file)?)?) };
    for file in ["programs.json", "engine/programs.json"] {
        let generated = read(&dir.join(file))?;
        let expected = read(&reference.join("compute").join(file))?;
        ensure!(generated == expected, "inventory mismatch for {file}");
    }
    let mut reports = json!({});
    for name in ["pipelines", "engine", "dispatch", "crest", "fft"] {
        reports[name] = read(&reference.join(format!("{name}.json")))?;
    }
    let summary = serde_json::from_value::<report::Reports>(reports)?.validate(&programs)?;
    eprintln!(
        "Matched kernel inventory for {} pipelines and {} engine pipelines",
        summary["pipelines"]["passed"], summary["engine"]["passed"]
    );
    Ok(())
}
