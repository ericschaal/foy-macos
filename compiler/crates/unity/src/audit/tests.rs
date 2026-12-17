use super::*;

#[test]
fn empty_game_inventory_is_explicit() -> Result<()> {
    let work = tempfile::tempdir()?;
    assert!(manifest(work.path(), Vec::new())?.is_empty());
    assert_eq!(fs::read(work.path().join("programs.json"))?, b"[]");
    Ok(())
}

fn sample(group: [u16; 3]) -> ComputeShaderKernel {
    let mut code = [0xdeadcafeu32, 1, 20]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    code.extend(group.into_iter().chain([1]).flat_map(u16::to_le_bytes));
    code.extend(b"kernel void computeMain() {}\0");
    ComputeShaderKernel {
        code,
        thread_group_size: group.into_iter().map(u32::from).collect(),
        ..Default::default()
    }
}

#[test]
fn checks_dimensions_size_and_code_without_trimming() -> Result<()> {
    let mut valid = sample([32, 32, 1]);
    let (group, bytes) = program(&valid)?;
    assert_eq!(group, [32, 32, 1]);
    assert_eq!(bytes.last(), Some(&0));
    for shape in [[0, 1, 1], [32, 33, 1], [u16::MAX; 3]] {
        assert!(program(&sample(shape)).is_err());
    }
    valid.thread_group_size[0] = 4;
    assert!(program(&valid).is_err());
    valid.thread_group_size[0] = 32;
    valid.code[8] = 10;
    assert!(program(&valid).is_err());
    valid.code.truncate(8);
    assert!(program(&valid).is_err());
    Ok(())
}

#[test]
fn preserves_packed_append_slots_and_rejects_ambiguous_names() -> Result<()> {
    let mut shader = sample([64, 1, 1]);
    let mut entry = ComputeShaderResource {
        name: "items".into(),
        bind_point: 0x80003,
        ..Default::default()
    };
    shader.out_buffers.push(entry.clone());
    entry.name = "input".into();
    entry.bind_point = 2;
    entry.sampler_bind_point = 3;
    shader.textures.push(entry.clone());
    let slots = serde_json::to_value(Bindings::read(&shader)?)?;
    assert_eq!(slots["outBuffers"]["items"], 0x80003);
    assert_eq!(slots["samplers"]["input"], 3);
    shader.textures.push(entry);
    assert!(Bindings::read(&shader).is_err());
    Ok(())
}

#[test]
#[ignore = "set UNITY_AUDIT_DATA to a converted player's Resources/Data directory"]
fn converted_compute_inventory() -> Result<()> {
    let data = std::env::var_os("UNITY_AUDIT_DATA").context("missing UNITY_AUDIT_DATA")?;
    let work = tempfile::tempdir()?;
    let folder = work.path().join("compute");
    let programs = extract(Path::new(&data), &folder)?;
    for (root, kernels) in [
        (&folder, &programs.game),
        (&folder.join("engine"), &programs.engine),
    ] {
        let rows: Vec<serde_json::Value> =
            serde_json::from_slice(&fs::read(root.join("programs.json"))?)?;
        assert_eq!(rows.len(), kernels.len());
        for (i, row) in rows.iter().enumerate() {
            let source = fs::read(root.join(format!("{i}.metal")))?;
            assert_eq!(row["sha256"], Digest::of(&source).to_string());
        }
    }
    eprintln!(
        "{} player and {} engine compute programs",
        programs.game.len(),
        programs.engine.len()
    );
    Ok(())
}
