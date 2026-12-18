//! CPU expectations for the pinned shaders. Choose dyadic values so every
//! channel can be checked exactly, including pixels outside the active volume.
use super::*;
use serde_json::{Value, json};
use std::{
    env,
    io::{BufWriter, Write},
};

mod bytecode;
mod fxc;
mod player;
mod preview;

const SENTINEL: u32 = 0xdead_beef;
const WHITE_FRAGMENT: &str = "#include <metal_stdlib>\nusing namespace metal;
fragment float4 xlatMtlMain() { return float4(1); }";

fn texture(size: [usize; 3], channels: usize, expected: Vec<u32>) -> Value {
    assert_eq!(size.iter().product::<usize>() * channels, expected.len());
    json!({"size":size,"channels":channels,"data":vec![SENTINEL;expected.len()],"expected":expected})
}

fn lerp(color: bool, size: [usize; 3], extent: [usize; 3]) -> Value {
    let words = size.iter().product::<usize>() * 4;
    let a: Vec<_> = (0..words).map(|i| i as f32 - 180.).collect();
    let b: Vec<_> = (0..words).map(|i| i as f32 * 2.).collect();
    let [x, y, z] = extent;
    let cb = [x as f32, y as f32, z as f32, 0.25, 8., 16., 32., 64.];
    let expected = (0..words)
        .map(|i| {
            let p = i / 4;
            if p % size[0] >= x || p / size[0] % size[1] >= y || p / size[0] / size[1] >= z {
                return SENTINEL;
            }
            let target = if color { cb[4 + i % 4] } else { b[i] };
            (0.75 * a[i] + 0.25 * target).to_bits()
        })
        .collect();
    let input = |values: Vec<f32>| json!({"size":size,"volume":true,"channels":4,"data":values.into_iter().map(f32::to_bits).collect::<Vec<_>>()});
    let mut output = texture(size, 4, expected);
    output["volume"] = json!(true);
    let mut textures = json!({"u0":output,"t0":input(a)});
    if !color {
        textures["t1"] = input(b);
    }
    json!({"groups":size.map(|n| n.div_ceil(4)),"buffers":[cb.map(f32::to_bits)],"textures":textures})
}

fn foveated(array: bool, side: usize) -> Value {
    foveated_rates(array, side, (side / 2) as i32, [3, 7, 11])
}

fn foveated_rates(array: bool, side: usize, half: i32, rates: [u32; 3]) -> Value {
    let layers = if array { 2 } else { 1 };
    let mut expected = Vec::new();
    for z in 0..layers {
        for y in 0..side {
            for x in 0..side {
                let rate = |eye: usize| {
                    let dx = (x as f32 - half as f32 + [-2., 2.][eye]) / half as f32;
                    let dy = (y as f32 - half as f32 + [1., -1.][eye]) / half as f32;
                    let ring = ((dx * dx + dy * dy).sqrt() * 3.) as usize;
                    rates[ring.min(2)]
                };
                expected.push(if array { rate(z) } else { rate(0).min(rate(1)) });
            }
        }
    }
    let mut output = texture([side, side, layers], 1, expected);
    output["uint"] = json!(true);
    let mut constants = [0, 1, 0, 0, 0, 0, 0, half, half, -2, 2, 0, 1, -1, 0, 0].map(|i| i as u32);
    constants[4..7].copy_from_slice(&rates);
    json!({"groups":[side/8,side/8,1],"buffers":[constants],"textures":{"u0":output}})
}

fn gerstner(side: usize) -> Value {
    // Three slices accumulate zero, one and three records respectively.
    gerstner_ranges(side, [0, 0, 1, 4], &[1., 2., 3., 4.], [0., 6., 42.])
}

fn gerstner_ranges(
    side: usize,
    [a, b, c, d]: [u32; 4],
    amplitudes: &[f32],
    heights: [f32; 3],
) -> Value {
    // At zero phase each record contributes six times its amplitude.
    let cascades = [a, 0.125f32.to_bits(), b, 0.25f32.to_bits(), c, 0, d, 0];
    let mut waves = vec![0u32; amplitudes.len() * 40];
    for (amplitude, wave) in amplitudes.iter().zip(waves.as_chunks_mut::<40>().0) {
        wave[4..8].fill(amplitude.to_bits());
        wave[28..32].fill(0.5f32.to_bits());
    }
    let expected = heights
        .into_iter()
        .zip([0f32, 0.125, 0.25])
        .flat_map(|(height, variance)| {
            [0, height.to_bits(), 0, variance.to_bits()].repeat(side * side)
        })
        .collect();
    json!({"groups":[side/8,side/8,3],"buffers":[[(side as f32).to_bits(),0,0,0],vec![0u32;24]],
        "records":{"t0":{"bytes":32,"data":cascades},"t1":{"bytes":waves.len()*4,"data":waves}},
        "textures":{"u0":texture([side,side,3],4,expected)}
    })
}

fn downsample(channels: usize, side: usize, [w, h]: [usize; 2]) -> Value {
    let pixels = (1..=w * h * channels)
        .map(|i| (i as f32).to_bits())
        .collect::<Vec<_>>();
    let mut textures = json!({"t0":{"size":[w,h,1],"channels":channels,"data":pixels}});
    for (level, width) in [side / 2, side / 4].into_iter().enumerate() {
        let mut linear = vec![SENTINEL; width * width * channels];
        let mut atlas = linear.clone();
        let stride = side / width;
        for y in 0..width {
            for x in 0..width {
                let slice = x % 4 + 4 * (y % 4);
                let offset = (slice * (width / 4) + y / 4) * (width / 4) + x / 4;
                for c in 0..channels {
                    let source = (w * y + x) * stride * channels + c;
                    let value = if x * stride < w && y * stride < h {
                        pixels[source]
                    } else {
                        0
                    };
                    linear[(y * width + x) * channels + c] = value;
                    atlas[offset * channels + c] = value;
                }
            }
        }
        textures[format!("u{}", level * 2)] = texture([width, width, 1], channels, linear);
        textures[format!("u{}", level * 2 + 1)] =
            texture([width / 4, width / 4, 16], channels, atlas);
    }
    json!({"groups":[side/16,side/16,1],"textures":textures})
}

fn regression() -> Result<tempfile::TempDir> {
    let cache = Path::new(env!("CARGO_MANIFEST_DIR")).join("../.build/shader-library");
    let (root, library) = build(&cache, true)?;
    ensure!(library.files.len() == 515, "unexpected source count");
    ensure!(
        library
            .files
            .values()
            .flat_map(index::Source::kernels)
            .count()
            == 105,
        "unexpected compute kernel count"
    );
    let temp = tempfile::tempdir()?;
    let dir = temp.path().join("cases");
    cases::compile(&root, &library, &dir, cases::Mode::Regression)?;
    Ok(temp)
}

fn fixture(data: &Value) -> Result<tempfile::NamedTempFile> {
    let file = tempfile::NamedTempFile::new()?;
    let mut buffer = BufWriter::new(file.as_file());
    serde_json::to_writer(&mut buffer, data)?;
    buffer.flush()?;
    drop(buffer);
    Ok(file)
}

fn verify(id: &str, data: &Value) -> Result<()> {
    let probe = env::var_os("SHADER_READBACK").context("missing Metal probe")?;
    let test = fixture(data)?;
    let mut command = Command::new(probe);
    command.arg(test.path());
    verify_instrumented(id, &mut command, true)?;
    // Shader instrumentation can change fast-math reassociation in either stage.
    if data["fastVertexMath"] == true || data["fastFragmentMath"] == true {
        verify_instrumented(id, &mut command, false)?;
    }
    Ok(())
}

fn verify_instrumented(id: &str, command: &mut Command, instrument: bool) -> Result<()> {
    let output = command
        .env("MTL_DEBUG_LAYER", "1")
        .env("MTL_SHADER_VALIDATION", if instrument { "1" } else { "0" })
        .env("MTL_SHADER_VALIDATION_REPORT_TO_STDERR", "1")
        .env("MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING", "1")
        .output()
        .with_context(|| format!("running Metal probe for {id}"))?;
    let log = String::from_utf8_lossy(&output.stderr);
    // Shader validation can double the FFT's 24 KiB of threadgroup storage.
    // Retry only that specific capacity failure, keeping API validation and the oracle.
    if instrument && output.status.code() == Some(4) {
        eprintln!("{id} exceeds the device limit with instrumentation\n{log}");
        return verify_instrumented(id, command, false);
    }
    ensure!(output.status.success(), "{id}: {}\n{log}", output.status);
    let messages = log.to_lowercase();
    ensure!(
        messages.contains("metal api validation enabled")
            && messages.contains("metal gpu validation enabled") == instrument,
        "{id}: unexpected Metal validation state\n{log}"
    );
    for issue in [
        "invalid metal usage",
        "shader validation error",
        "errors validation",
    ] {
        ensure!(!messages.contains(issue), "{id}: {log}");
    }
    let note = if instrument {
        ""
    } else {
        " (API validation only)"
    };
    println!("{id} readback passed{note}");
    Ok(())
}

#[test]
#[ignore = "requires cached sources, vkd3d-compiler and Metal"]
fn corpus_readback() -> Result<()> {
    let temp = regression()?;
    let dir = temp.path().join("cases");
    for (id, mut data) in [
        (
            "ClearToBlack-0",
            json!({"groups":[2,2,4],"textures":{"u0":texture([13,11,3],1,vec![0;13*11*3])}}),
        ),
        ("structured", structured()),
        ("ratio", ratio(8_388_945)),
        ("ratio", ratio(3)),
        ("ratio", ratio(0)),
        ("ratio", ratio(u32::MAX)),
        ("flow", flow()),
        ("indexed", indexed()),
        ("shadow", shadow()),
        ("Gerstner-0", gerstner(8)),
        ("Vectorscope-0", vectorscope(true)),
        ("Vectorscope-1", vectorscope(false)),
        ("Texture3DLerp-0", lerp(false, [5, 3, 6], [4, 2, 5])),
        ("Texture3DLerp-1", lerp(true, [5, 3, 6], [4, 2, 5])),
        // The last row is deliberately missing to exercise zero-fill on a load.
        ("MultiScaleVODownsample2-0", downsample(1, 32, [31, 29])),
        ("MultiScaleVODownsample2-1", downsample(2, 32, [31, 29])),
        (
            "Internal-CreateFoveatedShadingRateTextureArray-0",
            foveated(true, 16),
        ),
        (
            "Internal-CreateFoveatedShadingRateTextureNoArray-0",
            foveated(false, 16),
        ),
    ] {
        let kernel = hlslcc::translate(&fs::read(dir.join(format!("{id}.dxbc")))?)?;
        ensure!(
            kernel.msl == fs::read_to_string(dir.join(format!("{id}.metal")))?,
            "nondeterministic MSL"
        );
        data["kernel"] = serde_json::to_value(kernel)?;
        verify(id, &data)?;
    }
    let draw = |id: &str, name: &str, mut data: Value| -> Result<()> {
        for stage in ["vertex", "fragment"] {
            data[stage] =
                Value::String(fs::read_to_string(dir.join(format!("{id}-{stage}.metal")))?);
        }
        verify(name, &data)
    };
    for (id, reverse) in [
        ("Unlit-Color", false),
        ("Internal-BlitToDepth_MSAA", false),
        ("BlitTexArraySliceToDepth_MSAA", false),
        ("Copy", false),
        ("ScreenSpaceReflections", false),
        ("SceneViewSelected", false),
        ("AnimWavesWhirlpool", false),
        ("MaskFill", false),
        ("MaskFill", true),
    ] {
        draw(id, id, graphics(id, reverse, 8))?;
    }
    for mode in [
        preview::Volume::Sdf,
        preview::Volume::Stepped,
        preview::Volume::Slices,
    ] {
        let id = if mode == preview::Volume::Slices {
            "Preview3DSliced"
        } else {
            "Preview3DSDF"
        };
        draw(id, &format!("{id} {mode:?}"), preview::volume(mode, 8))?;
    }
    for stepped in [false, true] {
        draw(
            "Preview3DSDF",
            &format!("Preview3DSDF mip ramp stepped={stepped}"),
            preview::mip_ramp(stepped),
        )?;
    }
    for sampler in 0..3 {
        draw(
            "Preview3DSliced",
            &format!("Preview3DSliced normal sampler {sampler}"),
            preview::normal_slice(sampler, 8),
        )?;
    }
    Ok(())
}

#[test]
#[ignore = "compares paired Metal command buffer timings with the native worker"]
fn foveation_timing() -> Result<()> {
    let temp = regression()?;
    let probe = PathBuf::from(env::var_os("SHADER_READBACK").context("run make bench-shaders")?);
    let tools = unity_mac::Toolchain::load(probe.parent())?;
    let mut compared = 0;
    for (array, suffix) in [(true, "Array"), (false, "NoArray")] {
        let id = format!("Internal-CreateFoveatedShadingRateTexture{suffix}-0");
        let code = fs::read(temp.path().join(format!("cases/{id}.dxbc")))?;
        let mut data = foveated(array, 512);
        pair(&tools, temp.path(), &mut data, "kernel", &code)?;
        compared += usize::from(measure(&id, data, 256)?.is_some());
    }
    ensure!(compared > 0, "no matching reference output to time");
    tools.check()
}

fn pair(
    tools: &unity_mac::Toolchain,
    dir: &Path,
    data: &mut Value,
    key: &str,
    code: &[u8],
) -> Result<()> {
    pair_shader(tools, dir, data, key, code, hlslcc::translate(code)?)
}

fn pair_shader(
    tools: &unity_mac::Toolchain,
    dir: &Path,
    data: &mut Value,
    key: &str,
    code: &[u8],
    rust: hlslcc::Shader,
) -> Result<()> {
    use unity_shader_plan::{ComputeBinding, Job, Reflection, Stage};
    let (stage, expected) = match key {
        "vertex" => (Stage::Vertex, hlslcc::Stage::Vertex),
        "fragment" => (Stage::Fragment, hlslcc::Stage::Fragment),
        "kernel" => (Stage::Compute, hlslcc::Stage::Compute),
        _ => anyhow::bail!("unexpected shader stage"),
    };
    let job = Job {
        stage,
        bytecode: Digest::of(code),
        moves: vec![],
        samplers: vec![],
        instances: vec![],
    };
    ensure!(rust.stage == expected, "wrong shader stage");
    let cpp = unity_mac::translate_dxbc(tools, dir, &job, code)?;
    data["inputs"][key] = json!({"dxbc":job.bytecode, "rust":Digest::of(rust.msl.as_bytes()), "cpp":Digest::of(cpp.msl.as_bytes())});
    if let Reflection::Compute(bindings) = cpp.reflection {
        data[key] = serde_json::to_value(rust)?;
        let mut other = data[key].clone();
        // The C++ worker uses the original DXBC dispatch geometry.
        other
            .as_object_mut()
            .context("missing kernel")?
            .remove("metal_threads");
        other["msl"] = Value::String(cpp.msl);
        let slots = other["bindings"].as_object_mut().context("missing slots")?;
        slots.remove("sizes");
        for binding in bindings {
            if let ComputeBinding::Buffer { name, index, .. } = binding {
                let reg = match name.as_str() {
                    "_GerstnerCascadeParams" => "t0",
                    "_GerstnerWaveData" => "t1",
                    _ => anyhow::bail!("unexpected buffer {name}"),
                };
                let (slot, counter) = index.split()?;
                ensure!(counter.is_none(), "unexpected counter");
                slots.insert(reg.to_owned(), json!(slot));
            }
        }
        data["reference"][key] = other;
    } else {
        data[key] = Value::String(rust.msl);
        data["reference"][key] = Value::String(cpp.msl);
    }
    Ok(())
}

fn measure(id: &str, mut data: Value, batch: usize) -> Result<Option<f64>> {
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
    if let Some(kernel) = data.get("kernel") {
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
    }
    let mut samples: [Vec<f64>; 2] = serde_json::from_value(report["samples_us"].clone())?;
    ensure!(
        report["order"] == "ABBA/BAAB"
            && samples
                .iter()
                .all(|times| times.len() == 42 && times.iter().all(|t| t.is_finite() && *t > 0.)),
        "bad GPU timestamps"
    );
    let mut ratios: Vec<_> = samples[0]
        .as_chunks::<2>()
        .0
        .iter()
        .zip(samples[1].as_chunks::<2>().0)
        .map(|(r, c)| ((r[0] * r[1]) / (c[0] * c[1])).sqrt())
        .collect();
    let unit = if data.get("kernel").is_some() {
        "dispatch"
    } else {
        "pass"
    };
    report["unit"] = json!(unit);
    report["fixture_sha256"] = json!(Digest::read(fs::File::open(test.path())?)?);
    for (backend, times) in ["Rust", "C++"].iter().zip(&mut samples) {
        times.sort_by(f64::total_cmp);
        println!(
            "{id} {backend} median {:.3} us/{unit} (quartiles {:.3}, {:.3})",
            0.5 * (times[20] + times[21]),
            times[10],
            times[31]
        );
    }
    ratios.sort_by(f64::total_cmp);
    println!(
        "{id} paired Rust vs C++ GPU time {:+.2}%",
        (ratios[10] - 1.) * 100.
    );
    println!("GPU_RESULT {report}");
    Ok(Some(ratios[10]))
}

fn transforms() -> (Vec<u32>, Vec<u32>) {
    let mut object = vec![0u32; 44];
    let mut camera = vec![0u32; 92];
    for i in [0, 5, 10, 15] {
        object[i] = 1f32.to_bits();
        object[16 + i] = 1f32.to_bits();
        camera[13 * 4 + i] = 1f32.to_bits();
        camera[17 * 4 + i] = 1f32.to_bits();
    }
    (object, camera)
}

fn graphics(name: &str, reverse: bool, side: usize) -> Value {
    let (mut object, mut camera) = transforms();
    let mut data = json!({"buffers":[object,camera],"reverse":reverse,"side":side});
    if name.ends_with("_MSAA") {
        assert_eq!(side, 8);
        let array = name.starts_with("BlitTexArraySlice");
        let mut params = vec![0u32; 16];
        params[8..10].fill(1f32.to_bits());
        if array {
            params[12] = 1f32.to_bits();
            data["color"] = json!(params);
        }
        data["buffers"] = json!([params, object, camera]);
        data["slices"] = json!(if array { 2 } else { 1 });
        let depth = if array { 0.75f32 } else { 0.25f32 };
        data["expected"] = json!([depth.to_bits(), 0, 0, 1f32.to_bits()].repeat(64));
    } else if name == "AnimWavesWhirlpool" {
        // Map the screen quad onto the XZ water plane and back to clip space.
        object.swap(5, 6);
        object.swap(9, 10);
        camera.swap(18 * 4 + 1, 18 * 4 + 2);
        camera.swap(19 * 4 + 1, 19 * 4 + 2);
        let mut params = [0u32; 12];
        params[8..11].copy_from_slice(&[1f32, 2., 0.5].map(f32::to_bits));
        data["buffers"] = json!([params, object, camera]);
        data["color"] = json!(params);
        data["quad"] = json!(true);
        let expected = (0..side * side)
            .flat_map(|i| {
                let center = |p: usize| (2 * p + 1) as f32 / side as f32 - 1.;
                let x = center(i % side);
                let y = center(i / side);
                let falloff = 1. - x * x - y * y;
                let height = if falloff < 0. { 0. } else { -falloff * falloff };
                [0, height.to_bits(), 0, 0]
            })
            .collect::<Vec<_>>();
        data["expected"] = json!(expected);
    } else if name == "ScreenSpaceReflections" {
        // At the shader's fade radius and a quarter of it, sqrt gives exactly 1 and 1/2.
        assert_eq!(side, 8);
        let radius = 0.45625f32;
        let pixel = |i: usize| [(i + 1) as f32, 0.5, 0.75, 1.];
        let mut input = Vec::new();
        let mut hits = Vec::new();
        let mut expected = Vec::new();
        for i in 0..side * side {
            input.extend(pixel(i).map(f32::to_bits));
            let hit = i % 2 == 1;
            let edge = i & 2 != 0;
            hits.extend(
                [
                    if edge { radius * 0.25 } else { radius },
                    radius,
                    0.25,
                    if hit { 0.5 } else { 0. },
                ]
                .map(f32::to_bits),
            );
            let color = if hit {
                let [r, g, b, _] = pixel(3 * side + if edge { 0 } else { 3 });
                let strength = if edge { 0.25 } else { 0.5 };
                [r * strength, g * strength, b * strength, 0.25]
            } else {
                pixel(i)
            };
            expected.extend(color.map(f32::to_bits));
        }
        data = json!({"side":side,"color":vec![0u32;96],"input":input,"expected":expected,
            "textures":{"1":{"size":[side,side,1],"channels":4,"data":hits}}});
    } else if name == "SceneViewSelected" {
        let mut params = [0u32; 12];
        params[8..10].fill((1f32 / side as f32).to_bits());
        data["color"] = json!(params);
        data["uv"] = json!(true);
        let mut input = Vec::new();
        let mut expected = Vec::new();
        let id = |x: i32, y: i32| {
            if (x + 3 * y) % 5 == 0 {
                0.0f32
            } else if x < y {
                1.0
            } else {
                2.0
            }
        };
        let last = side as i32 - 1;
        for y in 0..=last {
            for x in 0..=last {
                let center = id(x, y);
                let mut pixel = [center, x as f32, y as f32, 1.0];
                input.extend(pixel.map(f32::to_bits));
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let neighbor = id((x + dx).clamp(0, last), (y + dy).clamp(0, last));
                        if center != 0.0 && neighbor != 0.0 && neighbor != center {
                            pixel[3] = 0.0;
                        }
                    }
                }
                expected.extend(pixel.map(f32::to_bits));
            }
        }
        data["input"] = json!(input);
        data["expected"] = json!(expected);
    } else if name == "Unlit-Color" {
        let mut color = [0u32; 12];
        color[8..].copy_from_slice(&[0.125f32, 0.25, 0.75, 0.].map(f32::to_bits));
        data["color"] = json!(color);
        color[11] = 1f32.to_bits();
        data["expected"] = json!(color[8..].repeat(side * side));
    } else {
        let pixels = (0..side * side)
            .flat_map(|i| {
                [
                    if i % 2 == 0 { 0.25f32 } else { 0.75 },
                    (i / side) as f32,
                    (i % side) as f32,
                    1.,
                ]
            })
            .map(f32::to_bits)
            .collect::<Vec<_>>();
        data["input"] = json!(pixels);
        if name == "Copy" {
            let mut params = vec![0u32; 112];
            params[26 * 4] = 1f32.to_bits();
            data["buffers"] = json!([params]);
            data["expected"] = json!(pixels);
        } else {
            let clear = [0f32, 1., 1., 1.];
            let mask = [if reverse { 1f32 } else { 0. }; 4];
            data["expected"] = json!(
                [clear, mask]
                    .concat()
                    .repeat(side * side / 2)
                    .into_iter()
                    .map(f32::to_bits)
                    .collect::<Vec<_>>()
            );
        }
    }
    data
}

fn ratio(d: u32) -> Value {
    // Include a quotient where one reciprocal multiply misses by one ULP.
    let values = [
        1_683_907_060,
        -1_050_478_794,
        i32::MIN,
        i32::MAX,
        0,
        1,
        -1,
        2,
        -2,
        3,
        -3,
        5,
        7,
        9,
        15,
        16,
        511,
        540,
        960,
        8_388_945,
        16_777_215,
        16_777_217,
        -255,
        -1024,
    ];
    let expected = values.map(|x| (x as f32 / d as f32).to_bits());
    json!({"groups":[1,1,1],"buffers":[[d,0,0,0]],"records":{
        "t0":{"bytes":96,"data":values.map(|x| x as u32)},
        "u0":{"bytes":96,"data":vec![SENTINEL;24],"expected":expected}
    }})
}

fn structured() -> Value {
    let records = (1u32..=16).collect::<Vec<_>>();
    // Read -1 and two indices beyond the view. The eighth output record is a guard.
    let mut expected = vec![0u32; 32];
    for (n, record) in records.as_chunks::<4>().0.iter().enumerate() {
        expected[4 + 4 * n..8 + 4 * n].copy_from_slice(record);
        expected[4 + 4 * n..8 + 4 * n].reverse();
    }
    expected[28..].fill(SENTINEL);
    json!({"groups":[1,1,1],"records":{
        "t0":{"bytes":64,"data":records},
        "u0":{"bytes":112,"data":vec![SENTINEL;32],"expected":expected}
    }})
}

fn indexed() -> Value {
    let dividends = [0u32, 99, u32::MAX, 18, 123];
    let divisors = [0u32, 0, 3, 5, 7, 0, 1, 4];
    let constants = dividends.map(|n| [n, 0, 0, 0]).concat();
    let green = |x: u32, y: u32| x * x + 7 * y + 1;
    let pixels = (0..16u32)
        .flat_map(|i| [0, green(i % 8, i / 8), i % 8 + 16 * (i / 8), 0])
        .map(|n| (n as f32).to_bits())
        .collect::<Vec<_>>();
    let mut quotient = Vec::new();
    let mut expected = Vec::new();
    for (x, d) in divisors.into_iter().enumerate() {
        let n = dividends.get(x).copied().unwrap_or(0);
        quotient.push(n.checked_div(d).unwrap_or(u32::MAX));
        let x = x as u32;
        let right = (x + 1).min(7);
        let gather = green(x, 1) + 2 * green(right, 1) + 4 * green(right, 0) + 8 * green(x, 0);
        expected.extend([n.checked_rem(d).unwrap_or(u32::MAX), 19, gather, n]);
    }
    json!({"groups":[1,1,1],"buffers":[constants],
        "textures":{
            "t0":{"size":[8,2,1],"channels":4,"data":pixels},
            "u0":{"size":[8,1,1],"channels":1,"uint":true,"read":true,"data":divisors,"expected":quotient}
        },
        "records":{"u1":{"bytes":128,"data":vec![SENTINEL;32],"expected":expected}}
    })
}

fn shadow() -> Value {
    let data = [0.25f32, 0.25, 0.75, 0.5, 1., 0.5, 0., 1.].map(f32::to_bits);
    let expected = [1f32, 0., 1., 0., 0., 0., 0., 1.].map(f32::to_bits);
    json!({"groups":[1,1,1],"textures":{
        "t0":{"size":[8,1,1],"channels":1,"depth":true,"data":data},
        "u0":texture([8,1,1],1,expected.to_vec())
    }})
}

fn vectorscope(gather: bool) -> Value {
    let mut expected = vec![0u32; 65];
    expected[64] = SENTINEL;
    let mut input = expected.clone();
    if gather {
        expected[36] = 11 * 12;
    } else {
        input.fill(SENTINEL);
    }
    let mut test = json!({"groups":[1,1,1],"buffers":[([11f32,12.,8.,0.].map(f32::to_bits))],
        "records":{"u0":{"bytes":256,"data":input,"expected":expected}}});
    if gather {
        test["textures"] = json!({"t0":{"size":[11,12,1],"channels":4,"data":vec![0u32;11*12*4]}});
    }
    test
}

fn flow() -> Value {
    let mut input = Vec::new();
    let mut expected = vec![SENTINEL; 64];
    for i in 0..8 {
        let x = i as f32 - 3.;
        let y = 1.5f32;
        let z = 0.5f32;
        let w = if i % 2 == 0 { 1f32 } else { -1f32 };
        let d = x * 0.5 + y * 0.25 + z * 0.125;
        input.extend([x, y, z, w].map(f32::to_bits));
        let [a, b, c] = if x < 0. {
            [y, x, d + 2.]
        } else {
            [x, if w > 0. { -y } else { y }, d - 2.]
        };
        expected[4 * i..4 * i + 4].copy_from_slice(&[a, b, c, d.clamp(0., 1.)].map(f32::to_bits));
        if x < 0. || w > 0. {
            expected[32 + 4 * i..36 + 4 * i].copy_from_slice(&[a, b, c, w].map(f32::to_bits));
        }
    }
    json!({"groups":[1,1,1],"textures":{
        "u0":texture([8,2,1],4,expected),
        "t0":{"size":[8,1,1],"channels":4,"data":input}
    }})
}
