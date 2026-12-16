//! End-to-end test of the actual binaries on a game-independent SM5 project.
use std::{env, os::unix::fs::PermissionsExt, process::Command};

use anyhow::{Context, ensure};
use dxbc::chunks::signature::{SignatureElement, write_signature};

use super::*;
use crate::{
    compute,
    schema::{
        ComputeShader, ComputeShaderKernel, ComputeShaderKernelParent, ComputeShaderPlatformVariant,
    },
};

impl ClassIdType for ComputeShader {
    const CLASS_ID: ClassId = ClassId::ComputeShader;
}

fn instructions(version: u32, body: &[u32]) -> WritableChunk {
    let count = body.len() as u32 + 3;
    let words = [version, count]
        .into_iter()
        .chain(body.iter().copied())
        .chain([0x0100003e]); // ret
    WritableChunk {
        fourcc: *b"SHEX",
        data: words.flat_map(u32::to_le_bytes).collect(),
    }
}

fn program(vertex: bool) -> Result<Vec<u8>> {
    let output = SignatureElement {
        semantic_name: if vertex { "SV_Position" } else { "SV_Target" }.into(),
        semantic_index: 0,
        system_value: u32::from(vertex),
        component_type: 3,
        register: 0,
        mask: 15,
        rw_mask: 0,
        stream: None,
        min_precision: None,
    };
    // Declare o0 and write a literal float4. No vertex attributes are needed.
    let mut body = if vertex {
        vec![0x04000067, 0x001020f2, 0, 1]
    } else {
        vec![0x03000065, 0x001020f2, 0]
    };
    body.extend([0x08000036, 0x001020f2, 0, 0x4002, 0, 0, 0, 1f32.to_bits()]);
    let bytes = dxbc::build_dxbc(&[
        write_signature(*b"ISGN", &[]),
        write_signature(*b"OSGN", &[output]),
        instructions(if vertex { 0x10050 } else { 0x50 }, &body),
    ]);
    Program {
        kind: if vertex { 16 } else { 18 },
        stats: [0; 4],
        keywords: vec![],
        code: AlignedBytes { bytes },
        tail: vec![0, 0],
    }
    .encode()
}

fn graphics() -> Result<Shader> {
    let stage = |gpu_program_type, blob_index| SerializedProgram {
        player_sub_programs: vec![vec![SerializedPlayerSubProgram {
            gpu_program_type,
            blob_index,
            ..Default::default()
        }]],
        parameter_blob_indices: vec![vec![2]],
        ..Default::default()
    };
    let mut object = Shader {
        platforms: vec![D3D11],
        stage_counts: vec![1],
        ..Default::default()
    };
    object.parsed_form.name = "Synthetic/Constant".into();
    object.parsed_form.sub_shaders.push(SerializedSubShader {
        passes: vec![SerializedPass {
            program_mask: 6,
            prog_vertex: stage(16, 0),
            prog_fragment: stage(18, 1),
            ..Default::default()
        }],
        ..Default::default()
    });
    let records = vec![
        program(true)?,
        program(false)?,
        Parameters::default().encode()?,
    ];
    Table {
        segmented: true,
        records,
    }
    .replace_expanded_d3d(&mut object)?;
    Ok(object)
}

fn compute_shader() -> ComputeShader {
    let code = dxbc::build_dxbc(&[instructions(0x50050, &[0x0400009b, 8, 1, 1])]);
    let kernel = ComputeShaderKernel {
        code,
        thread_group_size: vec![8, 1, 1],
        ..Default::default()
    };
    let parent = ComputeShaderKernelParent {
        name: "Empty".into(),
        unique_variants: vec![kernel],
        ..Default::default()
    };
    ComputeShader {
        name: "Synthetic".into(),
        variants: vec![ComputeShaderPlatformVariant {
            target_renderer: compute::D3D11,
            kernels: vec![parent],
            ..Default::default()
        }],
    }
}

#[test]
#[ignore = "make test-native builds and exercises the C++ translators"]
fn converts_a_read_only_installation_without_external_interpreters() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let data = root.join("Windows/Test_Data");
    project(&data)?;
    let version = UnityVersion::new(2022, 3, 18);
    let provider = TpkTypeTreeBlob::embedded();
    let offsets = CommonOffsetMap::default();
    let mut file = SerializedFileBuilder::new(&version, &provider, &offsets, false);
    file.add_object_at(400, &graphics()?)?;
    file.add_object_at(101, &compute_shader())?;
    let bytes = file.write_vec()?;
    let asset = data.join("resources.assets");
    fs::write(&asset, &bytes)?;
    fs::set_permissions(&asset, fs::Permissions::from_mode(0o444))?;
    let binary = env::var_os("UNITY_MAC_TEST_CLI").context("run make test-native")?;
    let run = |args: &[&str]| -> Result<serde_json::Value> {
        let output = Command::new(&binary)
            .current_dir(&root)
            .env("PATH", "/nonexistent")
            .args(args)
            .output()?;
        ensure!(
            output.status.success(),
            "{args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(serde_json::from_slice(&output.stdout)?)
    };
    let first = run(&["build", "Windows", "-o", "first", "--cache", "cache"])?;
    assert_eq!(first["cache_hits"], 0);
    assert_eq!(first["summary"]["placements"], 3);
    assert_eq!(first["render_pipeline_requests"], 1);
    let second = run(&[
        "build",
        "Windows/Test_Data",
        "-o",
        "second",
        "--cache",
        "cache",
        "-j",
        "1",
    ])?;
    assert_eq!(second["cache_hits"], 3);
    let mut verify = vec![
        "verify",
        "first",
        "--source",
        "Windows",
        "--against",
        "second",
    ];
    if env::var_os("UNITY_MAC_TEST_GPU").is_some() {
        verify.push("--gpu");
    }
    let report = run(&verify)?;
    assert_eq!(report["verified"], true);
    if verify.contains(&"--gpu") {
        assert_eq!(report["metal_programs_checked"], 3);
        assert_eq!(report["render_pipelines_linked"], 1);
    }
    assert_eq!(fs::read(&asset)?, bytes);
    assert!(asset.metadata()?.permissions().readonly());
    Ok(())
}
