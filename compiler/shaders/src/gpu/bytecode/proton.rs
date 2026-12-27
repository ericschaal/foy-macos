//! Read back the pinned Proton programs with independently computed results.
use super::*;

pub(super) fn buffers(shaders: &BTreeMap<String, hlslcc::Shader>) -> Result<()> {
    many_views(shaders)?;
    // Bind distinct sizes for every view. Raw lengths are bytes, structured
    // lengths are element counts, and only SRVs report their mip count here.
    let texture = |w: usize, h, d| {
        let data = vec![0; w * h * d];
        json!({"size":[w,h,d],"channels":1,"uint":true,"buffer":h == 1,"data":data,"expected":data})
    };
    let x = u32::MAX;
    let expected = [
        [2, 3, x, 1],
        [3, 4, 2, 1],
        [7, x, x, x],
        [12, x, x, x],
        [5, 4, x, x],
        [5, 2, x, x],
        [2, 4, 3, x],
        [9, x, x, x],
        [16, x, x, x],
        [6, 4, x, x],
    ]
    .concat();
    verify(
        "Proton mixed buffer and texture dimensions",
        &json!({
            "kernel":shaders["null_descriptor_resinfo.h:3"],"groups":[1,1,1],
            "textures":{
                "t0":texture(2,3,1),"t1":texture(3,4,2),"t2":texture(7,1,1),
                "u5":texture(5,2,1),"u6":texture(2,4,3),"u7":texture(9,1,1)
            },
            "records":{
                "t3":{"bytes":12,"data":[0,0,0]},"t4":{"bytes":20,"data":([0;5])},
                "u8":{"bytes":16,"data":([0;4])},"u9":{"bytes":24,"data":([0;6])},
                "u10":{"bytes":160,"data":vec![0;40],"expected":expected}
            }
        }),
    )?;

    // Repeat with every queried texture unbound and zero-length buffer views.
    // Structured sizes are zero, but their declared stride remains available.
    let expected = [
        [0, 0, x, 0],
        [0; 4],
        [0, x, x, x],
        [0, x, x, x],
        [0, 4, x, x],
        [0, 0, x, x],
        [0, 0, 0, x],
        [0, x, x, x],
        [0, x, x, x],
        [0, 4, x, x],
    ]
    .concat();
    verify(
        "Proton null descriptor dimensions",
        &json!({
            "kernel":shaders["null_descriptor_resinfo.h:3"],"groups":[1,1,1],
            "records":{
                "u10":{"bytes":160,"data":vec![17;40],"expected":expected}
            }
        }),
    )?;

    let mut test = json!({
        "kernel":shaders["undefined_structured_raw_read_typed.h:3"],"groups":[1,1,1]
    });
    for i in 0..16 {
        let data: Vec<_> = (0..256)
            .map(|j| ((256 * i + j + 1) as f32).to_bits())
            .collect();
        let expected: Vec<_> = (0..256)
            .map(|j| data[j / 4 * 4 + (j % 4).min(i / 4)])
            .collect();
        test["textures"][format!("t{i}")] = json!({
            "size":[64,1,1],"buffer":true,"channels":4,"uint":i%4 < 2,"data":data
        });
        test["records"][format!("u{i}")] =
            json!({"bytes":1024,"data":vec![0;256],"expected":expected});
    }
    verify(
        "Proton sixteen typed inputs and sixteen structured outputs",
        &test,
    )
}

fn many_views(shaders: &BTreeMap<String, hlslcc::Shader>) -> Result<()> {
    // Supply valid, independent views. The two programs consume the same
    // sequence of raw and structured rows, with different output layouts.
    for (name, expand) in [
        ("undefined_typed_read_structured_raw.h:3", true),
        ("undefined_structured_raw_alias.h:3", false),
    ] {
        let shader = &shaders[name];
        assert_eq!(shader.buffer_arguments.typed().count(), 32);
        let mut test = json!({"kernel":shader, "groups":[1,1,1], "records":{}});
        for i in 0..16usize {
            let width = i % 8 / 2 + 1;
            let out_width = if expand { 4 } else { width };
            let readable = 32 + i;
            let writable = 63 - i;
            let data: Vec<_> = (0..64 * width)
                .map(|w| ((i + 1) * 1000 + w) as u32)
                .collect();
            let sentinel = 0xcafef00du32;
            let mut expected = vec![sentinel; 64 * out_width];
            for (row, dst) in expected
                .chunks_exact_mut(out_width)
                .take(writable)
                .enumerate()
            {
                for (lane, word) in dst.iter_mut().enumerate() {
                    let value = if row < readable {
                        data[row * width + lane.min(width - 1)]
                    } else {
                        0
                    };
                    *word = if expand {
                        value
                    } else {
                        value | ((row as u32) << 24)
                    };
                }
            }
            test["records"][format!("t{i}")] = json!({"bytes":readable*width*4,"data":data});
            test["records"][format!("u{i}")] = json!({
                "bytes":writable*out_width*4, "data":vec![sentinel;expected.len()],"expected":expected
            });
        }
        verify(&format!("Proton argument buffer {name}"), &test)?;
    }
    Ok(())
}

fn vertex_only(shaders: &BTreeMap<String, hlslcc::Shader>) -> Result<()> {
    // Deliberately offset both ranges. Attributes include the leading vertices,
    // while the shader IDs and the output record index start at zero.
    let draw = |id: &str| {
        let vs = &shaders[id];
        assert!(vs.vertex_capture.is_some() && vs.vertex_prepass.is_none());
        json!({"vertex":vs, "vertexStart":2, "vertexCount":5, "baseInstance":7, "instances":3})
    };
    verify(
        "Proton empty control point",
        &draw("control_point_phase_vs.h:3"),
    )?;
    for (index, sum) in [(1, 7), (2, 0xfffffff8u32)] {
        let mut test = draw("execute_indirect_tier11_draw.h:3");
        test["buffers"] = json!([[index, 0, 0, 0]]);
        test["records"] = json!({"u0":{
            "bytes":8, "data":[11,0xfffffff8u32,33], "expected":[11,sum,33]
        }});
        verify(&format!("Proton vertex atomic {index}"), &test)?;
    }
    let capture = |id: &str, input: Vec<u32>, mut expected: Vec<u32>| -> Result<()> {
        let vs = &shaders[id];
        let stride = vs.strides["vertex_output"] as usize;
        let slots = vs
            .vertex_capture
            .as_ref()
            .context("missing capture layout")?;
        assert_eq!(stride, 16 * slots.len());
        assert_eq!(expected.len() * 4, 15 * stride);
        let mut test = draw(id);
        let sentinel = 0xcafef00du32;
        expected.extend([sentinel; 4]);
        test["input"] = json!(input);
        test["records"] = json!({"vertex_output":{
            "bytes":15*stride, "data":vec![sentinel;expected.len()], "expected":expected
        }});
        verify(&format!("Proton captured {id}"), &test)?;
        // A short view must not write a partial instance, even into allocated memory.
        test["records"]["vertex_output"]["bytes"] = json!(15 * stride - 1);
        expected[10 * stride / 4..].fill(sentinel);
        test["records"]["vertex_output"]["expected"] = json!(expected);
        verify(&format!("Proton bounded capture {id}"), &test)
    };
    let ids = || (0..3u32).flat_map(|i| (0..5u32).map(move |v| (v, i)));
    capture(
        "d3d12_shaders.c:10407",
        (0..7).flat_map(|i| [101 + i, 13, 14, 15]).collect(),
        ids().flat_map(|(v, i)| [103 + v, i, v, 0]).collect(),
    )?;
    capture(
        "d3d12_geometry_shader.c:1108",
        vec![],
        ids().flat_map(|(v, _)| [v, 0, 0, 0]).collect(),
    )?;
    capture(
        "vs_prim_id_read.h:3",
        vec![],
        ids().flat_map(|(_, i)| [i, 0, 0, 0]).collect(),
    )?;
    let coords = |i: u32| [i as f32 * 2.0, -4.0, 3.0, 1.0];
    let mut expected = Vec::new();
    for (v, i) in ids() {
        let [x, y, z, w] = coords(v + 2).map(|p| p * 0.5);
        for (dx, dy) in [(-0.5, -0.5), (0.5, -0.5), (-0.5, 0.5), (0.5, 0.5)] {
            expected.extend([x + dx, y + dy, z, w].map(f32::to_bits));
        }
        expected.extend([i, 0, 0, 0]);
    }
    capture(
        "dcl_index_range_vs_complex.h:3",
        (0..7).flat_map(|i| coords(i).map(f32::to_bits)).collect(),
        expected,
    )
}

fn nested_switches(shaders: &BTreeMap<String, hlslcc::Shader>) -> Result<()> {
    let vertex = &shaders["vs_mismatch_min16float.h:3"].msl;
    for ([x, y, z, w, flag], pixel) in [
        ([u32::MAX, 0, 0, 0, 1], [1u32, 0, 0, 0]),
        ([0, 0, 0, 0, 0], [2, 0, 0, 0]),
        ([1, 0, 0, 0, 7], [0; 4]),
        ([2, 0, 0, 0, 0], [2, 0, 0, 0]),
        ([3, 0, 0, 0, 0], [0; 4]),
        ([4, 0, 9, 0, 0], [128; 4]),
        ([4, 0, 0x80000007, 0, 1], [14; 4]),
        ([4, 1, 0, 9, 1], [255; 4]),
        ([4, 2, 0, 0, 1], [0, 0, 1, 1]),
        ([4, 3, 7, 9, 1], [14; 4]),
        ([4, 4, 0, 0, 1], [1; 4]),
        ([5, 0, 7, 0, 1], [0; 4]),
    ] {
        verify(
            &format!("Proton nested switch {x} {y} {flag}"),
            &json!({
                "vertex":vertex, "fragment":shaders["d3d12_shaders.c:2170"].msl,
                "uint":true, "color":[x,y,z,w,flag,0,0,0], "expected":pixel.repeat(64)
            }),
        )?;
    }

    // Each inner case returns a different texel. Either default uses the center.
    let texels: Vec<_> = (0..256).map(|i| (i as f32).to_bits()).collect();
    for (x, y) in (-1..=1)
        .flat_map(|x| (-2..=2).map(move |y| (x, y)))
        .chain([(2, 1), (-1, 3)])
    {
        let (u, v) = if (-1..=1).contains(&x) && (-2..=2).contains(&y) {
            (3 + x, 3 + y)
        } else {
            (3, 3)
        };
        let start = (8 * v + u) as usize * 4;
        verify(
            &format!("Proton nested offset {x} {y}"),
            &json!({
                "vertex":vertex, "fragment":shaders["d3d12_shaders.c:5018"].msl,
                "color":[x,y,3,3], "input":texels, "expected":texels[start..start+4].repeat(64)
            }),
        )?;
    }
    Ok(())
}

fn sample_positions(shaders: &BTreeMap<String, hlslcc::Shader>) -> Result<()> {
    let pixel = &shaders["d3d12_shaders.c:12159"];
    let slot = pixel.bindings["t0_positions"].to_string();
    assert_eq!(pixel.bindings["t0"], 0);
    // The destination is single-sampled. Use a nonstandard source pattern.
    let pattern = [[1u32, 6], [12, 14], [6, 11], [10, 2]];
    let positions = pattern
        .as_flattened()
        .iter()
        .map(|&n| (n as f32 / 16.0).to_bits())
        .collect::<Vec<_>>();
    for i in [0u32, 1, 2, 3, 4, u32::MAX] {
        let [x, y] = pattern
            .get(i as usize)
            .copied()
            .unwrap_or([8, 8])
            .map(|n| (n as f32 / 16.0 - 0.5).to_bits());
        verify(
            &format!("Proton sample position {i}"),
            &json!({
                "vertex":shaders["vs_mismatch_min16float.h:3"].msl, "fragment":pixel.msl,
                "color":[i,0,0,0], "positionSlot":slot, "fragmentBuffers":{(slot.clone()):positions},
                "expected":([x,y,0,0].repeat(64))
            }),
        )?;
    }
    Ok(())
}

fn gather_offsets(shaders: &BTreeMap<String, hlslcc::Shader>) -> Result<()> {
    let vertex = &shaders["vs_mismatch_min16float.h:3"].msl;
    let data: Vec<_> = (0..35).map(|i| (i * 17 % 37) as f32 / 64.0).collect();
    let bits: Vec<_> = data.iter().map(|x| x.to_bits()).collect();
    // Include sign extension at both six-bit limits and ignored high bits.
    for (raw, [dx, dy], repeat) in [
        ([1, -2], [1, -2], false),
        ([95, 32], [31, -32], true),
        ([46, 87], [-18, 23], true),
    ] {
        let address = |i: i32, size| {
            if repeat {
                i.rem_euclid(size)
            } else {
                i.clamp(0, size - 1)
            }
        };
        for (line, compare) in [(5291, false), (5619, true)] {
            let shader = &shaders[&format!("d3d12_shaders.c:{line}")];
            let mut expected = Vec::new();
            for i in 0..64 {
                for (u, v) in [(0, 1), (1, 1), (1, 0), (0, 0)] {
                    let x = address(i % 8 + dx + u, 7);
                    let y = address(i / 8 + dy + v, 5);
                    let tap = data[(y * 7 + x) as usize];
                    let value = if compare { f32::from(tap > 0.25) } else { tap };
                    expected.push(value.to_bits());
                }
            }
            verify(
                &format!("Proton gather {raw:?} compare={compare}"),
                &json!({
                    "vertex":vertex, "fragment":shader.msl, "fastFragmentMath":repeat,
                    "color":[7,5,raw[0],raw[1],0.25f32.to_bits(),0,0,0],
                    "samplers":1,"comparison":shader.comparison_samplers,
                    "repeatSamplers":if repeat {vec![0]} else {vec![]},
                    "textures":{"0":{"size":[7,5,1],"channels":1,"depth":compare,"data":bits}},
                    "expected":expected
                }),
            )?;
        }
    }
    Ok(())
}

pub(super) fn graphics(
    shaders: &BTreeMap<String, hlslcc::Shader>,
    probe: &Path,
    root: &Path,
) -> Result<()> {
    vertex_only(shaders)?;
    nested_switches(shaders)?;
    sample_positions(shaders)?;
    gather_offsets(shaders)?;
    let pairs = [
        (
            "varying_mixed",
            "vs_varying_mixed.h:3",
            "ps_varying_mixed.h:3",
        ),
        ("interstage", "vs_interstage.h:3", "ps_interstage.h:3"),
        ("primitive_id", "vs_mismatch.h:3", "ps_mismatch_sv_6.h:3"),
        (
            "mismatch_min16float",
            "vs_mismatch_min16float.h:3",
            "ps_mismatch_min16float.h:3",
        ),
        (
            "atomic_coverage",
            "texture_feedback_vs.h:3",
            "d3d12_shaders.c:11772",
        ),
    ];
    let mut requests = Vec::new();
    for (name, vertex, fragment) in pairs {
        let vs = &shaders[vertex];
        let ps = &shaders[fragment];
        requests.push(json!([
            name,
            Digest::of(vs.msl.as_bytes()),
            Digest::of(ps.msl.as_bytes()),
            vs.attributes,
            ps.targets,
            vs.point_size
        ]));
    }
    fs::write(
        root.join("link-requests.json"),
        serde_json::to_vec(&requests)?,
    )?;
    let linked = compare::link(root, &probe.with_file_name("check-links"))?;
    assert_eq!(linked.len(), pairs.len(), "linked {linked:?}");

    for name in [
        "derivatives",
        "rov",
        "rov_loop",
        "rov_unrolled",
        "rov_sample",
        "atomic_draw",
        "atomic_early",
        "atomic_coverage",
        "msaa",
        "primitive_id",
        "sample_count",
        "eval_sample",
        "eval_centroid",
        "coverage",
        "stencil",
        "ld",
        "ld_uav",
        "sample",
        "sample_bias",
        "sample_grad",
        "sample_lod",
        "gather",
        "gather_po",
    ] {
        let vs = &shaders["texture_feedback_vs.h:3"];
        let (vs, ps) = match name {
            "derivatives" => {
                let ps = &shaders["ps_derivative_hoisting.h:3"];
                assert_eq!(
                    (ps.bindings["b0"], ps.bindings["u0"], ps.bindings["sizes"]),
                    (0, 14, 29)
                );
                (&shaders["vs_derivative_hoisting.h:3"], ps)
            }
            "rov" => (vs, &shaders["d3d12_rov.c:356"]),
            "rov_loop" => (vs, &shaders["d3d12_rov.c:436"]),
            "rov_unrolled" => (vs, &shaders["d3d12_rov.c:527"]),
            "rov_sample" => (vs, &shaders["d3d12_rov.c:637"]),
            "atomic_draw" => (vs, &shaders["draw_uav_only.h:3"]),
            "atomic_early" => (vs, &shaders["ps_early_depth_stencil.h:3"]),
            "atomic_coverage" => (vs, &shaders["d3d12_shaders.c:11772"]),
            "primitive_id" => (
                &shaders["vs_mismatch.h:3"],
                &shaders["ps_mismatch_sv_6.h:3"],
            ),
            "msaa" => (vs, &shaders["ps_multisample_color.h:3"]),
            "sample_count" => (vs, &shaders["d3d12_shaders.c:12012"]),
            "eval_sample" => (
                &shaders["d3d12_shaders.c:12553"],
                &shaders["d3d12_shaders.c:12459"],
            ),
            "eval_centroid" => (
                &shaders["d3d12_shaders.c:12553"],
                &shaders["d3d12_shaders.c:12645"],
            ),
            "coverage" => (vs, &shaders["ps_export_coverage.h:3"]),
            "stencil" => (vs, &shaders["ps_stencil_export.h:3"]),
            _ => (vs, &shaders[&format!("texture_feedback_{name}.h:3")]),
        };
        if name.starts_with("atomic_") {
            let format = if name == "atomic_coverage" {
                "r32Uint"
            } else {
                "r32Sint"
            };
            assert_eq!(ps.atomic_textures, BTreeMap::from([(0, format)]));
        }
        let mut command = Command::new(probe.with_file_name("proton_readback"));
        command
            .current_dir(root.join("msl"))
            .arg(name)
            .arg(Digest::of(vs.msl.as_bytes()).to_string())
            .arg(Digest::of(ps.msl.as_bytes()).to_string());
        let label = format!("Proton {name}");
        verify_instrumented(&label, &mut command, true)?;
        // Instrumentation changes how Metal schedules ordered writes under MSAA.
        if name.starts_with("rov") || !ps.atomic_textures.is_empty() {
            verify_instrumented(&label, &mut command, false)?;
        }
    }
    Ok(())
}
