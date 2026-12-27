//! End-to-end test of the actual binaries on a game-independent SM5 project.
mod draws;

use std::{env, os::unix::fs::PermissionsExt, path::PathBuf, process::Command};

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

// An inputless vertex at the center of the target and an opaque black output.
#[rustfmt::skip]
const VERTEX: &[u32] = &[
    0x04000067, 0x001020f2, 0, 1,
    0x08000036, 0x001020f2, 0, 0x4002, 0, 0, 0, 1f32.to_bits(),
];
#[rustfmt::skip]
const FRAGMENT: &[u32] = &[
    0x03000065, 0x001020f2, 0,
    0x08000036, 0x001020f2, 0, 0x4002, 0, 0, 0, 1f32.to_bits(),
];

fn program(vertex: bool, body: &[u32]) -> Result<Vec<u8>> {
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
    let bytes = dxbc::build_dxbc(&[
        write_signature(*b"ISGN", &[]),
        write_signature(*b"OSGN", &[output]),
        instructions(if vertex { 0x10050 } else { 0x50 }, body),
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

fn graphics(name: &str, vs: &[u32], ps: &[u32], parameters: [Parameters; 2]) -> Result<Shader> {
    let stage = |gpu_program_type, blob_index| SerializedProgram {
        player_sub_programs: vec![vec![SerializedPlayerSubProgram {
            gpu_program_type,
            blob_index,
            ..Default::default()
        }]],
        parameter_blob_indices: vec![vec![2 + blob_index]],
        ..Default::default()
    };
    let mut object = Shader {
        platforms: vec![D3D11],
        stage_counts: vec![1],
        ..Default::default()
    };
    object.parsed_form.name = format!("Synthetic/{name}");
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
        program(true, vs)?,
        program(false, ps)?,
        parameters[0].encode()?,
        parameters[1].encode()?,
    ];
    Table {
        segmented: true,
        records,
    }
    .replace_expanded_d3d(&mut object)?;
    Ok(object)
}

#[test]
fn unity_sampler_bits_are_checked_before_emission() -> Result<()> {
    let bytes = dxbc::build_dxbc(&[instructions(
        0x50050,
        &[
            0x0400009b, 8, 1, 1, 0x0300085a, 0x106000, 4, 0x0300005a, 0x106000, 7,
        ],
    )]);
    let emit = |state| crate::translation::translate_compute(&bytes, [(4, state)].into());
    let sampler = emit(256 | 2 | (1 << 2) | (2 << 4))?.context("missing compute shader")?;
    assert!(sampler.msl.contains("constexpr sampler s4(compare_func::greater_equal, filter::linear, mip_filter::linear, s_address::clamp_to_edge, t_address::mirrored_repeat, r_address::repeat)"));
    assert!(!sampler.bindings.contains_key("s4"));
    assert_eq!(sampler.bindings["s7"], 0);
    for state in [0, 259, 256 | 12, 256 | 48, 256 | 192, 768] {
        assert!(
            emit(state).is_err(),
            "accepted invalid sampler state {state}"
        );
    }
    Ok(())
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
fn survey_separates_empty_kernel_slots_from_malformed_bytecode() -> Result<()> {
    use crate::corpus::{self, Payload};
    for width in [0, 1] {
        let temp = tempfile::tempdir()?;
        let mut shader = compute_shader();
        shader.variants[0].kernels[0]
            .unique_variants
            .push(ComputeShaderKernel {
                thread_group_size: vec![width; 3],
                ..Default::default()
            });
        let file = installation(temp.path(), &[], Some(shader))?;
        let mut count = 0;
        let result = corpus::scan(&[file], |program| {
            assert!(matches!(program, Payload::Dxbc(Some(Stage::Compute), _)));
            count += 1;
            Ok(())
        });
        assert_eq!(count, 1);
        if width == 0 {
            assert_eq!(result?.empty_kernels, 1);
        } else {
            assert!(result.is_err());
        }
    }
    Ok(())
}

fn installation(
    root: &Path,
    shaders: &[Shader],
    compute: Option<ComputeShader>,
) -> Result<PathBuf> {
    let data = root.join("Windows/Test_Data");
    project(&data)?;
    let version = UnityVersion::new(2022, 3, 18);
    let provider = TpkTypeTreeBlob::embedded();
    let offsets = CommonOffsetMap::default();
    let mut file = SerializedFileBuilder::new(&version, &provider, &offsets, false);
    for (index, shader) in shaders.iter().enumerate() {
        file.add_object_at(400 + i64::try_from(index)?, shader)?;
    }
    if let Some(kernel) = compute {
        file.add_object_at(101, &kernel)?;
    }
    let asset = data.join("resources.assets");
    fs::write(&asset, file.write_vec()?)?;
    fs::set_permissions(&asset, fs::Permissions::from_mode(0o444))?;
    Ok(asset)
}

fn cli() -> Result<PathBuf> {
    env::var_os("UNITY_MAC_TEST_CLI")
        .map(PathBuf::from)
        .context("run make test-native")
}

#[test]
#[ignore = "make test-native builds the isolated HLSLcc worker"]
fn rejects_invalid_worker_requests_before_translation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let invalid = temp.path().join("input.dxbc");
    let mut bytes = [0; 32];
    bytes[..4].copy_from_slice(b"DXBC");
    fs::write(&invalid, bytes)?;
    let worker = cli()?.with_file_name("unity-hlslcc");
    for (stage, args, expected) in [
        ("compute", vec![], "container size"),
        ("graphics", vec!["0x12z"], "numeric argument"),
        ("graphics", vec!["0x1", "3:3:4:1"], "out of range"),
        ("graphics", vec!["0x1", "3:3:2:1", "3:3:2:0"], "duplicate"),
        ("unknown", vec![], "usage"),
    ] {
        let out = Command::new(&worker)
            .arg(stage)
            .arg(&invalid)
            .args(args)
            .output()?;
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains(expected));
    }
    Ok(())
}

fn invoke(root: &Path, args: &[&str]) -> Result<serde_json::Value> {
    let output = Command::new(cli()?)
        .current_dir(root)
        .env("PATH", "/nonexistent")
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "{args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[test]
#[ignore = "make test-native builds and exercises the isolated HLSLcc worker"]
fn converts_a_read_only_installation_without_external_interpreters() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let shader = graphics("Constant", VERTEX, FRAGMENT, Default::default())?;
    let asset = installation(&root, &[shader], Some(compute_shader()))?;
    let bytes = fs::read(&asset)?;
    let run = |args: &[&str]| invoke(&root, args);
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
    let receipt = root.join("first/shader-pack.json");
    let mut manifest: serde_json::Value = serde_json::from_slice(&fs::read(&receipt)?)?;
    assert!(manifest.get("profile").is_none());
    manifest["profile"] = serde_json::json!({});
    fs::write(&receipt, manifest.to_string())?;
    assert!(run(&["verify", "first"]).is_err());
    manifest["profile"] = serde_json::Value::Null;
    fs::write(&receipt, manifest.to_string())?;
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
    // Both stage caches must be isolated from the default build.
    let hybrid = run(&[
        "build",
        "Windows",
        "--backend",
        "hybrid",
        "-o",
        "mixed",
        "--cache",
        "cache",
    ])?;
    assert_eq!(hybrid["cache_hits"], 0);
    assert_ne!(first["summary"]["plan"], hybrid["summary"]["plan"]);
    assert_eq!(hybrid["render_pipeline_requests"], 1);
    assert_eq!(hybrid["packed_sources_verified"], true);
    let plan = run(&["plan", "Windows", "--backend", "hybrid"])?;
    assert_eq!(plan, hybrid["summary"]);
    let cached = run(&[
        "compile",
        "Windows",
        "--backend",
        "hybrid",
        "--cache",
        "cache",
    ])?;
    assert_eq!(cached["cache_hits"], 3);
    // Rust must be independent of both native jobs and the worker's location.
    let rust = run(&[
        "build",
        "Windows",
        "--backend",
        "rust",
        "--tools",
        "absent",
        "-o",
        "rust",
        "--cache",
        "cache",
    ])?;
    assert_eq!(rust["cache_hits"], 0);
    assert_ne!(rust["summary"]["plan"], hybrid["summary"]["plan"]);
    assert_eq!(rust["packed_sources_verified"], true);
    assert_eq!(
        run(&["verify", "rust", "--source", "Windows"])?["verified"],
        true
    );
    assert_eq!(fs::read(&asset)?, bytes);
    assert!(asset.metadata()?.permissions().readonly());
    Ok(())
}
