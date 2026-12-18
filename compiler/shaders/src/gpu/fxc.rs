//! Use a saved FXC survey without requiring the SDK or Wine on the GPU host.
use super::*;
use preview::Volume;
mod crest;

struct Survey {
    root: PathBuf,
    cases: BTreeMap<String, Digest>,
}

impl Survey {
    fn load() -> Result<Self> {
        let root =
            PathBuf::from(env::var_os("FXC_SURVEY").context("run make test-fxc or bench-fxc")?);
        let manifest: Value = serde_json::from_slice(&fs::read(root.join("cases.json"))?)?;
        ensure!(
            manifest["version"] == 1
                && manifest["frontend"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("FXC ")),
            "expected an FXC survey"
        );
        let mut cases = BTreeMap::new();
        for row in manifest["cases"].as_array().context("missing cases")? {
            if row.get("dxbc").is_none() {
                continue;
            }
            let id = row["id"].as_str().context("missing id")?;
            let (prefix, _) = id.split_once('-').context("invalid id")?;
            ensure!(
                prefix.len() == 12 && prefix.bytes().all(|c| c.is_ascii_hexdigit()),
                "invalid job prefix"
            );
            let digest = serde_json::from_value(row["dxbc"].clone())?;
            ensure!(
                cases.insert(id.to_owned(), digest).is_none(),
                "duplicate FXC case {id}"
            );
        }
        Ok(Self { root, cases })
    }

    fn input(&self, name: &str) -> Result<Vec<u8>> {
        let mut rows = self.cases.iter().filter(|(id, _)| &id[13..] == name);
        let (id, hash) = rows.next().with_context(|| format!("missing {name}"))?;
        ensure!(rows.next().is_none(), "ambiguous FXC case {name}");
        cases::verified_input(&self.root.join(format!("{id}.dxbc")), *hash)
    }
}

#[derive(PartialEq)]
enum Run {
    Readback,
    Timing,
    Controls,
}

fn paired(survey: &Survey, run: Run) -> Result<()> {
    let probe = PathBuf::from(env::var_os("SHADER_READBACK").context("missing Metal probe")?);
    let tools = unity_mac::Toolchain::load(probe.parent())?;
    let temp = tempfile::tempdir()?;
    let draw = |id: &str, data: &mut Value| -> Result<()> {
        for stage in ["vertex", "fragment"] {
            pair(
                &tools,
                temp.path(),
                data,
                stage,
                &survey.input(&format!("{id}-{stage}"))?,
            )?;
        }
        Ok(())
    };
    let compare = |id: &str, name: &str, mut data: Value| -> Result<Option<f64>> {
        let compute = data.get("groups").is_some();
        if compute {
            pair(&tools, temp.path(), &mut data, "kernel", &survey.input(id)?)?;
        } else {
            draw(id, &mut data)?;
        }
        if run == Run::Readback {
            verify(name, &data)?;
            Ok(None)
        } else {
            measure(name, data, if compute { 128 } else { 64 })
        }
    };
    if run == Run::Controls {
        let mut matched = compare("Gerstner-0", "Gerstner-varying", varying_waves(128))?.is_some();
        for n in [6, 32] {
            let data = gerstner_ranges(
                128,
                [0, n, 2 * n, 3 * n],
                &vec![1.; 3 * n as usize],
                [6. * n as f32; 3],
            );
            matched &= compare("Gerstner-0", &format!("Gerstner-{n}-records"), data)?.is_some();
        }
        matched &= compare(
            "Preview3DSliced-L27",
            "Preview3DSliced-Normal",
            preview::normal_slice(0, 256),
        )?
        .is_some();
        for size @ [x, y, z] in [[16; 3], [32; 3], [25, 33, 23], [64; 3]] {
            for (id, color) in [("Texture3DLerp-0", false), ("Texture3DLerp-1", true)] {
                matched &=
                    compare(id, &format!("{id}-{x}x{y}x{z}"), lerp(color, size, size))?.is_some();
            }
        }
        for mode in [
            Volume::Mixed,
            Volume::Long,
            Volume::Far,
            Volume::Hit,
            Volume::Miss,
            Volume::Changing,
        ] {
            matched &= compare(
                "Preview3DSDF-L28",
                &format!("Preview3DSDF-{mode:?}"),
                preview::volume(mode, 256),
            )?
            .is_some();
        }
        matched &= compare(
            "Preview3DSDF-L28",
            "Preview3DSDF-MixedColor",
            preview::colored_hits(true, 256),
        )?
        .is_some();
        ensure!(matched, "incomplete control comparison");
        return tools.check();
    }
    if run == Run::Readback {
        for sampler in 0..3 {
            compare(
                "Preview3DSliced-L27",
                &format!("normal slice sampler {sampler}"),
                preview::normal_slice(sampler, 8),
            )?;
        }
        for channels in [1, 2] {
            compare(
                &format!("MultiScaleVODownsample2-{}", channels - 1),
                &format!("downsample clipped input {channels} channels"),
                downsample(channels, 80, [77, 79]),
            )?;
        }
        for channels in [1, 2, 4] {
            compare(
                "Texture3DLerp-1",
                &format!("3D boundary {channels} channels"),
                volume_boundary(channels),
            )?;
        }
        for (id, color) in [("Texture3DLerp-0", false), ("Texture3DLerp-1", true)] {
            // Only dispatch 4³ threads. A rounded-up physical group would overwrite the sentinel.
            let mut data = lerp(color, [8; 3], [4; 3]);
            data["groups"] = json!([1, 1, 1]);
            for axis in 0..3 {
                data["buffers"][0][axis] = json!(8f32.to_bits());
            }
            compare(id, &format!("{id} short grid"), data)?;
        }
        for mode in 0..=4 {
            let mut data = preview::mesh(mode);
            draw("MeshPreviewShader-L28", &mut data)?;
            verify(&format!("MeshPreviewShader mode {mode}"), &data)?;
        }
        for (mode, case) in [
            (Volume::Sdf, "mixed quad"),
            (Volume::Stepped, "multiple steps"),
            (Volume::Changing, "changing step lengths"),
        ] {
            let mut data = preview::volume(mode, 8);
            draw("Preview3DSDF-L28", &mut data)?;
            verify(&format!("Preview3DSDF {case}"), &data)?;
        }
        let mut ramp = preview::mip_ramp(false);
        draw("Preview3DSDF-L28", &mut ramp)?;
        verify("Preview3DSDF mip ramp", &ramp)?;
        for mixed in [true, false] {
            let mut data = preview::colored_hits(mixed, 8);
            draw("Preview3DSDF-L28", &mut data)?;
            verify(&format!("Preview3DSDF colored ramp mixed={mixed}"), &data)?;
        }
        // Keep the triangle full-screen but shrink the ray box between pixel centers.
        let mut outside = preview::volume(Volume::Hit, 8);
        for i in 12..15 {
            outside["fragmentBuffers"]["0"][i] = json!((1f32 / 1024.).to_bits());
        }
        outside["expected"] = json!(vec![1f32.to_bits(); 8 * 8 * 4]);
        outside["depth"] = json!(vec![0; 8 * 8]);
        draw("Preview3DSDF-L28", &mut outside)?;
        verify("Preview3DSDF outside box", &outside)?;
    }
    const OUTLINE: &str = "SceneViewSelected-L234";
    let suite = [
        (
            "Internal-CreateFoveatedShadingRateTextureArray-0",
            (|| foveated(true, 512)) as fn() -> Value,
        ),
        ("Internal-CreateFoveatedShadingRateTextureNoArray-0", || {
            foveated(false, 512)
        }),
        ("Texture3DLerp-0", || lerp(false, [48; 3], [48; 3])),
        ("Texture3DLerp-1", || lerp(true, [48; 3], [48; 3])),
        ("MultiScaleVODownsample2-0", || downsample(1, 512, [512; 2])),
        ("MultiScaleVODownsample2-1", || downsample(2, 512, [512; 2])),
        (
            "ClearToBlack-0",
            || json!({"groups":[32,32,4],"textures":{"u0":texture([256,256,4],1,vec![0;256*256*4])}}),
        ),
        ("Gerstner-0", || gerstner(128)),
        ("Unlit-Color-L18", || graphics("Unlit-Color", false, 512)),
        ("Copy-L36", || graphics("Copy", false, 512)),
        ("Copy-L47", || graphics("Copy", false, 512)),
        (OUTLINE, || graphics("SceneViewSelected", false, 512)),
        ("AnimWavesWhirlpool-L14", || {
            graphics("AnimWavesWhirlpool", false, 512)
        }),
        ("Preview3DSDF-L28", || preview::volume(Volume::Sdf, 256)),
        ("Preview3DSliced-L27", || {
            preview::volume(Volume::Slices, 256)
        }),
    ];
    let mut ratios = BTreeMap::new();
    for (id, make) in suite {
        if let Some(ratio) = compare(id, id, make())? {
            ratios.insert(id, ratio);
        }
    }
    if run == Run::Timing {
        ensure!(!ratios.is_empty(), "no matching reference output");
        ratios.remove(OUTLINE);
        if ratios.len() == suite.len() - 1 {
            let report = |name: &str, ratios: &BTreeMap<&str, f64>| {
                let mean = ratios.values().map(|r| r.ln()).sum::<f64>() / ratios.len() as f64;
                println!(
                    "Rust vs C++ {name} ({} workloads, geometric mean) {:+.2}%",
                    ratios.len(),
                    mean.exp_m1() * 100.
                );
            };
            report("without selection outline", &ratios);
            ratios.retain(|id, _| !id.starts_with("Internal-CreateFoveated"));
            report("without outline or foveation", &ratios);
            ratios.retain(|id, _| {
                id.starts_with("Texture3DLerp-") || matches!(*id, "Preview3DSDF-L28" | "Gerstner-0")
            });
            report("ray marching, interpolation and waves", &ratios);
        } else {
            eprintln!("Incomplete suite, skipping the outline-free comparison");
        }
    }
    tools.check()
}

#[test]
#[ignore = "requires an FXC survey and Metal"]
fn timing() -> Result<()> {
    paired(&Survey::load()?, Run::Timing)
}

#[test]
#[ignore = "requires an FXC survey and Metal"]
fn controls() -> Result<()> {
    paired(&Survey::load()?, Run::Controls)
}

fn wave(frequency: f32) -> [u32; 40] {
    let pi = std::f32::consts::PI;
    let mut wave = [0u32; 40];
    wave[..2].fill((frequency * pi).to_bits());
    wave[22] = pi.to_bits();
    wave[37] = pi.to_bits();
    for i in [6, 8, 13, 24, 33] {
        wave[i] = 1f32.to_bits();
    }
    wave
}

fn varying_waves(side: usize) -> Value {
    let mut data = gerstner(side);
    let mut waves = wave(side as f32).to_vec();
    waves.extend(wave(side as f32 / 2.).repeat(3));
    data["records"]["t1"]["data"] = json!(waves);
    let mut expected = Vec::new();
    for (n, variance) in [(0f32, 0f32), (1., 0.125), (3., 0.25)] {
        for i in 0..side * side {
            let x = if i % 2 == 0 { n } else { -n };
            let z = if (i / side).is_multiple_of(2) { -n } else { n };
            let displacement = if n == 0. {
                [0.; 4]
            } else {
                [x, -n, z, variance]
            };
            expected.extend(displacement.map(f32::to_bits));
        }
    }
    data["textures"]["u0"]["expected"] = json!(expected);
    data
}

#[test]
#[ignore = "requires an FXC survey and Metal validation"]
fn readback() -> Result<()> {
    let survey = Survey::load()?;
    crest::check(&survey)?;
    // D3D11.3 §16.8 does not specify these divergent implicit gradients.
    // Test Rust's per-step quad behavior independently of the C++ backend.
    let mut stepped = preview::mip_ramp(true);
    for stage in ["vertex", "fragment"] {
        let code = survey.input(&format!("Preview3DSDF-L28-{stage}"))?;
        stepped[stage] = Value::String(hlslcc::translate(&code)?.msl);
    }
    verify("Preview3DSDF stepped mip ramp (Rust)", &stepped)?;
    for (array, suffix) in [(true, "Array"), (false, "NoArray")] {
        let id = format!("Internal-CreateFoveatedShadingRateTexture{suffix}-0");
        let kernel = hlslcc::translate(&survey.input(&id)?)?;
        // Check fractional ratios, exact ring boundaries, and NaN/infinity from zero scale.
        for half in [20, 12, 0] {
            let mut data = foveated_rates(array, 40, half, [0x0123_465a, 0xfffc_7ffe, 0x9aca_7f0f]);
            data["kernel"] = serde_json::to_value(&kernel)?;
            verify(&format!("{id} half extent {half}"), &data)?;
        }
    }
    for (id, color) in [("Texture3DLerp-0", false), ("Texture3DLerp-1", true)] {
        // A complete slab and a short last slab, with sentinel padding on all axes.
        let mut data = lerp(color, [25, 7, 11], [23, 6, 9]);
        data["kernel"] = serde_json::to_value(hlslcc::translate(&survey.input(id)?)?)?;
        verify(&format!("{id} partial volume"), &data)?;
    }
    // Only the Rust backend handles signed ranges extending outside the bound view.
    let waves = hlslcc::translate(&survey.input("Gerstner-0")?)?;
    for (name, ranges, bytes, heights) in [
        ("negative start", [u32::MAX, 0, 1, 1], 320, [0., 6., 0.]),
        ("negative end", [0, u32::MAX, u32::MAX, 0], 320, [0.; 3]),
        ("empty view", [0, 1, 1, 2], 0, [0.; 3]),
        ("partial record", [0, 1, 2, 0], 319, [6., 0., 0.]),
        ("short view", [0, 2, 1, 2], 160, [6., 0., 0.]),
    ] {
        let mut data = gerstner_ranges(8, ranges, &[1., 2.], heights);
        data["records"]["t1"]["bytes"] = json!(bytes);
        data["kernel"] = json!(waves);
        verify(&format!("Gerstner {name}"), &data)?;
    }
    // Sample sine and cosine at extrema so CPU and Metal agree bit for bit.
    // A second record in the allocation is outside the view and must read as zero.
    let expected = (0..64)
        .flat_map(|i| {
            let crest = |n: i32| if n % 2 == 0 { 1f32 } else { -1. };
            [crest(i), -1., -crest(i / 8), 0.].map(f32::to_bits)
        })
        .chain([SENTINEL; 64 * 4])
        .collect();
    verify(
        "Gerstner varying phase",
        &json!({
            "kernel":waves,
            "groups":[1,1,1], "buffers":[[8f32.to_bits(),0,0,0],vec![0u32;24]],
            "records":{"t0":{"bytes":16,"data":[0,0,2,0]},
                "t1":{"bytes":160,"data":wave(16.).repeat(2)}},
            "textures":{"u0":texture([8,8,2],4,expected)}
        }),
    )?;
    for i in 0..14 {
        let id = format!("FFTCompute-{i}");
        let kernel = hlslcc::translate(&survey.input(&id)?)?;
        let n = 8 << (i / 2);
        let vertical = i % 2 == 1;
        let threads = if vertical { [1, n, 1] } else { [n, 1, 1] };
        assert_eq!(kernel.threads, Some(threads));
        let mut data = fft(n as usize, vertical);
        data["kernel"] = serde_json::to_value(kernel)?;
        verify(&id, &data)?;
    }
    for (id, waveform) in [("Histogram-0", false), ("Waveform-0", true)] {
        let mut data = bins(waveform);
        data["kernel"] = serde_json::to_value(hlslcc::translate(&survey.input(id)?)?)?;
        verify(id, &data)?;
    }
    paired(&survey, Run::Readback)
}

// D3D11.3 §22.4.6 keeps missing alpha at one, even beyond the last texel.
fn volume_boundary(channels: usize) -> Value {
    let texel = [2f32, -3., 4., 0.5].map(f32::to_bits);
    let mut expected = Vec::new();
    for i in 0..64 {
        let mut color = [0, 0, 0, 1f32.to_bits()];
        if i % 4 < 3 && i / 4 % 4 < 3 && i / 16 < 3 {
            color[..channels].copy_from_slice(&texel[..channels]);
        } else {
            color[..channels].fill(0);
        }
        expected.extend(color);
    }
    let mut output = texture([4; 3], 4, expected);
    output["volume"] = json!(true);
    let params = [4f32, 4., 4., 0., 0., 0., 0., 0.].map(f32::to_bits);
    json!({"groups":[1,1,1],"buffers":[params],"textures":{
        "u0":output,
        "t0":{"volume":true,"size":[3,3,3],"channels":channels,"data":texel[..channels].repeat(27)}
    }})
}

// Four quarter-period impulses give an exact direct DFT using only 1, -1, i
// and -i. The oracle shares no butterflies, bit reversal or scratch buffers.
fn fft(n: usize, vertical: bool) -> Value {
    let size = if vertical { [1, n, 2] } else { [n, 1, 2] };
    let roots = [[1f32, 0.], [0., -1.], [-1., 0.], [0., 1.]];
    let passes = n.ilog2();
    let mut table = Vec::new();
    for p in 0..passes {
        let period = 2 << p;
        for k in 0..n {
            let weight = if (4 * k) % period == 0 {
                roots[(4 * k / period) % 4]
            } else {
                let angle = -std::f64::consts::TAU * (k % period) as f64 / period as f64;
                [angle.cos() as f32, angle.sin() as f32]
            };
            table.extend(weight.map(f32::to_bits));
        }
    }
    let mut textures = json!({"t3":{"size":[n,passes,1],"channels":2,"data":table}});
    let mut combined = vec![0u32; 2 * n * 4];
    for channel in 0..3 {
        let mut input = vec![0u32; 2 * n * 2];
        let mut expected = Vec::new();
        for layer in 0..2 {
            let impulses = [
                [
                    16. + (channel * 3 + layer * 8) as f32,
                    24. + (channel + layer) as f32,
                ],
                [1., 2.],
                [-3., 0.5],
                [0.25, -1.],
            ];
            for (j, pair) in impulses.iter().enumerate() {
                let i = (layer * n + j * n / 4) * 2;
                input[i..i + 2].copy_from_slice(&pair.map(f32::to_bits));
            }
            for k in 0..n {
                let (mut real, mut imag) = (0., 0.);
                for (j, &[x, y]) in impulses.iter().enumerate() {
                    let y = if vertical { y } else { -y };
                    let [a, b] = roots[k * j % 4];
                    real += a * x - b * y;
                    imag += b * x + a * y;
                }
                if vertical {
                    let value = if k % 2 == 0 { real } else { -real };
                    combined[(layer * n + k) * 4 + [1, 0, 2][channel]] = value.to_bits();
                } else {
                    expected.extend([real, imag].map(f32::to_bits));
                }
            }
        }
        textures[format!("t{channel}")] = json!({"size":size,"channels":2,"data":input});
        if !vertical {
            textures[format!("u{channel}")] = texture(size, 2, expected);
        }
    }
    if vertical {
        textures["u0"] = texture(size, 4, combined);
    }
    json!({"groups":[1,1,2],"textures":textures})
}

fn bins(waveform: bool) -> Value {
    let (w, h) = (19, 13);
    let mut pixels = Vec::new();
    let mut bins = vec![0u32; if waveform { w * h * 4 } else { 256 }];
    for y in 0..h {
        for x in 0..w {
            let rgb = [(x + y) % 2, x % 2, y % 2];
            for (c, v) in rgb.into_iter().enumerate() {
                let index = x * h + v * (h - 1);
                if waveform && index > 0 {
                    bins[4 * index + c] += 1;
                } else if !waveform && c == 0 {
                    bins[255 * v] += 1;
                }
                pixels.push((v as f32).to_bits());
            }
            pixels.push(1f32.to_bits());
        }
    }
    let groups = if waveform { [w, 1, 1] } else { [2, 1, 1] };
    let bytes = bins.len() * 4;
    bins.push(SENTINEL);
    let mut initial = vec![0u32; bins.len() - 1];
    initial.push(SENTINEL);
    let params = [w as f32, h as f32, 0., 0.].map(f32::to_bits);
    json!({"groups":groups,"buffers":[params],
        "textures":{"t0":{"size":[w,h,1],"channels":4,"data":pixels}},
        "records":{"u0":{"bytes":bytes,"data":initial,"expected":bins}}})
}
