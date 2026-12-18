//! A second, synthetic Unity project. No game files or GPU are needed.
mod native;
use std::{collections::BTreeMap, fs, path::Path};

use anyhow::Result;
use dxbc::chunks::WritableChunk;
use rabex::{
    UnityVersion,
    files::serializedfile::{CommonOffsetMap, builder::SerializedFileBuilder},
    objects::{ClassId, ClassIdType},
    tpk::TpkTypeTreeBlob,
};
use unity_shader_plan::{
    Digest, GraphicsReflection, InlineSampler, Plan, Product, Reflection, Stage, Tools,
};

use crate::{
    archive::{Archive, Object, Schemas},
    blob::{AlignedBytes, D3D11, METAL, Program, Table},
    inspect,
    params::{Binding, Parameters, SAMPLER},
    prepare, readback,
    schema::{
        SerializedPass, SerializedPlayerSubProgram, SerializedProgram, SerializedSubShader, Shader,
    },
    write_overlay,
};

impl ClassIdType for Shader {
    const CLASS_ID: ClassId = ClassId::Shader;
}

#[test]
fn survey_pairs_only_matching_tiers_and_shared_keywords() -> Result<()> {
    let row = |blob_index, gpu_program_type, keyword_indices| SerializedPlayerSubProgram {
        blob_index,
        gpu_program_type,
        keyword_indices,
        ..Default::default()
    };
    let stage = |tiers: Vec<Vec<_>>| SerializedProgram {
        parameter_blob_indices: tiers.iter().map(|t| vec![0; t.len()]).collect(),
        player_sub_programs: tiers,
        ..Default::default()
    };
    let mut pass = SerializedPass {
        program_mask: crate::passes::GRAPHICS,
        prog_vertex: stage(vec![
            vec![
                row(0, 15, vec![1, 2]),
                row(1, 16, vec![2]),
                row(0, 15, vec![1, 2]),
            ],
            vec![row(1, 16, vec![1])],
        ]),
        prog_fragment: stage(vec![vec![row(2, 17, vec![1, 3]), row(3, 18, vec![3])]]),
        ..Default::default()
    };
    let [a, b, c, d] = [0, 1, 2, 3].map(|i| Digest::of(&[i]));
    let programs = [Some((15, a)), Some((16, b)), Some((17, c)), Some((18, d))];
    let mut pairs = Default::default();
    crate::pipelines::source_pairs(&pass, &programs, &mut pairs)?;
    assert_eq!(pairs, [(a, c), (b, d)].into());
    assert!(crate::pipelines::source_pairs(&pass, &programs[..3], &mut pairs).is_err());
    pass.prog_vertex.player_sub_programs[0][0].blob_index = 2;
    assert!(crate::pipelines::source_pairs(&pass, &programs, &mut pairs).is_err());
    pass.program_mask |= 8;
    crate::pipelines::source_pairs(&pass, &[], &mut pairs)
}

// Both passes share the same bytecode. The second reverses the order of the samplers.
fn shader() -> Result<Shader> {
    let instructions = [0x40, 6, 0x0300005a, 0x00106000, 3, 0x0100003e];
    let bytes = dxbc::build_dxbc(&[
        WritableChunk {
            fourcc: *b"OSGN",
            data: vec![0, 0, 0, 0, 8, 0, 0, 0],
        },
        WritableChunk {
            fourcc: *b"SHDR",
            data: instructions
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect(),
        },
    ]);
    let program = Program {
        kind: 17,
        stats: [0; 4],
        keywords: vec![],
        code: AlignedBytes { bytes },
        tail: vec![0, 0],
    };
    let parameters = |extra| {
        Parameters {
            bindings: vec![Binding {
                kind: SAMPLER,
                index: 3,
                extra,
                ..Default::default()
            }],
            ..Default::default()
        }
        .encode()
    };
    let mut shader = Shader {
        platforms: vec![D3D11],
        stage_counts: vec![1],
        ..Default::default()
    };
    let row = SerializedPlayerSubProgram {
        gpu_program_type: 17,
        ..Default::default()
    };
    let pass = SerializedPass {
        program_mask: 6,
        prog_fragment: SerializedProgram {
            player_sub_programs: vec![vec![row; 3]],
            parameter_blob_indices: vec![vec![1, 2, 1]],
            ..Default::default()
        },
        ..Default::default()
    };
    let mut reversed = pass.clone();
    reversed.prog_fragment.parameter_blob_indices = vec![vec![2, 1, 2]];
    shader.parsed_form.sub_shaders.push(SerializedSubShader {
        passes: vec![pass, reversed],
        ..Default::default()
    });
    Table {
        segmented: false,
        records: vec![program.encode()?, parameters(84)?, parameters(85)?],
    }
    .replace_expanded_d3d(&mut shader)?;
    Ok(shader)
}

fn project(data: &Path) -> Result<()> {
    let version = UnityVersion::new(2022, 3, 18);
    let provider = TpkTypeTreeBlob::embedded();
    let offsets = CommonOffsetMap::default();
    let file = || SerializedFileBuilder::new(&version, &provider, &offsets, false);
    fs::create_dir_all(data.join("Managed"))?;
    fs::write(data.join("Managed/Assembly-CSharp.dll"), [])?;
    fs::write(data.join("globalgamemanagers"), file().write_vec()?)?;
    let mut assets = file();
    let shader = shader()?;
    assets.add_object_at(17, &shader)?;
    assets.add_object_at(29, &shader)?;
    fs::write(data.join("resources.assets"), assets.write_vec()?)?;
    Ok(())
}

#[test]
fn survey_reads_bundled_and_loose_programs_without_extracting_entries() -> Result<()> {
    use crate::corpus::{self, Payload};
    use rabex::files::bundlefile::{BundleFileBuilder, CompressionType};
    let temp = tempfile::tempdir()?;
    let data = temp.path();
    project(data)?;
    let file = data.join("resources.assets");
    let bundle = data.join("player.bundle");
    let mut pack =
        BundleFileBuilder::unityfs(7, &UnityVersion::new(2022, 3, 18)).without_revision();
    pack.add_file("CAB-test", fs::File::open(&file)?)?;
    pack.write_to_file(&bundle, CompressionType::None)?;
    let mut inputs = Vec::new();
    let report = corpus::scan(&[file, bundle.clone()], |program| {
        let Payload::Dxbc(Some(Stage::Fragment), bytes) = program else {
            anyhow::bail!("unexpected shader stage");
        };
        assert!(bytes.starts_with(b"DXBC"));
        inputs.push(Digest::of(bytes));
        Ok(())
    })?;
    assert_eq!((report.files, report.bundles, report.graphics), (2, 1, 4));
    assert_eq!(inputs.len(), 4);
    assert!(inputs.iter().all(|d| *d == inputs[0]));
    assert!(!data.join("CAB-test").exists());
    fs::write(&bundle, b"not a bundle")?;
    assert!(corpus::scan(&[bundle], |_| Ok(())).is_err());
    Ok(())
}

#[test]
fn shared_bytecode_keeps_distinct_sampler_states_after_packing() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let source = root.join("Example_Data");
    let output = root.join("overlay");
    project(&source)?;
    let inspection = inspect(&source, true)?;
    assert_eq!(inspection.round_tripped, 2);
    assert!(inspection.blockers.is_empty());
    let (inventory, code) = prepare(&source)?;
    let plan = Plan::new(
        inventory,
        Tools {
            graphics: Digest::of(b"graphics"),
            compute: Digest::of(b"compute"),
        },
    )?;
    assert_eq!(plan.records(), 4);
    assert_eq!(plan.jobs().len(), 2);
    let mut products = BTreeMap::new();
    let mut digests = BTreeMap::new();
    for (&id, job) in plan.jobs() {
        assert_eq!(job.stage, Stage::Fragment);
        let [InlineSampler(3, state)] = job.samplers.as_slice() else {
            anyhow::bail!("missing sampler")
        };
        let filter = if *state == 84 { "point" } else { "linear" };
        let sampler = format!("sampler_{filter}_clamp_s3");
        assert!(memchr::memmem::find(code.get(job.bytecode)?, sampler.as_bytes()).is_some());
        // Substitute only the external translator for this portable serialization test.
        let product = Product {
            msl: format!("fragment float4 xlatMtlMain() {{ return float4({state}); }}"),
            reflection: Reflection::Graphics(GraphicsReflection {
                point_size: false,
                bindings: vec![],
            }),
        };
        product.validate(job)?;
        digests.insert(id, product.packed_digest(job.stage));
        products.insert(id, product);
    }
    let evidence = plan.evidence(&digests)?;
    let before = fs::read(source.join("resources.assets"))?;
    write_overlay(&source, &output, &plan, &products, None)?;
    evidence.verify(&readback(&output)?)?;
    assert_eq!(before, fs::read(source.join("resources.assets"))?);

    let original = Table::read(&shader()?, D3D11)?;
    let mut result = Archive::open(&output.join("resources.assets"))?;
    result.visit(&Schemas::embedded(), |_, _, obj| {
        let Object::Graphics(shader) = obj else {
            anyhow::bail!("wrong object class")
        };
        assert_eq!(Table::read(&shader, D3D11)?.records, original.records);
        let metal = Table::read(&shader, METAL)?;
        assert_eq!(metal.records.len(), 4);
        for id in [1, 2] {
            assert!(Parameters::parse(&metal.records[id])?.bindings.is_empty());
        }
        let passes = &shader.parsed_form.sub_shaders[0].passes;
        for (i, pass) in passes.iter().enumerate() {
            let stage = &pass.prog_fragment;
            let ids = stage.player_sub_programs[0]
                .iter()
                .map(|p| p.blob_index)
                .collect::<Vec<_>>();
            assert_eq!(ids, [[0, 0, 0, 0, 3, 0], [0, 0, 0, 3, 0, 3]][i]);
            assert_eq!(
                stage.parameter_blob_indices[0],
                [[1, 2, 1, 1, 2, 1], [2, 1, 2, 2, 1, 2]][i]
            );
        }
        Ok(())
    })?;
    Ok(())
}

#[test]
fn incompatible_player_and_bundled_assets_are_reported() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = temp.path().canonicalize()?;
    project(&data)?;
    fs::create_dir(data.join("il2cpp_data"))?;
    fs::create_dir_all(data.join("StreamingAssets/aa"))?;
    let report = inspect(&data, false)?;
    assert_eq!(report.backend, "IL2CPP");
    assert_eq!(report.blockers.len(), 2);
    Ok(())
}
