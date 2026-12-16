//! Synthetic materials and scenes exercise the player protocol without game files.

use super::*;
use crate::{
    blob::{FRAGMENT, METAL, VERTEX},
    schema::{
        ChannelInfo, Mesh, PackedBitVector, PackedFloatVector, SerializedPass,
        SerializedPlayerSubProgram, SerializedSubShader, Shader, SubMesh,
    },
};
use layout::Layout;
use scene::Slot;
use variants::{Lighting, Material, Mode, Passes};

fn shader(tag: &str, names: &[&str], vs: &[&[u16]], fs: &[&[u16]]) -> Shader {
    let tier = |kind: u32, rows: &[&[u16]]| {
        rows.iter()
            .map(|keys| SerializedPlayerSubProgram {
                gpu_program_type: kind as i8,
                keyword_indices: keys.to_vec(),
                ..Default::default()
            })
            .collect()
    };
    let mut pass = SerializedPass::default();
    pass.state.tags.tags.insert("LIGHTMODE".into(), tag.into());
    pass.prog_vertex.player_sub_programs.push(tier(VERTEX, vs));
    pass.prog_fragment
        .player_sub_programs
        .push(tier(FRAGMENT, fs));
    let mut shader = Shader::default();
    shader.platforms.push(METAL);
    shader.parsed_form.name = "Shared".into();
    shader.parsed_form.keyword_names = names.iter().map(|s| s.to_string()).collect();
    shader.parsed_form.sub_shaders.push(SerializedSubShader {
        passes: vec![pass],
        ..Default::default()
    });
    shader
}

fn material(keywords: &[&str], disabled: &[&str]) -> Result<Material> {
    Ok(serde_json::from_value(serde_json::json!({
        "m_Shader": {"m_PathID": 1, "m_FileID": 0},
        "m_ValidKeywords": keywords,
        "m_EnableInstancingVariants": false,
        "disabledShaderPasses": disabled,
    }))?)
}

#[test]
fn forward_pass_projects_keywords_per_stage_and_respects_disabled_passes() -> Result<()> {
    let lower = shader("", &[], &[&[]], &[&[]]);
    let mut shader = shader(
        "ForwardBase",
        &["DIRECTIONAL", "DETAIL", "SHADOWS_SCREEN"],
        &[&[0], &[0, 1]],
        &[&[0], &[0, 2]],
    );
    shader
        .parsed_form
        .sub_shaders
        .extend(lower.parsed_form.sub_shaders);
    let groups = Passes::collect(shader)?;
    let light = Lighting {
        receive: true,
        ..Default::default()
    };
    let detail = material(&["DETAIL"], &[])?;
    let keys = groups
        .variants(&detail, light)
        .into_iter()
        .map(|v| v.keywords)
        .collect::<Vec<_>>();
    assert_eq!(
        keys,
        [
            vec!["DETAIL", "DIRECTIONAL"],
            vec!["DETAIL", "DIRECTIONAL", "SHADOWS_SCREEN"]
        ]
    );
    assert!(
        groups
            .variants(&material(&[], &["ForwardBase"])?, light)
            .is_empty()
    );
    assert!(
        groups
            .variants(&detail, Lighting { cast: 3, ..light })
            .is_empty()
    );
    Ok(())
}

#[test]
fn no_cross_tier_matches_or_unchecked_keyword_indices() -> Result<()> {
    let mut shader = shader("", &[], &[&[]], &[&[]]);
    let pass = &mut shader.parsed_form.sub_shaders[0].passes[0];
    pass.prog_vertex.player_sub_programs.push(vec![]);
    pass.prog_fragment.player_sub_programs.insert(0, vec![]);
    let groups = Passes::collect(shader.clone())?;
    assert!(
        groups
            .variants(&Material::default(), Lighting::default())
            .is_empty()
    );
    shader.parsed_form.sub_shaders[0].passes[0]
        .prog_vertex
        .player_sub_programs[0][0]
        .keyword_indices
        .push(0);
    assert!(Passes::collect(shader).is_err());
    Ok(())
}

#[test]
fn shadow_variants_include_required_keywords_and_lod_fallback() -> Result<()> {
    let groups = Passes::collect(shader(
        "ShadowCaster",
        &[
            "SHADOWS_DEPTH",
            "FIXED",
            "LOD_FADE_PERCENTAGE",
            "LOD_FADE_CROSSFADE",
        ],
        &[&[0, 2], &[0, 3]],
        &[&[0, 1]],
    ))?;
    let material = Material::default();
    let mut light = Lighting::default();
    assert!(groups.variants(&material, light).is_empty());
    light.cast = 3;
    let variants = groups.variants(&material, light);
    assert_eq!(variants.len(), 1);
    let shadow = variants.first().context("missing shadow pass")?;
    assert_eq!(shadow.mode.number(), 8);
    assert_eq!(
        shadow.keywords,
        ["FIXED", "LOD_FADE_PERCENTAGE", "SHADOWS_DEPTH"]
    );
    Ok(())
}

#[test]
fn point_and_spot_lights_enable_only_supported_additive_variants() -> Result<()> {
    let rows: &[&[u16]] = &[&[0], &[1], &[0, 2]];
    let groups = Passes::collect(shader(
        "ForwardAdd",
        &["POINT", "SPOT", "PROCEDURAL_INSTANCING_ON"],
        rows,
        rows,
    ))?;
    let mut light = Lighting::default();
    assert!(groups.variants(&Material::default(), light).is_empty());
    light.point = true;
    assert!(
        groups
            .variants(&material(&["PROCEDURAL_INSTANCING_ON"], &[])?, light)
            .is_empty()
    );
    light.spot = true;
    assert_eq!(groups.variants(&Material::default(), light).len(), 2);
    Ok(())
}

fn simple_mesh() -> Mesh {
    let mut mesh = Mesh::default();
    mesh.sub_meshes.push(SubMesh::default());
    mesh.vertex_data.channels.push(ChannelInfo {
        dimension: 3,
        ..Default::default()
    });
    mesh
}

#[test]
fn vertex_streams_preserve_precision_and_reject_misaligned_channels() {
    let mut mesh = simple_mesh();
    mesh.vertex_data.channels.push(ChannelInfo {
        dimension: 0x34,
        format: 1,
        offset: 12,
        stream: 0,
    });
    assert_eq!(
        Layout::from_mesh(mesh.clone()).map(|l| l.packed),
        Ok("0000030001010400".into())
    );
    mesh.vertex_data.channels[1].offset = 13;
    assert!(Layout::from_mesh(mesh.clone()).is_err());
    mesh.vertex_data.channels[1].stream = 1;
    assert_eq!(Layout::from_mesh(mesh).err(), Some("multiple_streams"));
}

#[test]
fn compressed_layout_requires_complete_static_geometry() {
    let floats = |n| PackedFloatVector {
        num_items: n,
        bit_size: 8,
        data: vec![0; n as usize],
        ..Default::default()
    };
    let bits = |n| PackedBitVector {
        num_items: n,
        bit_size: 1,
        data: vec![0; (n as usize).div_ceil(8)],
    };
    let mut mesh = simple_mesh();
    mesh.sub_meshes[0].index_count = 6;
    mesh.mesh_compression = 1;
    mesh.vertex_data.channels = vec![ChannelInfo::default(); 14];
    let packed = &mut mesh.compressed_mesh;
    packed.vertices = floats(15);
    packed.normals = floats(10);
    packed.normal_signs = bits(5);
    packed.tangents = floats(10);
    packed.tangent_signs = bits(10);
    packed.uv_info = 0x55;
    packed.uv = floats(20);
    packed.triangles = bits(6);
    assert_eq!(
        Layout::from_mesh(mesh.clone()).map(|l| l.packed),
        Ok("0000030001000300020004000400020005000200".into())
    );
    let mut skinned = mesh.clone();
    skinned.bone_name_hashes.push(42);
    assert!(Layout::from_mesh(skinned).is_err());
    mesh.compressed_mesh.tangent_signs.data.pop();
    assert_eq!(Layout::from_mesh(mesh).err(), Some("compressed_mesh"));
}

fn source(id: i64) -> Source {
    Source {
        file: "a.assets".into(),
        id,
    }
}

#[test]
fn resource_identity_ranking_and_scene_masks_are_independent_of_shader_names() -> Result<()> {
    let mut catalog = Catalog::default();
    catalog
        .meshes
        .insert(source(1), Layout::from_mesh(simple_mesh()));
    for id in 2..=3 {
        catalog
            .materials
            .insert(source(id), (source(id + 2), Material::default()));
        let mut shader = shader("", &[], &[&[]], &[&[]]);
        shader.parsed_form.sub_shaders[0]
            .passes
            .extend_from_within(..);
        catalog
            .shaders
            .insert(source(id + 2), Passes::collect(shader)?);
    }
    let slot = |id, enabled| Slot {
        mesh: source(1),
        material: source(id),
        enabled,
        lighting: Lighting::default(),
    };
    let scenes = [
        Scene::from([(slot(2, false), 100), (slot(3, true), 1)]),
        Scene::new(),
        Scene::from([(slot(3, true), 2)]),
    ];
    let mut report = Report {
        scenes: scenes.len(),
        ..Default::default()
    };
    let rows = rank(&scenes, &catalog, &mut report)?;
    let sources = || rows.keys().map(|row| row.source).collect();
    assert!(
        slots(
            ["a.assets", "A.assets"].into_iter(),
            sources(),
            "warm",
            &mut report
        )
        .is_err()
    );
    let keys = slots(["A.assets"].into_iter(), sources(), "warm", &mut report)?;
    let plan = encode(&rows, &keys, &mut report)?;
    assert_eq!(
        plan,
        "5\t0\tShared\t00000300\t\t0001\n1\t0\tShared\t00000300\t\t0000\n"
    );
    assert_eq!(report.scene_rows, [2, 0, 1]);
    assert_eq!(report.shader_names, 1);
    assert_eq!(report.shader_resources.len(), 2);
    assert_eq!(
        serde_json::to_value(&report)?["shader_resources"],
        serde_json::json!([{"m_FileID":1,"m_PathID":4},{"m_FileID":1,"m_PathID":5}]),
    );
    assert_eq!(
        report.shader_resources[0],
        ("warm/0000".into(), "a.assets".into(), 4)
    );
    assert_eq!(report.covered_references, 103);
    assert_eq!(report.disabled_only_rows, 1);
    Ok(())
}

#[test]
fn malformed_names_keywords_and_utf16_overflow_are_rejected() -> Result<()> {
    let src = source(1);
    let encode_row = |name: &str, keywords| {
        let row = Row {
            source: &src,
            name,
            layout: "00000300",
            variant: Variant {
                mode: Mode::Always,
                keywords,
            },
        };
        let rows = Rows::from([(
            row,
            Weight {
                scenes: 1,
                ..Weight::default()
            },
        )]);
        encode(&rows, &BTreeMap::from([(&src, 0)]), &mut Report::default())
    };
    assert!(encode_row("A\tB", vec![]).is_err());
    assert!(encode_row("A", vec!["bad keyword".into()]).is_err());
    let overhead = encode_row("a", vec![])?.len() - 2;
    let limit = "é".repeat(MAX_LINE - overhead);
    assert!(encode_row(&limit, vec![]).is_ok());
    assert!(encode_row(&(limit + "x"), vec![]).is_err());
    Ok(())
}
