//! Feed small SM5 programs through the CLI, then draw the Metal programs
//! recovered from the resulting Unity tables, including their packed symbols.
use super::*;
use crate::params::{BUFFER, CONSTANT, TEXTURE};

struct Pair {
    vertex: PathBuf,
    fragment: PathBuf,
}

fn packed(root: &Path, shaders: &[Shader], backend: &str) -> Result<Vec<Pair>> {
    installation(root, shaders, None)?;
    let result = invoke(
        root,
        &[
            "build",
            "Windows",
            "-o",
            "pack",
            "--cache",
            "cache",
            "--backend",
            backend,
        ],
    )?;
    assert_eq!(result["render_pipeline_requests"], shaders.len());
    let source = |key: &Digest| root.join(format!("{key}.metal"));
    let snapshot = crate::snapshot(&root.join("pack"), None, |_, key, bytes| {
        Ok(fs::write(source(&key), bytes)?)
    })?;
    let entries = &snapshot.programs["resources.assets"];
    assert_eq!(entries.len(), shaders.len());
    entries
        .values()
        .map(|programs| {
            let [vertex, fragment] = programs.as_slice() else {
                anyhow::bail!("expected a single packed vertex and fragment pair");
            };
            Ok(Pair {
                vertex: source(vertex),
                fragment: source(fragment),
            })
        })
        .collect()
}

fn draw(probe: &str, paths: &[&Path], mode: Option<&str>) -> Result<Vec<u8>> {
    let output = Command::new(cli()?.with_file_name(probe))
        .args(paths)
        .args(mode)
        .env("MTL_DEBUG_LAYER", "1")
        .env("MTL_SHADER_VALIDATION", "1")
        .env("MTL_SHADER_VALIDATION_REPORT_TO_STDERR", "1")
        .env("MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING", "1")
        .output()?;
    let log = String::from_utf8_lossy(&output.stderr);
    ensure!(output.status.success(), "{probe} failed: {log}");
    let messages = log.to_ascii_lowercase();
    for layer in [
        "metal api validation enabled",
        "metal gpu validation enabled",
    ] {
        ensure!(messages.contains(layer), "{probe} missing {layer}: {log}");
    }
    for error in [
        "invalid metal usage",
        "shader validation error",
        "errors validation",
    ] {
        ensure!(
            !messages.contains(error),
            "{probe} validation failed: {log}"
        );
    }
    Ok(output.stdout)
}

fn sample(state: i32, uv_lod: [f32; 3]) -> Result<Shader> {
    let [u, v, lod] = uv_lod.map(f32::to_bits);
    #[rustfmt::skip]
    let ps = [
        0x0300005a, 0x00106000, 3,                 // dcl_sampler s3
        0x04001858, 0x00107000, 2, 0x5555,         // dcl_resource_texture2d t2
        0x03000065, 0x001020f2, 0,                 // dcl_output o0
        0x0e000048, 0x001020f2, 0, 0x4002, u, v, 0, 0,
        0x00107e46, 2, 0x00106000, 3, 0x4001, lod, // sample_l o0, uv, t2, s3, lod
    ];
    let mut params = Parameters::default();
    params.bindings.push(Binding {
        name: "Ramp".into(),
        kind: TEXTURE,
        index: 2,
        extra: -1,
        texture: 4,
    });
    params.bindings.push(Binding {
        kind: SAMPLER,
        index: 3,
        extra: state,
        ..Default::default()
    });
    graphics("Sample", VERTEX, &ps, [Parameters::default(), params])
}

#[test]
#[ignore = "make test-native or test-gpu"]
fn packed_inline_samplers() -> Result<()> {
    for backend in ["cpp", "hybrid", "rust"] {
        inline_samplers(backend)?;
    }
    Ok(())
}

fn inline_samplers(backend: &str) -> Result<()> {
    // The test texture has a 2x2 red/green ramp and a solid blue mip.
    let clamp = (1 << 2) | (1 << 4) | (1 << 6);
    #[rustfmt::skip]
    let cases = [
        ("point", clamp, [0.375, 0.625, 0.0], [0, 255, 0, 255]),
        ("bilinear", clamp | 1, [0.375, 0.625, 0.0], [64, 191, 0, 255]),
        ("clamp", clamp | 1, [1.25, -0.25, 0.0], [255, 0, 0, 255]),
        ("repeat", 1, [1.25, -0.25, 0.0], [0, 255, 0, 255]),
        ("mirror", (clamp << 1) | 1, [1.75, 1.25, 0.0], [0, 255, 0, 255]),
        ("clamp U, repeat V", 5, [1.25, -0.25, 0.0], [255, 255, 0, 255]),
        ("trilinear", clamp | 2, [0.25, 0.25, 0.25], [0, 0, 64, 255]),
    ];
    let shaders = cases
        .iter()
        .map(|&(_, state, uv, _)| sample(state, uv))
        .collect::<Result<Vec<_>>>()?;
    let temp = tempfile::tempdir()?;
    let pairs = packed(&temp.path().canonicalize()?, &shaders, backend)?;
    assert!(pairs.iter().all(|pair| pair.vertex == pairs[0].vertex));
    if backend != "cpp" {
        assert!(fs::read_to_string(&pairs[0].vertex)?.contains("packVertex("));
        assert!(fs::read_to_string(&pairs[0].fragment)?.contains("constexpr sampler s3("));
    }
    if env::var_os("UNITY_MAC_TEST_GPU").is_some() {
        let mut paths = vec![pairs[0].vertex.as_path()];
        paths.extend(pairs.iter().map(|pair| pair.fragment.as_path()));
        let pixels = draw("sampler_readback", &paths, None)?;
        let (colors, excess) = pixels.as_chunks::<4>();
        assert!(excess.is_empty());
        assert_eq!(colors.len(), cases.len());
        for ((name, _, _, expected), rgba) in cases.iter().zip(colors) {
            assert!(
                rgba.iter().zip(expected).all(|(&a, &b)| a.abs_diff(b) <= 1),
                "{name}: expected {expected:?}, got {rgba:?}"
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "make test-native builds the CLI and the fallback worker"]
fn strict_rust_never_reuses_a_cached_native_fallback() -> Result<()> {
    #[rustfmt::skip]
    let load = [
        0x0100086a,
        0x030000a1, 0x107000, 1, // dcl_resource_raw t1
        0x03000065, 0x1020f2, 0,
        0x070000a5, 0x1020f2, 0, 0x4001, 0, 0x107e46, 1, // ld_raw o0, 0, t1
    ];
    let mut params = Parameters::default();
    params.bindings.push(Binding {
        name: "Bytes".into(),
        kind: BUFFER,
        index: 1,
        ..Default::default()
    });
    let shader = graphics("Raw", VERTEX, &load, [Parameters::default(), params])?;
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    installation(&root, &[shader], None)?;
    let compile = [
        "compile",
        "Windows",
        "--cache",
        "cache",
        "--backend",
        "hybrid",
    ];
    assert_eq!(invoke(&root, &compile)?["cache_hits"], 0);
    assert_eq!(invoke(&root, &compile)?["cache_hits"], 2);
    let output = Command::new(cli()?)
        .current_dir(&root)
        .args([
            "build",
            "Windows",
            "--cache",
            "cache",
            "--backend",
            "rust",
            "--tools",
            "absent",
            "-o",
            "strict",
        ])
        .output()?;
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && error.contains("buffer view lengths"),
        "{error}"
    );
    assert!(!root.join("strict").try_exists()?);
    Ok(())
}

fn storage() -> Result<[Shader; 2]> {
    // Read a structured record from t1, or write a full register to u3
    // in the vertex program. The converter must move that write to the fragment.
    let one = 1f32.to_bits();
    #[rustfmt::skip]
    let store = [
        0x0100086a, 0x04000059, 0x00208e46, 0, 1, // flags, cb0
        0x0400009e, 0x0011e000, 3, 16,             // dcl_uav_structured u3, 16
        0x04000067, 0x001020f2, 0, 1,              // position
        0x0b0000a8, 0x0011e0f2, 3, 0x0020800a, 0, 0, 0x4001, 0, 0x00208e46, 0, 0,
        0x08000036, 0x001020f2, 0, 0x4002, 0, 0, 0, one,
    ];
    #[rustfmt::skip]
    let red = [
        0x0100086a, 0x03000065, 0x001020f2, 0,
        0x08000036, 0x001020f2, 0, 0x4002, one, 0, 0, one,
    ];
    #[rustfmt::skip]
    let load = [
        0x0100086a, 0x04000059, 0x00208e46, 0, 1, // flags, cb0
        0x040000a2, 0x00107000, 1, 16,             // dcl_resource_structured t1, 16
        0x03000065, 0x001020f2, 0,
        0x0a0000a7, 0x001020f2, 0, 0x0020800a, 0, 0, 0x4001, 0, 0x00107e46, 1,
    ];
    let mut upload = Parameters::default();
    upload.bindings.push(Binding {
        name: "Upload".into(),
        kind: CONSTANT,
        index: 0,
        extra: 1,
        ..Default::default()
    });
    let mut input = upload.clone();
    input.bindings.push(Binding {
        name: "Records".into(),
        kind: BUFFER,
        index: 1,
        ..Default::default()
    });
    Ok([
        graphics("Read", VERTEX, &load, [Parameters::default(), input])?,
        graphics("Write", &store, &red, [upload, Parameters::default()])?,
    ])
}

#[test]
#[ignore = "make test-native or test-gpu"]
fn packed_point_storage() -> Result<()> {
    for backend in ["cpp", "hybrid", "rust"] {
        point_storage(backend)?;
    }
    Ok(())
}

fn point_storage(backend: &str) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let pairs = packed(&temp.path().canonicalize()?, &storage()?, backend)?;
    for (pair, mode, words) in [(&pairs[0], "read", 0), (&pairs[1], "write", 64)] {
        assert!(!fs::read_to_string(&pair.vertex)?.contains("buffer("));
        if env::var_os("UNITY_MAC_TEST_GPU").is_some() {
            let output = draw(
                "storage_readback",
                &[&pair.vertex, &pair.fragment],
                Some(mode),
            )?;
            let report: serde_json::Value = serde_json::from_slice(&output)?;
            assert_eq!(
                report,
                serde_json::json!({
                    "cases":40, "passed":40, "words":words, "guards":5440 - words
                })
            );
        }
    }
    Ok(())
}
