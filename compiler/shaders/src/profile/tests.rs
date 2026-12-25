use super::*;
use serde_json::json;

#[test]
fn captures_must_match_the_measured_pipeline_device_and_draw_count() -> Result<()> {
    let hash = Digest::of(b"fragment");
    let mut profile = Profile {
        version: 1,
        capture_sha256: Digest::of(b"trace"),
        device: "GPU".into(),
        summary: String::new(),
        gpu_ms: 2.,
        recollected: false,
        profiled_state: "default".into(),
        cores: String::new(),
        encoders: 3,
        commands: 3,
        timeline_percent: BTreeMap::new(),
        bandwidth_gib_s: BTreeMap::new(),
        shaders: [Stage::Fragment, Stage::Vertex]
            .map(|stage| Shader {
                stage,
                symbol: "xlatMtlMain".into(),
                pipeline: format!("@rps0 \"{hash}\""),
                cost_pct: 50.,
                invocations: 3,
                counters: BTreeMap::new(),
            })
            .into(),
    };
    let (vs, fs) = profile.verify_draw("GPU", 3, hash)?;
    assert_eq!((vs.stage, fs.stage), (Stage::Vertex, Stage::Fragment));
    profile.shaders.reverse();
    assert!(profile.verify_draw("GPU", 3, hash).is_ok());
    assert!(profile.verify_draw("other", 3, hash).is_err());
    assert!(profile.verify_draw("GPU", 2, hash).is_err());
    assert!(profile.verify_draw("GPU", 3, Digest::of(b"other")).is_err());
    profile.shaders[0].invocations = 1;
    assert!(profile.verify_draw("GPU", 3, hash).is_err());
    profile.shaders.pop();
    assert!(profile.verify_draw("GPU", 3, hash).is_err());
    Ok(())
}

#[test]
fn only_an_explicitly_inconsistent_measurement_is_recoverable() -> Result<()> {
    let mut t = json!({"GPU time":"2.00 ms", "Consistent state":"yes", "Overlap":"yes"});
    let parse = |v: &Value| timeline(std::slice::from_ref(v)).map(|t| t.map(|(_, ms)| ms));
    assert_eq!(parse(&t)?, Some(2.));
    t["Consistent state"] = json!("no");
    assert_eq!(parse(&t)?, None);
    for (field, invalid) in [
        ("GPU time", "0 ms"),
        ("GPU time", "NaN ms"),
        ("Overlap", "no"),
        ("Consistent state", "unknown"),
    ] {
        let mut bad = t.clone();
        bad[field] = json!(invalid);
        assert!(parse(&bad).is_err());
    }
    assert!(timeline(&[]).is_err());
    assert!(timeline(&[t.clone(), t]).is_err());
    Ok(())
}

#[test]
fn complete_list_requires_distinct_shader_ids() -> Result<()> {
    let a = json!({"name":"frag7"});
    let b = json!({"name":"vert10"});
    let mut docs = vec![json!({"totalCount":2,"children":[a]})];
    let select = |s: &str| stage(s).is_ok();
    assert!(table(&docs, select).is_err());
    docs.push(json!({"totalCount":2,"children":[a,b]}));
    assert_eq!(ids(table(&docs, select)?)?, ["frag7", "vert10"]);
    assert!(ids(&[a.clone(), a]).is_err());
    for name in ["frag", "comp1 --all", "vert1\nexit", "frag32768", "meta3"] {
        assert!(ids(&[json!({"name":name})]).is_err());
    }
    docs.push(json!({"totalCount":1,"children":[b]}));
    assert!(table(&docs, select).is_err());
    Ok(())
}

#[test]
fn details_must_match_the_shader_row() -> Result<()> {
    let row = json!({"name":"frag3","values":[
        {"type":"string","value":"f1234567890"},{"type":"string","value":"@rps8 terrain"},
        {"type":"percentage","value":7.1844},{"type":"string","value":"2"}]});
    let info = json!({"Stage":"fragment","Cost":"7.18%","Invocations":"2","ALU":"12",
        "Instructions":"43","Temp registers":"34","Uniform registers":"3","Texture reads":"5",
        "Texture writes":"0","Spilled bytes":"8","SIMD groups":"32"});
    let fragment = shader(&row, &info)?;
    assert_eq!(fragment.counters["Spilled bytes"], 8);
    assert_eq!(fragment.cost_pct, 7.1844);
    let mut unsampled = info.clone();
    unsampled
        .as_object_mut()
        .context("missing info")?
        .remove("SIMD groups");
    assert!(shader(&row, &unsampled).is_err());
    let mut zero = row.clone();
    zero["values"][2]["value"] = json!(0);
    unsampled["Cost"] = json!("0.00%");
    assert!(
        !shader(&zero, &unsampled)?
            .counters
            .contains_key("SIMD groups")
    );
    for (field, bad) in [
        ("Invocations", "3"),
        ("Cost", "7.19%"),
        ("Stage", "compute"),
        ("Temp registers", "-1"),
    ] {
        let mut changed = info.clone();
        changed[field] = json!(bad);
        assert!(shader(&row, &changed).is_err());
    }
    Ok(())
}
