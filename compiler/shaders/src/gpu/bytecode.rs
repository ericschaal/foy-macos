//! Exercise precompiled D3D test vectors independently of our HLSL frontend.
use super::*;
use std::collections::BTreeSet;

use dxbc::chunks::{
    WritableChunk,
    signature::{SignatureElement, write_signature},
};

fn field(name: &'static str) -> SignatureElement<'static> {
    SignatureElement {
        semantic_name: name.into(),
        semantic_index: 0,
        system_value: 0,
        component_type: 3,
        register: 0,
        mask: 15,
        rw_mask: 0,
        stream: None,
        min_precision: None,
    }
}

fn pixel(
    ops: &[u32],
    inputs: &[SignatureElement<'_>],
    depth: Option<&'static str>,
) -> Result<hlslcc::Shader> {
    let mut outputs = vec![field("SV_Target")];
    if let Some(name) = depth {
        outputs.push(SignatureElement {
            register: u32::MAX,
            mask: 1,
            rw_mask: 14,
            ..field(name)
        });
    }
    hlslcc::translate(&dxbc::build_dxbc(&[
        write_signature(*b"ISGN", inputs),
        write_signature(*b"OSGN", &outputs),
        program(0x50, ops),
    ]))
}

fn program(version: u32, ops: &[u32]) -> WritableChunk {
    let data = [version, ops.len() as u32 + 2]
        .into_iter()
        .chain(ops.iter().copied())
        .flat_map(u32::to_le_bytes)
        .collect();
    WritableChunk {
        fourcc: *b"SHEX",
        data,
    }
}

// The probe rasterizes at z = 0.5. Exercise equality and both labels of
// each shared arm, then read the color and the depth attachment independently.
fn conservative_depth(vertex: &str) -> Result<()> {
    for (name, register, z) in [
        ("SV_DepthGreaterEqual", 0x26001, 0.75f32),
        ("SV_DepthLessEqual", 0x27001, 0.25f32),
    ] {
        #[rustfmt::skip]
        let ops = [
            0x04000059, 0x208e46, 0, 1, 0x03000065, 0x1020f2, 0, 0x02000065, register, 0x02000068, 1,
            0x0400004c, 0x20800a, 0, 0, // switch b0[0].x
            0x03000006, 0x4001, 1, 0x03000006, 0x4001, 3,
            0x05000036, 0x100012, 0, 0x4001, z.to_bits(), 0x01000002,
            0x0100000a, 0x05000036, 0x100012, 0, 0x4001, 0.5f32.to_bits(), 0x01000002,
            0x01000017, 0x05000036, 0x1020f2, 0, 0x100006, 0,
            0x04000036, register, 0x10000a, 0, 0x0100003e,
        ];
        let fragment = pixel(&ops, &[], Some(name))?;
        for selector in [1, 2, 3] {
            let value = if selector == 2 { 0.5 } else { z }.to_bits();
            verify(
                &format!("{name} switch {selector}"),
                &json!({
                    "vertex":vertex, "fragment":fragment.msl, "color":[selector,0,0,0],
                    "expected":vec![value;64*4], "depth":vec![value;64]
                }),
            )?;
        }
    }
    Ok(())
}

fn position_xy() -> SignatureElement<'static> {
    SignatureElement {
        system_value: 1,
        rw_mask: 3,
        ..field("SV_Position")
    }
}

fn vertex_mad() -> Vec<u8> {
    let input = SignatureElement {
        rw_mask: 15,
        ..field("POSITION")
    };
    let position = SignatureElement {
        system_value: 1,
        ..field("SV_Position")
    };
    #[rustfmt::skip]
    let ops = [
        0x04000059, 0x208e46, 0, 2, 0x0300005f, 0x1010f2, 0, 0x04000067, 0x1020f2, 0, 1,
        0x02000068, 1,
        0x05000036, 0x1020b2, 0, 0x101e46, 0, // mov o0.xyw, v0
        0x0c000032, 0x100012, 0, 0x20800a, 0, 0, 0x20801a, 0, 0, 0x20800a, 0, 1,
        0x0b000032, 0x102042, 0, 0x20802a, 0, 0, 0x20803a, 0, 0, 0x10000a, 0,
        0x0100003e,
    ];
    dxbc::build_dxbc(&[
        write_signature(*b"ISGN", &[input]),
        write_signature(*b"OSGN", &[position]),
        program(0x10050, &ops),
    ])
}

fn fragment_mad() -> Vec<u8> {
    #[rustfmt::skip]
    let ops = [
        0x04000059, 0x208e46, 0, 2, 0x03000065, 0x1020f2, 0, 0x02000068, 1,
        0x0c000032, 0x100012, 0, 0x20800a, 0, 0, 0x20801a, 0, 0, 0x20800a, 0, 1,
        0x0b000032, 0x1020f2, 0, 0x20802a, 0, 0, 0x20803a, 0, 0, 0x10000a, 0,
        0x0100003e,
    ];
    dxbc::build_dxbc(&[
        write_signature(*b"ISGN", &[]),
        write_signature(*b"OSGN", &[field("SV_Target")]),
        program(0x50, &ops),
    ])
}

#[test]
fn unity_graphics_mad_rounds_once() -> Result<()> {
    for code in [vertex_mad(), fragment_mad()] {
        let unity = hlslcc::translate_unity_graphics(&code, Default::default())?
            .context("missing stage")?;
        assert_eq!(unity.msl.matches("fma(").count(), 2, "{:?}", unity.stage);
        assert!(!hlslcc::translate(&code)?.msl.contains("fma("));
    }
    Ok(())
}

// The first MAD rounds -2048.5² to -4196352. Only a fused second MAD
// recovers 0.25 in both the depth and color attachments.
fn unity_graphics_mad() -> Result<()> {
    let vertex = hlslcc::translate_unity_graphics(&vertex_mad(), Default::default())?
        .context("missing vertex")?;
    let fragment = hlslcc::translate_unity_graphics(&fragment_mad(), Default::default())?
        .context("missing fragment")?;
    let cb = [2048.5f32, -2048.5, 2048.5, 2048.5, 0., 0., 0., 0.].map(f32::to_bits);
    for fast in [false, true] {
        verify(
            &format!("Unity MAD depth and color fast math={fast}"),
            &json!({
                "vertex":vertex.msl, "fastVertexMath":fast, "buffers":[cb],
                "fragment":fragment.msl, "fastFragmentMath":fast, "color":cb,
                "expected":vec![0.25f32.to_bits();256], "depth":vec![0.25f32.to_bits();64]
            }),
        )?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
enum Normal {
    Direct,
    Constant([u32; 3]),
    Instance([u32; 3]),
}

fn normal_vertex(
    name: &'static str,
    transform: Normal,
    shared: bool,
) -> (Vec<u8>, hlslcc::UnityLayout) {
    let position = SignatureElement {
        rw_mask: 15,
        ..field("POSITION")
    };
    let normal = SignatureElement {
        register: 1,
        mask: 7,
        rw_mask: 7,
        ..field(name)
    };
    let clip = SignatureElement {
        system_value: 1,
        ..field("SV_Position")
    };
    let varying = SignatureElement {
        register: 1,
        ..field("TEXCOORD")
    };
    let mut inputs = vec![position, normal];
    let mut layout = hlslcc::UnityLayout::default();
    let mut ops = vec![
        0x04000059, 0x208e46, 0, 3, 0x0300005f, 0x1010f2, 0, 0x0300005f, 0x101072, 1,
    ];
    if matches!(transform, Normal::Instance(_)) {
        layout.instances.insert(1, (0, 3));
        inputs.push(SignatureElement {
            register: 2,
            system_value: 8,
            component_type: 1,
            mask: 1,
            rw_mask: 1,
            ..field("SV_InstanceID")
        });
        ops.extend([0x04000859, 0x208e46, 1, 6, 0x04000060, 0x101012, 2, 8]);
    }
    #[rustfmt::skip]
    ops.extend([
        0x04000067, 0x1020f2, 0, 1, 0x03000065, 0x1020f2, 1, 0x02000068, 6,
        0x05000036, 0x1020f2, 0, 0x101e46, 0, // mov o0, v0
    ]);
    if let Normal::Constant(rows) | Normal::Instance(rows) = transform {
        // Load all rows before the three DP3s, as in Unity's vegetation shaders.
        for (i, row) in rows.into_iter().enumerate() {
            let dst = 3 + i as u32;
            if matches!(transform, Normal::Instance(_)) {
                ops.extend([0x08000036, 0x100072, dst, 0x6208e46, 1, row, 0x10100a, 2]);
            } else {
                ops.extend([0x06000036, 0x100072, dst, 0x208e46, 0, row]);
            }
        }
        for i in 0..3 {
            let dst = 0x100002 | (0x10 << i);
            ops.extend([0x07000010, dst, 0, 0x101e46, 1, 0x100e46, 3 + i]);
        }
    } else {
        ops.extend([0x05000036, 0x100072, 0, 0x101e46, 1]); // mov r0.xyz, v1.xyz
    }
    #[rustfmt::skip]
    ops.extend([
        0x07000010, 0x100012, 1, 0x100e46, 0, 0x100e46, 0, // dp3 r1.x, r0, r0
        0x05000044, 0x100012, 1, 0x10000a, 1, // rsq r1.x, r1.x
        0x07000038, 0x1000f2, 2, 0x100006, 1, 0x100a46, 0, // mul r2, r1.xxxx, r0.xyzz
    ]);
    if shared {
        ops.extend([0x07000000, 0x1020f2, 1, 0x100e46, 2, 0x100006, 1]);
    } else {
        ops.extend([0x05000036, 0x1020f2, 1, 0x100e46, 2]);
    }
    ops.push(0x0100003e);
    let bytes = dxbc::build_dxbc(&[
        write_signature(*b"ISGN", &inputs),
        write_signature(*b"OSGN", &[clip, varying]),
        program(0x10050, &ops),
    ]);
    (bytes, layout)
}

#[test]
fn unity_only_guards_normalization_of_the_measured_normal() -> Result<()> {
    let matrix = Normal::Constant([0, 1, 2]);
    for (name, rows, shared, guard) in [
        ("TANGENT", matrix, false, false),
        ("NORMAL", Normal::Constant([0, 2, 1]), false, false),
        ("NORMAL", Normal::Instance([1, 0, 2]), false, false),
        ("NORMAL", Normal::Instance([1, 2, 3]), false, false),
        ("NORMAL", matrix, true, false),
        ("NORMAL", Normal::Direct, false, true),
        ("NORMAL", matrix, false, true),
        ("NORMAL", Normal::Instance([0, 1, 2]), false, true),
    ] {
        let (code, layout) = normal_vertex(name, rows, shared);
        let unity = hlslcc::translate_unity_graphics(&code, layout)?.context("vertex")?;
        assert!(unity.msl.contains("rsqrt("));
        assert_eq!(
            unity.msl.contains("== 0.0f ? 1.0f"),
            guard,
            "{name} {rows:?} {shared}"
        );
        assert!(!hlslcc::translate(&code)?.msl.contains("== 0.0f ? 1.0f"));
    }
    Ok(())
}

fn unity_normals() -> Result<()> {
    let fragment = r#"#include <metal_stdlib>
using namespace metal;
struct Input { float4 normal [[user(TEXCOORD0)]]; };
fragment float4 xlatMtlMain(Input i [[stage_in]]) { return i.normal; }"#;
    let (matrix, _) = transforms();
    for rows in [
        Normal::Direct,
        Normal::Constant([0, 1, 2]),
        Normal::Instance([0, 1, 2]),
    ] {
        let (code, layout) = normal_vertex("NORMAL", rows, false);
        let vertex = hlslcc::translate_unity_graphics(&code, layout)?.context("missing vertex")?;
        let buffers = if matches!(rows, Normal::Instance(_)) {
            json!([vec![0; 12], matrix])
        } else {
            json!([matrix])
        };
        for z in [0f32, 2f32.powi(-50)] {
            let unit = if z == 0. { 0 } else { 1f32.to_bits() };
            verify(
                &format!("Unity normal {rows:?} z={z}"),
                &json!({
                    "vertex":vertex.msl, "fragment":fragment, "fastVertexMath":true,
                    "buffers":buffers, "attributes":[([0,0,z.to_bits(),0].repeat(3))],
                    "expected":([0,0,unit,unit].repeat(64))
                }),
            )?;
        }
    }
    Ok(())
}

// The same two-row declaration can describe a fixed or a flexible Unity array.
fn instance_bounds() -> Result<()> {
    let instance = SignatureElement {
        component_type: 1,
        mask: 1,
        rw_mask: 1,
        ..field("SV_InstanceID")
    };
    #[rustfmt::skip]
    let ops = [
        0x04000059, 0x208e46, 0, 1, 0x04000859, 0x208e46, 1, 2,
        0x03000862, 0x101012, 0, 0x03000065, 0x1020f2, 0,
        0x07000036, 0x1020f2, 0, 0x4208e46, 1, 0x10100a, 0, // mov o0, cb1[v0.x]
        0x0100003e,
    ];
    let code = dxbc::build_dxbc(&[
        write_signature(*b"ISGN", &[instance]),
        write_signature(*b"OSGN", &[field("SV_Target")]),
        program(0x50, &ops),
    ]);
    let vertex = r#"#include <metal_stdlib>
using namespace metal;
struct V { float4 position [[position]]; uint id [[user(SV_InstanceID0)]]; };
vertex V xlatMtlMain(uint i [[vertex_id]]) {
    float2 xy = float2((i << 1) & 2, i & 2) * 2.0f - 1.0f;
    return { float4(xy, 0.5f, 1.0f), 2u };
}"#;
    let mut buffer = vec![1f32.to_bits(); 16];
    buffer[8..12].fill(0.5f32.to_bits());
    for (flexible, start, want) in [(false, 0, 0.), (true, 0, 0.5), (true, 1, 0.)] {
        let mut layout = hlslcc::UnityLayout::default();
        if flexible {
            layout.instances.insert(1, (0, 1));
        }
        let shader =
            hlslcc::translate_unity_graphics(&code, layout)?.context("missing fragment")?;
        verify(
            &format!("Unity array flexible={flexible} start={start}"),
            &json!({"vertex":vertex,"fragment":shader.msl,"color":[start,0,0,0],
                "fragmentBuffers":{"1":buffer}, "expected":vec![f32::to_bits(want);256]}),
        )?;
    }
    Ok(())
}

// Instance data and rasterizer state occupy different lanes in one DXBC input.
// The rasterizer supplies the face, so the vertex must only supply the varying.
fn packed_face() -> Result<()> {
    let instance = SignatureElement {
        component_type: 1,
        mask: 1,
        rw_mask: 1,
        ..field("SV_InstanceID")
    };
    let face = SignatureElement {
        component_type: 1,
        system_value: 9,
        mask: 2,
        rw_mask: 2,
        ..field("SV_IsFrontFace")
    };
    let vertex = r#"#include <metal_stdlib>
using namespace metal;
struct V { float4 position [[position]]; uint4 data [[user(locn0)]]; };
vertex V xlatMtlMain(uint i [[vertex_id]]) {
    float2 xy = float2((i << 1) & 2, i & 2) * 2.0f - 1.0f;
    return { float4(xy, 0.5f, 1.0f), uint4(as_type<uint>(2.0f), 0, 0, 0) };
}"#;
    #[rustfmt::skip]
    let ops = [
        0x03000862, 0x101012, 0, 0x04000863, 0x101022, 0, 9,
        0x03000065, 0x1020f2, 0, 0x02000068, 1,
        0x09000037, 0x100012, 0, 0x10101a, 0, 0x10100a, 0, 0x4001, 0.25f32.to_bits(),
        0x05002042, 0x102012, 0, 0x10000a, 0, // ceil_sat
        0x05002040, 0x102022, 0, 0x10000a, 0, // round_ne_sat
        0x05002041, 0x102042, 0, 0x10000a, 0, // floor_sat
        0x05002043, 0x102082, 0, 0x10000a, 0, // trunc_sat
        0x0100003e,
    ];
    let fragment = pixel(&ops, &[instance, face], None)?;
    for reverse in [false, true] {
        let bit = if reverse { 0 } else { 1f32.to_bits() };
        verify(
            &format!("Packed front face reverse={reverse}"),
            &json!({"vertex":vertex, "fragment":fragment.msl, "reverse":reverse,
                "expected":([1f32.to_bits(),bit,bit,bit].repeat(64))}),
        )?;
    }
    Ok(())
}

// The helper at x=3 reads one row beyond b0. Its zero participates in
// the derivative even though that lane takes the other branch.
fn indexed_derivative(vertex: &str) -> Result<()> {
    #[rustfmt::skip]
    let ops = [
        0x04000859,0x208e46,0,4,
        0x04002064,0x101032,0,1, 0x03000065,0x1020f2,0, 0x02000068,1,
        0x07000031,0x100012,0,0x10100a,0,0x4001,3f32.to_bits(),
        0x0304001f,0x10000a,0,
        0x0500001c,0x100012,0,0x10100a,0,
        0x0a000038,0x100022,0,0x10101a,0,0x620800a,0,1,0x10000a,0,
        0x0500007b,0x1020f2,0,0x10001a,0,
        0x01000012,0x05000036,0x1020f2,0,0x4001,0,0x01000015,0x0100003e,
    ];
    let fragment = pixel(&ops, &[position_xy()], None)?;
    let rows = (0..4)
        .flat_map(|x| [(x as f32).to_bits(); 4])
        .collect::<Vec<_>>();
    let expected = (0..64)
        .flat_map(|i| {
            let y = (i / 8) as f32 + 0.5;
            [match i % 8 {
                0 | 1 => y.to_bits(),
                2 => (-3. * y).to_bits(),
                _ => 0,
            }; 4]
        })
        .collect::<Vec<_>>();
    verify(
        "Divergent indexed constant derivative",
        &json!({
            "vertex":vertex, "fragment":fragment.msl,
            "fragmentBuffers":{"0":rows}, "expected":expected,
        }),
    )
}

// Differentiate x*y across the split quad. Fine differences vary by row
// or column. Coarse differences use the quad's top row or left column.
fn split_derivatives(vertex: &str) -> Result<()> {
    #[rustfmt::skip]
    let ops = [
        0x04002064, 0x101032, 0, 1, 0x03000065, 0x1020f2, 0, 0x02000068, 1,
        0x07000031, 0x100012, 0, 0x10100a, 0, 0x4001, 3f32.to_bits(),
        0x0304001f, 0x10000a, 0, // if x < 3
        0x07000038, 0x100012, 0, 0x10100a, 0, 0x10101a, 0, // r0.x = x*y
        0x0500007b, 0x102012, 0, 0x10000a, 0, // dx fine
        0x0500007d, 0x102022, 0, 0x10000a, 0, // dy fine
        0x0500007a, 0x102042, 0, 0x10000a, 0, // dx coarse
        0x0500007c, 0x102082, 0, 0x10000a, 0, // dy coarse
        0x01000012, 0x05000036, 0x1020f2, 0, 0x4001, 0, 0x01000015, 0x0100003e,
    ];
    let fragment = pixel(&ops, &[position_xy()], None)?;
    let expected: Vec<_> = (0..64)
        .flat_map(|i| {
            let (x, y) = (i % 8, i / 8);
            if x < 3 {
                [y, x, y & !1, x & !1].map(|v| (v as f32 + 0.5).to_bits())
            } else {
                [0; 4]
            }
        })
        .collect();
    verify(
        "Divergent fine and coarse derivatives",
        &json!({"vertex":vertex, "fragment":fragment.msl, "expected":expected}),
    )
}

// The split at x = 3 cuts through a quad. At one texel per pixel, bias
// selects the mip without changing which lanes execute the output write.
fn biased_mip(vertex: &str) -> Result<()> {
    #[rustfmt::skip]
    let ops = [
        0x04000059, 0x208e46, 0, 1, 0x0300005a, 0x106000, 0, 0x04001858, 0x107000, 0, 0x5555,
        0x04002064, 0x101032, 0, 1, 0x03000065, 0x1020f2, 0, 0x02000068, 1,
        0x07000031, 0x100012, 0, 0x10100a, 0, 0x4001, 3f32.to_bits(),
        0x0304001f, 0x10000a, 0, // if x < 3
        0x07000038, 0x100032, 0, 0x101046, 0, 0x4001, 0.125f32.to_bits(),
        0x0c00004a, 0x1020f2, 0, 0x100046, 0, 0x107e46, 0, 0x106000, 0, 0x20800a, 0, 0,
        0x01000012, 0x05000036, 0x1020f2, 0, 0x4001, 0, 0x01000015, 0x0100003e,
    ];
    let fragment = pixel(&ops, &[position_xy()], None)?;
    let base: Vec<_> = (1..=64).map(|i| (i as f32).to_bits()).collect();
    let mip: Vec<_> = (65..=80).map(|i| (i as f32).to_bits()).collect();
    for bias in [0f32, 1.] {
        let expected: Vec<_> = (0..64)
            .flat_map(|i| {
                let (x, y) = (i % 8, i / 8);
                [if x >= 3 {
                    0
                } else if bias == 0. {
                    base[i]
                } else {
                    mip[y / 2 * 4 + x / 2]
                }; 4]
            })
            .collect();
        verify(
            &format!("Divergent mip bias {bias}"),
            &json!({
                "vertex":vertex, "fragment":fragment.msl,
                "color":[bias.to_bits(),0,0,0], "samplers":1, "mipSamplers":[0],
                "textures":{"0":{"size":[8,8,1],"channels":4,
                    "data":base.iter().flat_map(|&v| [v;4]).collect::<Vec<_>>(),
                    "mip1":mip.iter().flat_map(|&v| [v;4]).collect::<Vec<_>>() }},
                "expected":expected,
            }),
        )?;
    }
    Ok(())
}

// Sample three projections at each of three independently selected layers.
// Boundaries at pixels 3 and 5 split quads. Double the running sum so
// swapping two reads changes the answer without any floating-point error.
fn array_layers(last_lod: u32) -> Result<String> {
    #[rustfmt::skip]
    let mut ops = vec![
        0x04000059, 0x208e46, 0, 1, 0x0300005a, 0x106000, 0, 0x04004058, 0x107000, 0, 0x5555,
        0x04002064, 0x101032, 0, 1, 0x03000065, 0x1020f2, 0, 0x02000068, 4,
        0x07000038, 0x100032, 0, 0x101046, 0, 0x4001, 0.125f32.to_bits(),
        0x07000038, 0x100032, 1, 0x101046, 0, 0x4001, 0.375f32.to_bits(),
        0x05000041, 0x100032, 1, 0x100046, 1,
        0x05000036, 0x1000f2, 2, 0x4001, 0,
    ];
    for layer in [0x10000a, 0x10001a, 0x20800a] {
        if layer == 0x20800a {
            ops.extend([0x06000036, 0x100042, 0, layer, 0, 0]); // cb0[0].x
        } else {
            ops.extend([0x05000036, 0x100042, 0, layer, 1]); // floor(position.xy * 3 / 8)
        }
        for coord in [0x100246, 0x100216, 0x100206] {
            let lod = if layer == 0x20800a { last_lod } else { 0 };
            #[rustfmt::skip]
            ops.extend([
                0x0b000048, 0x1000f2, 3, coord, 0, 0x107e46, 0, 0x106000, 0, 0x4001, lod,
                0x09000032, 0x1000f2, 2, 0x100e46, 2, 0x4001, 2f32.to_bits(), 0x100e46, 3,
            ]);
        }
    }
    ops.extend([0x05000036, 0x1020f2, 0, 0x100e46, 2, 0x0100003e]);
    Ok(pixel(&ops, &[position_xy()], None)?.msl)
}

#[test]
fn matching_array_layers_require_matching_levels() -> Result<()> {
    assert_eq!(array_layers(0)?.matches(" ? t0.sample(").count(), 6);
    assert_eq!(
        array_layers(1f32.to_bits())?
            .matches(" ? t0.sample(")
            .count(),
        3
    );
    Ok(())
}

fn array_layer_readback(vertex: &str) -> Result<()> {
    let fragment = array_layers(0)?;
    let data: Vec<_> = (1..=768).map(|i| (i as f32).to_bits()).collect();
    let expected: Vec<_> = (0..64)
        .flat_map(|i| {
            let (x, y) = (i % 8, i / 8);
            let layers = [(3 * x + 1) / 8, (3 * y + 1) / 8, 1];
            [1, 2, 3, 4].map(|channel| {
                let mut sum = 0;
                for layer in layers {
                    for pixel in [8 * y + x, 8 * x + y, 8 * x + x] {
                        sum = 2 * sum + (64 * layer + pixel) * 4 + channel;
                    }
                }
                (sum as f32).to_bits()
            })
        })
        .collect();
    verify(
        "Array layer reuse",
        &json!({
            "vertex":vertex, "fragment":fragment, "fastFragmentMath":true,
            "color":[1f32.to_bits(),0,0,0], "samplers":1,
            "textures":{"0":{"size":[8,8,3],"channels":4,"data":data}},
            "expected":expected,
        }),
    )
}

const LAYERS: [u32; 3] = [0x10000a, 0x10001a, 0x10002a]; // r1.x, r1.y, r1.z

fn array_inputs(temps: u32, second_view: bool) -> Vec<u32> {
    #[rustfmt::skip]
    let mut ops = vec![
        0x04000059, 0x208e46, 0, 1, // dcl_constantbuffer cb0[1]
        0x0300005a, 0x106000, 0, // dcl_sampler s0
        0x04004058, 0x107000, 0, 0x5555, // dcl_resource_texture2darray t0
        0x04001858, 0x107000, 1, 0x5555, // dcl_resource_texture2d t1 (LUT)
    ];
    if second_view {
        ops.extend([0x04004058, 0x107000, 2, 0x5555]); // t2
    }
    #[rustfmt::skip]
    ops.extend([
        0x04002064, 0x101032, 0, 1, // dcl_input_ps_sv linearNoperspective v0.xy, position
        0x03000065, 0x1020f2, 0, // dcl_output o0.xyzw
        0x02000068, temps, // dcl_temps
        // r0.xy = v0.xy * 0.125 (base UV)
        0x07000038, 0x100032, 0, 0x101046, 0, 0x4001, 0.125f32.to_bits(),
        // r1.xy = floor(v0.xy * 0.375) -> layers L0 = r1.x, L1 = r1.y; L2 = cb0[0].x
        0x07000038, 0x100032, 1, 0x101046, 0, 0x4001, 0.375f32.to_bits(),
        0x05000041, 0x100032, 1, 0x100046, 1,
        0x06000036, 0x100042, 1, 0x20800a, 0, 0, // r1.z = cb0[0].x (L2)
    ]);
    ops
}

fn scaled_uvs(ops: &mut Vec<u32>) {
    // For each corner k in 0..3: LUT u = layer * 0.25 + 0.125, scale = t1.sample(s0, (u, 0.5), 0).x,
    // scaled uv in r2/r3/r4.xy = r0.xy * scale.
    for (k, &lsw) in LAYERS.iter().enumerate() {
        let reg = (k + 2) as u32;
        #[rustfmt::skip]
        ops.extend([
            // r{reg}.x = mad(layer, 0.25, 0.125)
            0x09000032, 0x100012, reg, lsw, 1, 0x4001, 0.25f32.to_bits(), 0x4001, 0.125f32.to_bits(),
            // r{reg}.y = 0.5
            0x05000036, 0x100022, reg, 0x4001, 0.5f32.to_bits(),
            // r{reg}.xyzw = sample_l t1, s0, r{reg}.xy, 0
            0x0b000048, 0x1000f2, reg, 0x100046, reg, 0x107e46, 1, 0x106000, 0, 0x4001, 0,
            // r{reg}.xy = r0.xy * r{reg}.xx
            0x07000038, 0x100032, reg, 0x100046, 0, 0x100006, reg,
            // r{reg}.z = layer
            0x05000036, 0x100042, reg, lsw, 1,
        ]);
    }
}

fn triplanar_arm(ops: &mut Vec<u32>, uv_reg: u32, out_reg: u32, lod: u32, last_weight: f32) {
    #[rustfmt::skip]
    ops.extend([
        // r8 = t0.sample(s0, (uv.x, uv.y), layer, lod)
        0x0b000048, 0x1000f2, 8, 0x100246, uv_reg, 0x107e46, 0, 0x106000, 0, 0x4001, lod,
        // r{out} = t0.sample(s0, (uv.y, uv.x), layer, lod)
        0x0b000048, 0x1000f2, out_reg, 0x100216, uv_reg, 0x107e46, 0, 0x106000, 0, 0x4001, lod,
        // r{out} = r{out} * 2.0
        0x07000038, 0x1000f2, out_reg, 0x100e46, out_reg, 0x4001, 2f32.to_bits(),
        // r{out} = mad(4.0, r8, r{out})
        0x09000032, 0x1000f2, out_reg, 0x4001, 4f32.to_bits(), 0x100e46, 8, 0x100e46, out_reg,
        // r8 = t0.sample(s0, (uv.x, uv.x), layer, lod)
        0x0b000048, 0x1000f2, 8, 0x100206, uv_reg, 0x107e46, 0, 0x106000, 0, 0x4001, lod,
        // r{out} = mad(last_weight, r8, r{out})
        0x09000032, 0x1000f2, out_reg, 0x4001, last_weight.to_bits(), 0x100e46, 8, 0x100e46, out_reg,
    ]);
}

fn near_arms(ops: &mut Vec<u32>, last_lod: u32) {
    scaled_uvs(ops);
    for k in 0..3 {
        triplanar_arm(ops, k + 2, k + 5, if k == 2 { last_lod } else { 0 }, 1.0);
    }
}

fn congruent_array_arms(last_lod: u32, before_combine: &[u32]) -> Result<String> {
    let mut ops = array_inputs(9, false);
    near_arms(&mut ops, last_lod);
    ops.extend_from_slice(before_combine);
    blend_three(ops)
}

fn dependent_array_arms() -> Result<String> {
    let mut ops = array_inputs(9, false);
    // The third sample uses the second blend's red channel as its layer.
    for (k, (src, reg)) in [(LAYERS[0], 1), (LAYERS[1], 1), (LAYERS[0], 6)]
        .into_iter()
        .enumerate()
    {
        let uv = k as u32 + 2;
        ops.extend([0x05000036, 0x100032, uv, 0x100046, 0]);
        ops.extend([0x05000036, 0x100042, uv, src, reg]);
        triplanar_arm(&mut ops, uv, k as u32 + 5, 0, 2.0);
    }
    blend_three(ops)
}

fn blend_three(mut ops: Vec<u32>) -> Result<String> {
    // Combine r5 + 2*r6 + 4*r7 -> o0
    #[rustfmt::skip]
    ops.extend([
        0x09000032, 0x1000f2, 5, 0x4001, 2f32.to_bits(), 0x100e46, 6, 0x100e46, 5,
        0x09000032, 0x1020f2, 0, 0x4001, 4f32.to_bits(), 0x100e46, 7, 0x100e46, 5,
        0x0100003e,
    ]);
    Ok(pixel(&ops, &[position_xy()], None)?.msl)
}

// A layer comparison can feed a named predicate. Exclude per-texel reuse selects.
fn blend_layer_checks(msl: &str) -> usize {
    msl.lines()
        .filter(|line| !line.contains(".sample("))
        .filter(|line| line.contains(") != as_type<uint>(") || line.contains(") == as_type<uint>("))
        .count()
}

#[test]
fn congruent_array_arms_fold_blended_results_and_respect_derivatives() -> Result<()> {
    let folded = congruent_array_arms(0, &[])?;
    assert_eq!(folded.matches(" ? t0.sample(").count(), 0);
    assert!(folded.contains("if ("));
    assert!(folded.contains(" | d02_"));
    assert!(folded.contains(" & d02_"));
    assert!(folded.contains("} else {"));
    assert!(folded.contains(" ? "));
    assert!(!folded.contains("if (as_type<uint>("));
    assert_eq!(blend_layer_checks(&folded), 3);
    let mismatch_lod = congruent_array_arms(1f32.to_bits(), &[])?;
    assert_eq!(blend_layer_checks(&mismatch_lod), 1); // only corner 1 folds
    let derivative = [
        0x0500000b, 0x100012, 8, 0x10000a, 0, // deriv_rtx r8.x, r0.x
        0x07000000, 0x1000f2, 5, 0x100e46, 5, 0x100006, 8, // add r5, r5, r8.xxxx
    ];
    let guarded = congruent_array_arms(0, &derivative)?;
    assert_eq!(blend_layer_checks(&guarded), 0);
    Ok(())
}

// Independent near/far arms can share guards and hoist the derivative between them.
#[derive(Clone, Copy, Debug)]
enum PairCase {
    Shared,
    OtherTexture,
    DependentGap,
    ConvertedLod,
    FarReadsNear,
    MixedChannels(u32),
    SignedBits,
    UnsignedBits,
    EscapingNear,
    LayerWeights([usize; 3]),
}

fn paired_array_arms(case: PairCase) -> Result<String> {
    let second_tex = if matches!(case, PairCase::OtherTexture) {
        2
    } else {
        0
    };
    let mut ops = array_inputs(15, true);
    near_arms(&mut ops, 0);
    // dfdx(position.x) selects mip 1 for the far samples.
    ops.extend([0x0500000b, 0x100012, 8, 0x10100a, 0]);
    if matches!(case, PairCase::ConvertedLod) {
        // The large explicit level clamps to mip 1 without entering the blend.
        ops.extend([0x0500002b, 0x100012, 8, 0x10000a, 8]);
    }
    if matches!(case, PairCase::DependentGap) {
        #[rustfmt::skip]
        ops.extend([
            0x07000000, 0x100012, 8, 0x10000a, 8, 0x10000a, 5, // add r8.x, r8.x, r5.x
        ]);
    }
    // Reading r6.x here requires the second near arm before the first far arm.
    let first_lod = if matches!(case, PairCase::FarReadsNear) {
        6
    } else {
        8
    };
    for k in 0..3u32 {
        let uv_reg = k + 2;
        let out_reg = k + 9;
        #[rustfmt::skip]
        ops.extend([
            0x0b000048, 0x1000f2, 12, 0x100256, uv_reg, 0x107e46, second_tex, 0x106000, 0, 0x10000a, first_lod,
            0x0b000048, 0x1000f2, out_reg, 0x100246, uv_reg, 0x107e46, second_tex, 0x106000, 0, 0x10000a, 8,
            0x07000038, 0x1000f2, out_reg, 0x100e46, out_reg, 0x4001, 2f32.to_bits(),
            0x09000032, 0x1000f2, out_reg, 0x4001, 4f32.to_bits(), 0x100e46, 12, 0x100e46, out_reg,
            0x0b000048, 0x1000f2, 12, 0x100216, uv_reg, 0x107e46, second_tex, 0x106000, 0, 0x10000a, 8,
            0x09000032, 0x1000f2, out_reg, 0x4001, 1f32.to_bits(), 0x100e46, 12, 0x100e46, out_reg,
        ]);
    }
    // Replace selected channels of the near result with the external layer.
    let mixed = match case {
        PairCase::MixedChannels(mask) => Some((mask, None)),
        PairCase::SignedBits => Some((0b1010, Some(0x0500002b))), // itof
        PairCase::UnsignedBits => Some((0b1010, Some(0x05000056))), // utof
        _ => None,
    };
    for k in 0..3u32 {
        if let Some((mask, cast)) = mixed {
            ops.extend([
                0x05000036,
                0x100002 | (mask << 4),
                5 + k,
                LAYERS[k as usize],
                1,
            ]);
            if let Some(op) = cast {
                ops.extend([op, 0x1000f2, 5 + k, 0x100e46, 5 + k]);
            }
            #[rustfmt::skip]
            ops.extend([
                0x07000000, 0x1000f2, 12 + k, 0x100e46, 9 + k, 0x100e46, 5 + k,
            ]);
            continue;
        }
        let (src, index) = match case {
            PairCase::LayerWeights(weights) => (LAYERS[weights[k as usize]], 1),
            _ => (0x4001, 0.25f32.to_bits()),
        };
        #[rustfmt::skip]
        ops.extend([
            0x09000032, 0x1000f2, 12 + k, src, index, 0x100e46, 9 + k, 0x100e46, 5 + k,
        ]);
    }
    // Final blend r12 + 2*r13 + 4*r14, plus r5 when the near result escapes.
    #[rustfmt::skip]
    ops.extend([
        0x09000032, 0x1000f2, 12, 0x4001, 2f32.to_bits(), 0x100e46, 13, 0x100e46, 12,
        0x09000032, 0x1000f2, 12, 0x4001, 4f32.to_bits(), 0x100e46, 14, 0x100e46, 12,
    ]);
    if matches!(case, PairCase::EscapingNear) {
        #[rustfmt::skip]
        ops.extend([
            0x07000000, 0x1020f2, 0, 0x100e46, 12, 0x100e46, 5,
            0x0100003e,
        ]);
    } else {
        #[rustfmt::skip]
        ops.extend([
            0x05000036, 0x1020f2, 0, 0x100e46, 12,
            0x0100003e,
        ]);
    }
    let shader = pixel(&ops, &[position_xy()], None)?;
    assert_eq!(shader.targets, [("float4", 0)]);
    assert_eq!(shader.constants[&0], 16);
    for (name, slot) in [("s0", 0), ("b0", 0), ("t0", 0), ("t1", 1), ("t2", 2)] {
        assert_eq!(shader.bindings[name], slot);
    }
    Ok(shader.msl)
}

fn shared_arm(msl: &str) -> Result<&str> {
    msl.split_once("} else {")
        .map(|(_, arm)| arm)
        .context("folded array arm")
}

fn four_array_groups(layers: u32) -> Result<String> {
    let end = 9 + 4 * layers;
    let mut ops = array_inputs(end, false);
    for k in 0..4 * layers {
        let layer = k % layers;
        let uv = 2 + layer;
        ops.extend([0x05000036, 0x100032, uv, 0x100046, 0]);
        ops.extend([0x05000036, 0x100042, uv, LAYERS[layer as usize], 1]);
        triplanar_arm(&mut ops, uv, 9 + k, ((k / layers) as f32).to_bits(), 2.0);
    }
    for k in 10..end {
        ops.extend([0x07000000, 0x1000f2, 9, 0x100e46, 9, 0x100e46, k]);
    }
    ops.extend([0x05000036, 0x1020f2, 0, 0x100e46, 9, 0x0100003e]);
    Ok(pixel(&ops, &[position_xy()], None)?.msl)
}

#[test]
fn array_group_limit_preserves_four_two_arm_folds_and_caps_three_way_expansion() -> Result<()> {
    assert_eq!(blend_layer_checks(&four_array_groups(2)?), 4);
    assert_eq!(four_array_groups(3)?.matches(" | d02_").count(), 3);
    Ok(())
}

#[test]
fn dependent_array_layers_keep_serial_order() -> Result<()> {
    let msl = dependent_array_arms()?;
    assert_eq!(blend_layer_checks(&msl), 3);
    assert!(!msl.contains(" | d02_"));
    Ok(())
}

#[test]
fn paired_array_weights_must_match_for_every_equal_layer_pair() -> Result<()> {
    for n in 0..27 {
        let weights = [n / 9, n / 3 % 3, n % 3];
        let msl = paired_array_arms(PairCase::LayerWeights(weights))?;
        // A shared weight or each corner's own layer works for all three equalities.
        let safe = weights == [weights[0]; 3] || weights == [0, 1, 2];
        assert_eq!(
            shared_arm(&msl)?.matches("t0.sample(").count(),
            if safe { 6 } else { 3 },
            "{weights:?}"
        );
    }
    Ok(())
}

#[test]
fn paired_array_arms_fuse_same_texture_pairs_and_hoist_independent_derivatives() -> Result<()> {
    let fused = paired_array_arms(PairCase::Shared)?;
    assert_eq!(blend_layer_checks(&fused), 3);
    assert_eq!(fused.matches(" & d02_").count(), 1);
    let dfdx_pos = fused.find("dfdx(").context("hoisted dfdx")?;
    let fold_pos = fused.find("if (d01_").context("fused Fold3Way")?;
    assert!(dfdx_pos < fold_pos);
    assert_eq!(shared_arm(&fused)?.matches("t0.sample(").count(), 6);
    let converted = paired_array_arms(PairCase::ConvertedLod)?;
    assert_eq!(shared_arm(&converted)?.matches("t0.sample(").count(), 6);
    Ok(())
}

#[test]
fn mixed_array_channels_share_the_two_layer_path() -> Result<()> {
    for mask in 1..15 {
        let msl = paired_array_arms(PairCase::MixedChannels(mask))?;
        assert_eq!(blend_layer_checks(&msl), 3, "mask {mask:04b}");
        assert_eq!(
            shared_arm(&msl)?.matches("t0.sample(").count(),
            6,
            "mask {mask:04b}"
        );
    }
    Ok(())
}

#[test]
fn integer_reinterpretations_keep_serial_array_guards() -> Result<()> {
    for case in [PairCase::SignedBits, PairCase::UnsignedBits] {
        let msl = paired_array_arms(case)?;
        assert_eq!(blend_layer_checks(&msl), 3);
        assert!(!msl.contains(" | d02_"));
    }
    Ok(())
}

#[test]
fn rejected_array_pairs_keep_the_independent_far_fold() -> Result<()> {
    for case in [
        PairCase::OtherTexture,
        PairCase::DependentGap,
        PairCase::EscapingNear,
        PairCase::FarReadsNear,
    ] {
        let msl = paired_array_arms(case)?;
        assert_eq!(blend_layer_checks(&msl), 3, "{case:?}");
        let far = shared_arm(&msl)?;
        let view = if matches!(case, PairCase::OtherTexture) {
            "t2"
        } else {
            "t0"
        };
        assert_eq!(far.matches(".sample(").count(), 3, "{case:?}");
        assert_eq!(
            far.matches(&format!("{view}.sample(")).count(),
            3,
            "{case:?}"
        );
    }
    Ok(())
}

fn extra_projections(interleaved: bool) -> Vec<u32> {
    let mut ops = Vec::new();
    for i in 0..6 {
        let coord = [0x100246, 0x100216, 0x100206][if interleaved { i / 2 } else { i % 3 }];
        let layer = [0x10000a, 0x10001a][if interleaved { i % 2 } else { i / 3 }];
        #[rustfmt::skip]
        ops.extend([
            0x05000036, 0x100042, 0, layer, 1, // r0.z = r1.x or r1.y
            0x0b000048, 0x1000f2, 8, coord, 0, 0x107e46, 0, 0x106000, 0, 0x4001, 0,
            0x07000000, 0x1000f2, 5, 0x100e46, 5, 0x100e46, 8, // r5 += r8
        ]);
    }
    ops
}

#[test]
fn folded_arms_leave_independent_projections_eligible_for_reuse() -> Result<()> {
    // Interleaving needs one live projection. Grouping by layer would retain three.
    for (interleaved, expected) in [(true, 3), (false, 0)] {
        let msl = congruent_array_arms(0, &extra_projections(interleaved))?;
        assert!(msl.contains("if ("));
        assert_eq!(blend_layer_checks(&msl), 3);
        assert_eq!(msl.matches(" ? t0.sample(").count(), expected);
    }
    Ok(())
}

fn array_arms_readback(vertex: &str) -> Result<()> {
    // Layer red times eight is a valid, non-identity lookup for the dependent arm.
    let next = [0usize, 2, 1];
    let scales = [1.0f32, 0.5, 0.25, 1.0];
    let lut: Vec<_> = scales.iter().flat_map(|s| [s.to_bits(), 0, 0, 0]).collect();
    // Negative blue distinguishes signed from unsigned conversions.
    let base: Vec<_> = (0..192)
        .flat_map(|i| {
            let p = (i * 4) as f32;
            [next[i / 64] as f32 / 8.0, p + 2.0, -p - 3.0, p + 4.0].map(f32::to_bits)
        })
        .collect();
    let mip: Vec<_> = (1024..1024 + 192).map(|i| (i as f32).to_bits()).collect();
    let mut single = Vec::new();
    let mut extra = Vec::new();
    let mut dependent = Vec::new();
    let mut paired = Vec::new();
    let mut weighted = Vec::new();
    let mut cross = Vec::new();
    let mut mixed = Vec::new();
    let mut signed = Vec::new();
    let mut unsigned = Vec::new();
    for i in 0..64 {
        let [x, y] = [i % 8, i / 8].map(|p| p as f32 + 0.5);
        let layers = [
            (x * 0.375).floor() as usize,
            (y * 0.375).floor() as usize,
            1,
        ];
        let [u, v] = [x / 8.0, y / 8.0];
        for ch in 0..4 {
            let sample = |far: bool, layer: usize, u: f32, v: f32| {
                let (data, size) = if far { (&mip, 4) } else { (&base, 8) };
                let texel = |p: f32| (p * size as f32) as usize;
                f32::from_bits(data[((layer * size + texel(v)) * size + texel(u)) * 4 + ch])
            };
            let sum = |[a, b, c]: [f32; 3]| (a + 2.0 * b + 4.0 * c).to_bits();
            let near = |l, u, v, weight| {
                4.0 * sample(false, l, u, v)
                    + 2.0 * sample(false, l, v, u)
                    + weight * sample(false, l, u, u)
            };
            let a = layers.map(|l| near(l, u * scales[l], v * scales[l], 1.0));
            single.push(sum(a));
            let mut projected = a;
            for &l in &layers[..2] {
                projected[0] +=
                    sample(false, l, u, v) + sample(false, l, v, u) + sample(false, l, u, u);
            }
            extra.push(sum(projected));
            let [l0, l1, _] = layers;
            dependent.push(sum([l0, l1, next[l1]].map(|l| near(l, u, v, 2.0))));
            let far = |l: usize, first_mip| {
                let (u, v) = (u * scales[l], v * scales[l]);
                4.0 * sample(first_mip, l, v, v)
                    + 2.0 * sample(true, l, u, v)
                    + sample(true, l, v, u)
            };
            let b = layers.map(|l| far(l, true));
            paired.push(sum([0, 1, 2].map(|k| a[k] + 0.25 * b[k])));
            weighted.push(sum([0, 1, 2].map(|k| a[k] + [l0, l1, l1][k] as f32 * b[k])));
            // Only slice zero yields a near red value below the mip threshold.
            cross.push(sum([0, 1, 2].map(|k| a[k] + 0.25 * far(layers[k], l1 != 0))));
            mixed.push(sum(
                [0, 1, 2].map(|k| b[k] + if ch == 3 { layers[k] as f32 } else { a[k] })
            ));
            let bits =
                [0, 1, 2].map(|k| if ch % 2 == 0 { a[k] } else { layers[k] as f32 }.to_bits());
            signed.push(sum([0, 1, 2].map(|k| b[k] + bits[k] as i32 as f32)));
            unsigned.push(sum([0, 1, 2].map(|k| b[k] + bits[k] as f32)));
        }
    }

    for (name, fragment, expected) in [
        ("single", congruent_array_arms(0, &[])?, single),
        (
            "extra projections",
            congruent_array_arms(0, &extra_projections(true))?,
            extra,
        ),
        ("dependent layer", dependent_array_arms()?, dependent),
        (
            "paired mips",
            paired_array_arms(PairCase::Shared)?,
            paired.clone(),
        ),
        (
            "converted mip",
            paired_array_arms(PairCase::ConvertedLod)?,
            paired,
        ),
        (
            "unequal weights",
            paired_array_arms(PairCase::LayerWeights([0, 1, 1]))?,
            weighted,
        ),
        (
            "dependent mip",
            paired_array_arms(PairCase::FarReadsNear)?,
            cross,
        ),
        (
            "mixed channels",
            paired_array_arms(PairCase::MixedChannels(0b1000))?,
            mixed,
        ),
        (
            "signed bits",
            paired_array_arms(PairCase::SignedBits)?,
            signed,
        ),
        (
            "unsigned bits",
            paired_array_arms(PairCase::UnsignedBits)?,
            unsigned,
        ),
    ] {
        for fast in [false, true] {
            verify(
                &format!("Array arms {name} (fast={fast})"),
                &json!({
                    "vertex":vertex, "fragment":fragment, "fastFragmentMath":fast,
                    "color":[1f32.to_bits(),0,0,0], "samplers":1, "mipSamplers":[0],
                    "textures":{
                        "0":{"size":[8,8,3],"channels":4,"data":base,"mip1":mip},
                        "1":{"size":[4,1,1],"channels":4,"data":lut},
                    },
                    "expected":expected,
                }),
            )?;
        }
    }
    Ok(())
}

// Pixel 3 shares a quad with a sampling lane. It must see its own original row.
fn split_table_readback(vertex: &str) -> Result<()> {
    #[rustfmt::skip]
    let ops = [
        0x0300005a, 0x106000, 0, 0x04001858, 0x107000, 0, 0x5555, // s0, t0
        0x04002064, 0x101032, 0, 1, 0x03000065, 0x1020f2, 0, 0x02000068, 1,
        0x04000069, 0, 2, 1, // dcl_indexableTemp x0[2], 1
        0x06000036, 0x203012, 0, 0, 0x4001, 1f32.to_bits(),
        0x0700001d, 0x100012, 0, 0x10100a, 0, 0x4001, 3f32.to_bits(), // position.x >= 3
        0x0304001f, 0x10000a, 0,
        0x06000036, 0x1020f2, 0, 0x203006, 0, 0, // return x0[0].xxxx
        0x01000012, // else
        0x06000036, 0x203012, 0, 0, 0x4001, 2f32.to_bits(),
        0x09000045, 0x1020f2, 0, 0x101046, 0, 0x107e46, 0, 0x106000, 0,
        0x01000015, 0x0100003e,
    ];
    let fragment = pixel(&ops, &[position_xy()], None)?;
    let expected: Vec<_> = (0..64)
        .flat_map(|i| [if i % 8 < 3 { 0.5f32 } else { 1.0 }.to_bits(); 4])
        .collect();
    verify(
        "Local table across a split sampling quad",
        &json!({
            "vertex":vertex, "fragment":fragment.msl, "samplers":1,
            "textures":{"0":{"size":[2,2,1],"channels":4,"data":vec![0.5f32.to_bits();16]}},
            "expected":expected,
        }),
    )
}

fn mutable_table_readback() -> Result<()> {
    // Encode the dynamic row, final loop value and trip count in each output.
    #[rustfmt::skip]
    let ops = [
        0x0400009b, 8, 1, 1, // dcl_thread_group 8, 1, 1
        0x0200005f, 0x20012, // dcl_input vThreadID.x
        0x0400009e, 0x11e000, 0, 4, // dcl_uav_structured u0, 4
        0x02000068, 3, // dcl_temps 3
        0x04000069, 0, 4, 4, // dcl_indexableTemp x0[4], 4
        // and r0.x, tid.x, 1
        0x06000001, 0x100012, 0, 0x20006, 0x4001, 1,
        // if_nz r0.x: x0[0].y = 3 else: x0[0].y = 5
        0x0304001f, 0x10000a, 0,
        0x06000036, 0x203022, 0, 0, 0x4001, 3,
        0x01000012,
        0x06000036, 0x203022, 0, 0, 0x4001, 5,
        0x01000015,
        // Dynamic write: x0[tid.x].x = tid.x + 10 (ignored when tid.x >= 4)
        0x0600001e, 0x100012, 1, 0x20006, 0x4001, 10,
        0x06000036, 0x4203012, 0, 0x2000a, 0x100006, 1,
        // Increment x0[0].y to 7. A separate counter bounds even a stale table read.
        0x05000036, 0x100012, 0, 0x4001, 0, // r0.x = 0
        0x01000030, // loop
        0x08000021, 0x100022, 0, 0x20301a, 0, 0, 0x4001, 7, // ige r0.y, x0[0].y, 7
        0x03040003, 0x10001a, 0, // breakc_nz r0.y
        0x0900001e, 0x203022, 0, 0, 0x20301a, 0, 0, 0x4001, 1, // x0[0].y++
        0x0700001e, 0x100012, 0, 0x10000a, 0, 0x4001, 1, // r0.x++
        0x07000021, 0x100022, 0, 0x10000a, 0, 0x4001, 6, // ige r0.y, r0.x, 6
        0x03040003, 0x10001a, 0, // breakc_nz r0.y
        0x01000016, // endloop
        // Read r1.x = x0[tid.x & 3].x; r1.y = x0[0].y
        0x06000001, 0x100012, 2, 0x20006, 0x4001, 3,
        0x07000036, 0x100012, 1, 0x4203006, 0, 0x10000a, 2,
        0x06000036, 0x100022, 1, 0x203556, 0, 0,
        // r1.z = r0.x * 1000 + r1.y * 100 + r1.x
        0x09000023, 0x100042, 1, 0x100556, 1, 0x4001, 100, 0x100006, 1,
        0x09000023, 0x100042, 1, 0x100006, 0, 0x4001, 1000, 0x100aa6, 1,
        // store_structured u0, tid.x, 0, r1.zzzz
        0x080000a8, 0x11e012, 0, 0x2000a, 0x4001, 0, 0x100aa6, 1,
        0x0100003e,
    ];
    let dxbc = dxbc::build_dxbc(&[program(0x00050050, &ops)]);
    let kernel = hlslcc::translate(&dxbc)?;
    assert!(kernel.msl.contains("uint4 x0[4] = {};"));
    let expected: Vec<u32> = (0..8u32)
        .map(|tid| {
            let iterations = if tid & 1 != 0 { 4 } else { 2 };
            let x = if tid < 4 { tid + 10 } else { 0 };
            x + 100 * 7 + 1000 * iterations
        })
        .collect();
    verify(
        "Mutable local indexable temporary",
        &json!({
            "kernel": kernel,
            "groups": [1, 1, 1],
            "records": {"u0": {"bytes": 32, "data": vec![SENTINEL; 8], "expected": expected}}
        }),
    )
}

// Exercise all four return shapes in one binding. The last access determines
// that the earlier ordinary loads and samples came from a depth view.
fn mixed_depth(vertex: &str) -> Result<()> {
    let half = 0.5f32.to_bits();
    let ops = [
        0x0300005a, 0x106000, 0, 0x0300085a, 0x106000, 1, // s0, s1 comparison
        0x04001858, 0x107000, 0, 0x5555, 0x03000065, 0x1020f2, 0, 0x02000068, 2, 0x0700002d,
        0x1000f2, 0, 0x4001, 0, 0x107e46, 0, // load
        0x09000045, 0x1000f2, 1, 0x4001, half, 0x107e46, 0, 0x106000, 0, // sample
        0x07000000, 0x1000f2, 0, 0x100e46, 0, 0x100e46, 1, 0x0900006d, 0x1000f2, 1, 0x4001, half,
        0x107e46, 0, 0x10600a, 0, // gather red
        0x07000000, 0x1000f2, 0, 0x100e46, 0, 0x100e46, 1, 0x0b000047, 0x1000f2, 1, 0x4001, half,
        0x107e46, 0, 0x106000, 1, 0x4001, half, // sample_c_lz
        0x07000000, 0x1020f2, 0, 0x100e46, 0, 0x100e46, 1, 0x0100003e,
    ];
    let fragment = pixel(&ops, &[], None)?;
    for d in [0.25f32, 0.75] {
        let c = if d > 0.5 { 1. } else { 0. };
        let expected = [3. * d + c, d + c, d + c, 2. + d + c];
        verify(
            &format!("Mixed depth {d}"),
            &json!({
                "vertex":vertex, "fragment":fragment.msl, "samplers":2,
                "comparison":fragment.comparison_samplers,
                "textures":{"0":{"size":[1,1,1],"channels":1,"depth":true,"data":[d.to_bits()]}},
                "expected":expected.map(f32::to_bits).repeat(64)
            }),
        )?;
    }
    Ok(())
}

fn check(
    root: &Path,
    files: Vec<PathBuf>,
    expected: [(usize, usize); 2],
) -> Result<BTreeMap<String, hlslcc::Shader>> {
    let dir = root.join("msl");
    fs::create_dir(&dir)?;
    let mut sources = BTreeMap::new();
    let mut inputs = BTreeSet::new();
    let mut shaders = BTreeMap::new();
    let mut coverage = [(0, 0); 2];
    for path in files {
        let source = fs::read_to_string(&path)?;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .context("non-UTF8 test name")?;
        let lines: Vec<_> = source.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if !line.trim_start().starts_with("0x43425844,") {
                continue;
            }
            let bytes: Vec<_> = lines[i..]
                .iter()
                .flat_map(|l| l.split_whitespace())
                .map_while(|word| {
                    u32::from_str_radix(word.trim_end_matches(',').strip_prefix("0x")?, 16).ok()
                })
                .flat_map(u32::to_le_bytes)
                .collect();
            let Some(container) = dxbc::scan_dxbc(&bytes).pop() else {
                continue;
            };
            let Some(code) = container
                .chunks
                .iter()
                .find(|c| matches!(&c.fourcc, b"SHEX" | b"SHDR"))
            else {
                continue;
            };
            let version =
                u32::from_le_bytes(code.data.get(..4).context("missing version")?.try_into()?);
            let group = match version {
                0x40 | 0x41 | 0x10040 | 0x10041 => 0,
                0x50 | 0x10050 | 0x50050 => 1,
                _ => continue,
            };
            if !inputs.insert(Digest::of(&bytes)) {
                continue;
            }
            coverage[group].1 += 1;
            let id = format!("{name}:{}", i + 1);
            match hlslcc::translate(&bytes) {
                Ok(shader) => {
                    let key = Digest::of(shader.msl.as_bytes());
                    let target = compare::target(shader.stage, !shader.atomic_textures.is_empty());
                    if sources.insert(key, target).is_none() {
                        fs::write(dir.join(format!("{key}.metal")), &shader.msl)?;
                    }
                    ensure!(
                        shaders.insert(id.clone(), shader).is_none(),
                        "duplicate shader {id}"
                    );
                    coverage[group].0 += 1;
                }
                Err(error) => eprintln!("{id} {error:#}"),
            }
        }
    }
    fs::write(dir.join("sources.json"), serde_json::to_vec(&sources)?)?;
    let probe = PathBuf::from(env::var_os("SHADER_READBACK").context("missing Metal probe")?);
    let passed = compare::check(root, &probe.with_file_name("check"))?;
    if passed.len() != sources.len() {
        for line in fs::read_to_string(root.join("compile.jsonl"))?.lines() {
            let row: Value = serde_json::from_str(line)?;
            if row["error"] != "" {
                let key: Digest = serde_json::from_value(row["sha256"].clone())?;
                for (id, shader) in &shaders {
                    if Digest::of(shader.msl.as_bytes()) == key {
                        eprintln!("{id} {}", row["error"]);
                    }
                }
            }
        }
        anyhow::bail!(
            "{} translated programs failed Metal compilation",
            sources.len() - passed.len()
        );
    }
    for (i, (ok, total)) in coverage.into_iter().enumerate() {
        println!("{ok}/{total} SM{} inputs compiled to Metal", 4 + i);
        assert_eq!(total, expected[i].1);
        assert!(ok >= expected[i].0);
    }
    Ok(shaders)
}

#[test]
#[ignore = "requires Metal 3.1 texture atomics"]
fn texture_atomics() -> Result<()> {
    let kernel = |ops: &[u32]| hlslcc::translate(&dxbc::build_dxbc(&[program(0x50050, ops)]));
    // Both sides of the comparison have the sign bit set in some lanes.
    // The last column reads outside the atomic view. Store the returned old
    // word in a separate, wider texture and check the zero at the boundary.
    #[rustfmt::skip]
    let max = kernel(&[
        0x0400189c, 0x11e001, 1, 0x4444, 0x0400189c, 0x11e001, 7, 0x4444,
        0x0200005f, 0x20032, 0x02000068, 1, 0x0400009b, 5, 2, 1,
        0x080000bc, 0x100012, 0, 0x11e000, 7, 0x20246, 0x4001, 0x80000007,
        0x060000a4, 0x11e0f2, 1, 0x20246, 0x100006, 0,
        0x060000b1, 0x11e000, 7, 0x20246, 0x4001, 0xffffff00,
        0x0100003e,
    ])?;
    let old = [
        0,
        42,
        0x80000006,
        0x80000007,
        0x80000008,
        0xfffffff0,
        u32::MAX,
        1,
    ];
    let expected = old.map(|v| v.clamp(0x80000007, 0xffffff00));
    let returned = [&old[..4], &[0], &old[4..], &[0]].concat();
    verify(
        "Texture min/max and previous word",
        &json!({
            "kernel":max, "groups":[1,1,1], "textures":{
                "u1":{"size":[5,2,1], "channels":1, "uint":true, "data":vec![SENTINEL;10], "expected":returned},
                "u7":{"size":[4,2,1], "channels":1, "data":old, "expected":expected}
            }
        }),
    )?;

    // Every thread subtracts one from the element indexed by its Z coordinate.
    // Preserve all other elements, including the other slice of each row.
    for (kind, name) in [(1, "buffer"), (5, "volume"), (8, "array")] {
        #[rustfmt::skip]
        let add = kernel(&[
            0x0400009c | (kind << 11), 0x11e001, 2, 0x3333,
            0x0200005f, 0x20072, 0x0400009b, 8, 4, 2,
            0x060000ad, 0x11e000, 2, 0x20aa6, 0x4001, u32::MAX, // atomic_iadd u2, tid.zzz, -1
            0x0100003e,
        ])?;
        let size = if kind == 1 { [8, 1, 1] } else { [2, 2, 2] };
        let mut expected = [10i32; 8];
        expected[0] -= 64;
        expected[if kind == 1 { 1 } else { 7 }] -= 64;
        verify(
            &format!("Contended signed atomic {name}"),
            &json!({
                "kernel":add, "groups":[2,1,1], "textures":{
                    "u2":{"size":size, "channels":1, "buffer":kind==1, "volume":kind==5,
                          "data":vec![10;8], "expected":expected.map(|v|v as u32)}
                }
            }),
        )?;
    }
    Ok(())
}

fn structured_buffers() -> Result<()> {
    let kernel = |ops: &[u32]| hlslcc::translate(&dxbc::build_dxbc(&[program(0x50050, ops)]));
    // Table rows depend on both the thread and the induction variable.
    // Preserve the last comparison and counter after the loop exits.
    #[rustfmt::skip]
    let table = kernel(&[
        0x0400009e,0x11e000,0,16, 0x0200005f,0x20012, 0x02000068,1,
        0x04000069,0,4,4, 0x0400009b,8,1,1,
        0x05000036,0x100012,0,0x4001,0,
        0x01000030, 0x07000021,0x100022,0,0x10000a,0,0x4001,4,
        0x03040003,0x10001a,0,
        0x0600001e,0x100042,0,0x10000a,0,0x2000a,
        0x07000036,0x4203012,0,0x10000a,0,0x10002a,0,
        0x0700001e,0x100012,0,0x10000a,0,0x4001,1, 0x01000016,
        0x06000036,0x100042,0,0x20300a,0,1,
        0x06000036,0x100082,0,0x20300a,0,3,
        0x080000a8,0x11e0f2,0,0x2000a,0x4001,0,0x100e46,0,
        0x0100003e,
    ])?;
    let expected = (0..8)
        .flat_map(|i| [4, u32::MAX, i + 1, i + 3])
        .collect::<Vec<_>>();
    verify(
        "Counted table and exit values",
        &json!({
            "kernel":table, "groups":[1,1,1], "records":{
                "u0":{"bytes":128,"data":vec![SENTINEL;32],"expected":expected}
            }
        }),
    )?;
    // Load the same fields through a cached SRV record and a flat UAV.
    // Row six exists in the allocation but is outside both views.
    #[rustfmt::skip]
    let load = kernel(&[
        0x040000a2,0x107000,0,16, 0x040000a2,0x107000,1,4,
        0x0400009e,0x11e000,0,16, 0x0400009e,0x11e000,2,16,
        0x0200005f,0x20012, 0x02000068,2, 0x0400009b,7,1,1,
        0x080000a7,0x100012,1,0x2000a,0x4001,0,0x107006,1,
        0x080000a7,0x100032,0,0x2000a,0x10000a,1,0x107016,0,
        0x080000a7,0x1000c2,0,0x2000a,0x10000a,1,0x11e406,0,
        0x080000a8,0x11e0f2,2,0x2000a,0x4001,0,0x100e46,0,
        0x0100003e,
    ])?;
    let mut expected = [0; 28];
    expected[..12].copy_from_slice(&[2, 1, 101, 102, 7, 6, 106, 107, 12, 11, 111, 112]);
    verify(
        "Dynamic structured fields and view limits",
        &json!({
            "kernel":load, "groups":[1,1,1], "records":{
                "t0":{"bytes":96,"data":(1..=28).collect::<Vec<_>>()},
                "u0":{"bytes":96,"data":(101..=128).collect::<Vec<_>>()},
                "t1":{"bytes":28,"data":[0,4,8,12,2,u32::MAX-3,0]},
                "u2":{"bytes":112,"data":vec![SENTINEL;28],"expected":expected}
            }
        }),
    )?;
    // Thread order is unspecified. Writing the returned index to its own
    // record makes duplicates, skipped records and off-by-one errors visible.
    for (op, start, end, n) in [
        (0x050000b2, 2, 10, 8),
        (0x050000b3, 10, 2, 8),
        (0x050000b2, u32::MAX, 0, 1),
        (0x050000b3, 0, u32::MAX, 1),
    ] {
        #[rustfmt::skip]
        let counter = kernel(&[
            0x0400009e,0x11e000,1,4, 0x02000068,1, 0x0400009b,n,1,1,
            op,0x100012,0,0x11e000,1,
            0x090000a8,0x11e012,1,0x10000a,0,0x4001,0,0x10000a,0,
            0x0100003e,
        ])?;
        let mut expected = [SENTINEL; 12];
        if n == 8 {
            for i in 2..10 {
                expected[i as usize] = i;
            }
        }
        verify(
            &format!("UAV counter {start} to {end}"),
            &json!({
               "kernel":counter,"groups":[1,1,1],"records":{
                  "u1":{"bytes":48,"data":vec![SENTINEL;12],"expected":expected},
                  "u1_counter":{"bytes":4,"data":[start,SENTINEL],"expected":[end,SENTINEL]}
               }
            }),
        )?;
    }
    Ok(())
}

#[test]
#[ignore = "requires the vkd3d 1.19 source tree and Metal"]
fn conformance() -> Result<()> {
    unity_graphics_mad()?;
    unity_normals()?;
    instance_bounds()?;
    structured_buffers()?;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../.build/vkd3d-1.19/tests/d3d12.c");
    // The pinned file lets us identify each embedded DWORD array by source line.
    ensure!(
        Digest::read(fs::File::open(&path)?)?.to_string()
            == "40339e9d34272bb237dc026d3a9c8cdcf389782f0a522a3978129d546b2364c1",
        "expected the unmodified vkd3d 1.19 tests"
    );
    let shaders = check(
        tempfile::tempdir()?.path(),
        vec![path],
        [(48, 50), (161, 193)],
    )?;
    let shader = |line: usize| &shaders[&format!("d3d12.c:{line}")];

    // The fullscreen triangle uses vertex_id and bfi. Check each pixel's raw bits.
    let draw = |line: usize, constants: &[u32], result: [u32; 4]| {
        let fragment = shader(line);
        let integer = line >= 9000;
        assert_eq!(
            fragment.targets,
            [(if integer { "uint4" } else { "float4" }, 0)]
        );
        verify(
            &format!("d3d12.c:{line}"),
            &json!({
                "vertex":shader(3357).msl, "fragment":fragment.msl, "uint":integer,
                "color":constants, "expected":result.repeat(64)
            }),
        )
    };
    let all = u32::MAX;
    let one = 1f32.to_bits();
    draw(8648, &[0; 4], [one, 0, 0, one])?;
    draw(8682, &[5f32.to_bits(); 4], [one, one, 0, 0])?;
    draw(8725, &[one, 0, 0, 0], [0, 0, one, one])?;
    let limit = 8f32.to_bits();
    draw(8764, &[limit, one, 0, 0], [one, 0, 0, 0])?;
    draw(8803, &[limit, limit, 0, 0], [limit, 0, 0, 0])?;
    draw(8841, &[limit, one, 0, 0], [one; 4])?;
    draw(8938, &[0; 4], [254f32.to_bits(), 0, 0, 0])?;
    draw(8977, &[0; 4], [509f32.to_bits(), 0, 0, 0])?;
    draw(
        9724,
        &[0xffff0000, 0xffff3c00, 0xffffbc00, 0xffff4000],
        [0, 1, 0, 2],
    )?;
    draw(
        9766,
        &[0, one, (-1f32).to_bits(), limit],
        [0, 0x3c00, 0xbc00, 0x4800],
    )?;
    draw(9376, &[32, 1, all, 3], [3; 4])?;
    draw(9376, &[all, 31, 1, 2], [0x80000002; 4])?;
    draw(9395, &[0, 0, all, 0], [0; 4])?;
    draw(9395, &[6, 30, 0x80000000, 0], [all - 1; 4])?;
    draw(9437, &[all, 0, 0, 0], [15, 0x7fffff, 127, 0x3fffffff])?;
    draw(
        9458,
        &[0x80000001, 0, 0, 0],
        [0x80000001, 0x80000001, 0x80000000, 0x8000u32.reverse_bits()],
    )?;
    draw(9482, &[0x40000001, 0xfffffff0, 0, 0], [2, 0, 30, 3])?;
    draw(9534, &[0, all, 0, 0], [all, all, all, 0])?;
    draw(
        9555,
        &[0x80000000, all, 4, 1, 31, 33, 1, 32],
        [all, all, 2, 1],
    )?;
    draw(
        9810,
        &[all, 1, 3, 5, 2, 4, 6, 8, 2, 3, 4, 5],
        [0, 7, 14, 35],
    )?;
    draw(10042, &[0, 2, 0, all, 1, 2, 3, 4, 5, 6, 7, 8], [1, 6, 3, 8])?;

    // Load and store beyond short views, keeping the underlying guard words intact.
    verify(
        "raw copy",
        &json!({
            "kernel":shader(17240), "groups":[1,1,1], "buffers":[[4,4,0,0]],
            "records":{
                "t0":{"bytes":8,"data":[1,2,3,4]},
                "t4":{"bytes":16,"data":[5,6,7,8]},
                "u0":{"bytes":16,"data":vec![9;4],"expected":[1,2,0,0]},
                "u2":{"bytes":8,"data":vec![9;4],"expected":[5,6,9,9]}
            }
        }),
    )?;
    let input: Vec<u32> = (0..20).collect();
    let expected: Vec<u32> = (4..18).chain([SENTINEL; 2]).collect();
    verify(
        "partial raw vector store",
        &json!({
            "kernel":shader(13478), "groups":[1,1,1], "buffers":[input],
            "records":{"u0":{"bytes":56,"data":vec![SENTINEL;16],"expected":expected}}
        }),
    )?;
    let mut ids = Vec::new();
    for y in 0..4 {
        for x in 0..6 {
            ids.extend([
                x / 3,
                y / 2,
                0,
                (y % 2) * 3 + x % 3,
                x,
                y,
                0,
                x % 3,
                y % 2,
                0,
            ]);
        }
    }
    verify(
        "thread and group coordinates",
        &json!({
            "kernel":shader(22432), "groups":[2,2,1], "buffers":[[2,0,0,0]],
            "records":{"u0":{"bytes":ids.len()*4,"data":vec![SENTINEL;ids.len()],"expected":ids}}
        }),
    )?;
    // All three fill a single-channel RWTexture2D<float> with b0[0].x.
    for (line, width, height) in [(23362, 5, 3), (23397, 32, 16), (23476, 16, 8)] {
        verify(
            &format!("texture fill {line}"),
            &json!({
                "kernel":shader(line), "groups":[1,1,1], "buffers":[[limit,0,0,0]],
                "textures":{"u0":texture([width,height,1],1,vec![limit;width*height])}
            }),
        )?;
    }
    Ok(())
}

#[test]
#[ignore = "requires the pinned vkd3d-proton archive and Metal"]
fn proton() -> Result<()> {
    const REV: &str = "b5cecb26d2854208bb63d221357095168710c516";
    let archive = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("missing compiler directory")?
        .join(".build/proton/vkd3d-proton.tar.gz");
    fetch(
        &archive,
        &format!("https://codeload.github.com/HansKristian-Work/vkd3d-proton/tar.gz/{REV}"),
        "c05f79b9e053449f178db3570512c0fe0f4bf32eb2bf0cfc7a46e3f7922f4290",
        false,
    )?;
    let temp = tempfile::tempdir()?;
    run(Command::new("/usr/bin/tar")
        .current_dir(temp.path())
        .arg("-xzf")
        .arg(&archive)
        .arg(format!("vkd3d-proton-{REV}/tests")))?;
    let mut files = Vec::new();
    for entry in WalkDir::new(temp.path()) {
        let entry = entry?;
        if entry.file_type().is_file()
            && matches!(
                entry.path().extension().and_then(|s| s.to_str()),
                Some("h" | "c")
            )
        {
            files.push(entry.into_path());
        }
    }
    files.sort();
    let shaders = check(temp.path(), files, [(32, 34), (546, 581)])?;
    // Test all sixteen masks and every byte alignment, including a zero source byte.
    let mut samples = Vec::new();
    let mut scores = Vec::new();
    let source = [0u8, 255, 31, 128, 5, 210, 216, 1];
    for mask in 0..16 {
        let mut reference = [255u8, 1, 150, 100];
        for (i, b) in reference.iter_mut().enumerate() {
            if mask & (1 << i) == 0 {
                *b = 0;
            }
        }
        let start = 62000 + mask;
        samples.extend([u32::from_le_bytes(reference), 0x801fff00, 0x01d8d205, start]);
        for offset in 0..4 {
            let mut score = start;
            for (i, b) in reference.into_iter().enumerate() {
                if b != 0 {
                    score += u32::from(b.abs_diff(source[offset + i]));
                }
            }
            scores.push(score);
        }
    }
    verify(
        "Proton masked sum of absolute differences",
        &json!({
            "kernel":shaders["cs_msad.h:3"],"groups":[16,1,1],
            "records":{"t0":{"bytes":256,"data":samples},"u0":{"bytes":256,"data":vec![SENTINEL;64],"expected":scores}}
        }),
    )?;
    // Clip the fullscreen triangle at x=0, then also at y=0.
    let distance = |d: [f32; 3]| {
        d.into_iter()
            .flat_map(|x| [x.to_bits(), 0, 0, 0])
            .collect::<Vec<_>>()
    };
    for planes in 1..=2 {
        let mut attributes = vec![distance([-1., 3., -1.])];
        if planes == 2 {
            attributes.push(distance([-1., -1., 3.]));
        }
        let expected = (0..64)
            .flat_map(|i| {
                let visible = i % 8 >= 4 && (planes == 1 || i / 8 < 4);
                [0f32, 1., if visible { 0. } else { 1. }, 1.].map(f32::to_bits)
            })
            .collect::<Vec<_>>();
        let vs = if planes == 1 {
            "d3d12_clip_cull_distance.c:222"
        } else {
            "d3d12_clip_cull_distance.c:353"
        };
        verify(
            &format!("Proton clip planes {planes}"),
            &json!({
                "vertex":shaders[vs].msl,"fragment":shaders["d3d12_test_utils.h:1045"].msl,
                "attributes":attributes,"buffers":[[0,0,0,0]],"expected":expected
            }),
        )?;
    }
    // Rotate writers between SIMD groups without racing within a single iteration.
    let mut indices = Vec::new();
    let mut values = Vec::new();
    let mut sums = vec![0f32; 256 * 4];
    for pass in 0..7 {
        for lane in 0..256 {
            let dst = if lane % 13 == 0 {
                256
            } else {
                (lane + pass * 73) % 256
            };
            indices.push(dst);
            for c in 0..4 {
                let value = (lane + 7 * c + pass) as f32;
                values.push(value.to_bits());
                if dst < 256 {
                    sums[dst * 4 + c] += value;
                }
            }
        }
    }
    verify(
        "Proton device barrier in uniform loop",
        &json!({
            "kernel":shaders["d3d12_shaders.c:14602"],"groups":[1,1,1],"buffers":[[7,0,0,0]],
            "records":{
                "t0":{"bytes":indices.len()*4,"data":indices},
                "t1":{"bytes":values.len()*4,"data":values},
                "u0":{"bytes":4096,"data":vec![SENTINEL;1024],"expected":sums.into_iter().map(f32::to_bits).collect::<Vec<_>>()}
            }
        }),
    )?;
    for (row, field) in [(0, 3), (1, 0), (0, 4), (0, u32::MAX), (u32::MAX, 1), (2, 0)] {
        let mut expected = [SENTINEL; 12];
        if row < 2 && field < 4 {
            expected[(4 * row + field) as usize] = 37;
        }
        verify(
            &format!("Proton structured store {row}.{field}"),
            &json!({
                "kernel":shaders["uav_robustness_oob_structure_element.h:3"], "groups":[1,1,1],
                "buffers":[[row,field,37,0]],
                "records":{"u0":{"bytes":32,"data":([SENTINEL;12]),"expected":expected}}
            }),
        )?;
    }
    // Keep the racing non-atomic output outside its view. The atomic sum is deterministic.
    verify(
        "Proton group exchange",
        &json!({
            "kernel":shaders["d3d12_shaders.c:7762"], "groups":[4,1,1],
            "records":{
                "u0":{"bytes":16,"data":vec![SENTINEL;4],"expected":[32,96,160,224]},
                "u1":{"bytes":0,"data":vec![SENTINEL;4]}
            }
        }),
    )?;
    verify(
        "Proton competing compare stores",
        &json!({
            "kernel":shaders["d3d12_sync.c:271"], "groups":[32,1,1],
            "buffers":[[7,0,0,0]],
            "records":{"u1":{"bytes":4,"data":[7,SENTINEL],"expected":[17,SENTINEL]}}
        }),
    )?;
    for (bytes, compare) in [(36, 9), (32, 10)] {
        let before = [
            0x1au32,
            9,
            u32::MAX - 1,
            0x10,
            (-20i32) as u32,
            4,
            0,
            u32::MAX,
            0x55,
        ];
        let signed = (-7i32) as u32;
        let mut after = [8, 13, 11, 29, signed, signed, 13, 13, 0x58];
        let mut returned = before;
        if compare != before[1] {
            after[1] = before[1];
        }
        if bytes == 32 {
            after[8] = before[8];
            returned[8] = 0;
        }
        verify(
            &format!("Proton atomic results {bytes} bytes"),
            &json!({
                "kernel":shaders["d3d12_shaders.c:9368"], "groups":[1,1,1],
                "buffers":[[13, compare,0,0, signed,0,0,0]],
                "records":{
                    "u0":{"bytes":bytes, "data":before, "expected":after},
                    "u1":{"bytes":36, "data":vec![SENTINEL;9], "expected":returned}
                }
            }),
        )?;
    }
    let probe = PathBuf::from(env::var_os("SHADER_READBACK").context("missing Metal probe")?);
    let pairs = ["varying_mixed", "interstage", "mismatch_min16float"];
    let mut requests = Vec::new();
    for name in pairs {
        let vs = &shaders[&format!("vs_{name}.h:3")];
        let ps = &shaders[&format!("ps_{name}.h:3")];
        requests.push(json!([
            name,
            Digest::of(vs.msl.as_bytes()),
            Digest::of(ps.msl.as_bytes()),
            vs.attributes,
            ps.targets,
            false
        ]));
    }
    fs::write(
        temp.path().join("link-requests.json"),
        serde_json::to_vec(&requests)?,
    )?;
    let linked = compare::link(temp.path(), &probe.with_file_name("check-links"))?;
    assert_eq!(linked.len(), pairs.len(), "linked {linked:?}");

    for name in [
        "derivatives",
        "msaa",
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
        verify_instrumented(
            &format!("Proton {name}"),
            Command::new(probe.with_file_name("proton_readback"))
                .current_dir(temp.path().join("msl"))
                .arg(name)
                .arg(Digest::of(vs.msl.as_bytes()).to_string())
                .arg(Digest::of(ps.msl.as_bytes()).to_string()),
            true,
        )?;
    }
    let vertex = &shaders["vs_mismatch_min16float.h:3"].msl;
    mixed_depth(vertex)?;
    conservative_depth(vertex)?;
    packed_face()?;
    indexed_derivative(vertex)?;
    split_derivatives(vertex)?;
    biased_mip(vertex)?;
    array_layer_readback(vertex)?;
    array_arms_readback(vertex)?;
    mutable_table_readback()?;
    split_table_readback(vertex)?;
    let half = 0.5f32.to_bits();
    let one = 1f32.to_bits();
    let depths = [0, half, one, one, half, 0];
    for (face, depth) in depths.into_iter().enumerate() {
        verify(
            &format!("Proton depth cube face {face}"),
            &json!({
                "vertex":vertex, "fragment":shaders["d3d12_shaders.c:5917"].msl,
                "color":[half,(face as f32).to_bits(),0,0],"samplers":1,"comparison":[0],
                "textures":{"0":{"size":[1,1,6],"channels":1,"depth":true,"cube":true,"data":depths}},
                "expected":vec![if depth > half { one } else { 0 };64*4]
            }),
        )?;
    }
    let depth = |x: usize, y: usize| depths[(x.min(7) + y.min(7) * 2) % 6];
    let mut image = Vec::new();
    let mut gathered = Vec::new();
    for y in 0..8 {
        for x in 0..8 {
            image.push(depth(x, y));
            for (u, v) in [(x, y + 1), (x + 1, y + 1), (x + 1, y), (x, y)] {
                gathered.push(if depth(u, v) > half { one } else { 0 });
            }
        }
    }
    verify(
        "Proton depth gather",
        &json!({
            "vertex":vertex, "fragment":shaders["d3d12_shaders.c:5590"].msl,
            "color":[8,8,0,0,half,0,0,0],"samplers":1,"comparison":[0],
            "textures":{"0":{"size":[8,8,1],"channels":1,"depth":true,"data":image}},
            "expected":gathered
        }),
    )?;
    for reference in [half, one] {
        verify(
            &format!("Proton implicit comparison {}", f32::from_bits(reference)),
            &json!({
                "vertex":vertex, "fragment":shaders["ps_depth_compare.h:3"].msl,
                "color":[reference,0,0,0],"samplers":2,"comparison":[1],
                "textures":{"0":{"size":[1,1,1],"channels":1,"depth":true,"data":[one]}},
                "expected":vec![if reference < one { one } else { 0 };64*4]
            }),
        )?;
    }
    verify(
        "Proton coverage input",
        &json!({
            "vertex":vertex, "fragment":shaders["ps_atoc.h:3"].msl,
            "color":[0.5f32.to_bits(),0,0,0],
            "expected":([1f32,1.,1.,0.5].map(f32::to_bits).repeat(64))
        }),
    )?;
    for (limit, red) in [(0f32, 1f32), (254., 1.), (255., 0.)] {
        verify(
            &format!("Proton conditional return {limit}"),
            &json!({
                "vertex":vertex, "fragment":shaders["d3d12_shaders.c:1312"].msl,
                "color":[limit.to_bits(),0,0,0], "expected":([red.to_bits(),0,0,0].repeat(64))
            }),
        )?;
    }
    // Both exits before the implicit sample depend only on draw-wide data.
    let ps = &shaders["descriptors_visibility_ps.h:3"];
    let texel = [0, 1f32.to_bits(), 0, 1f32.to_bits()];
    for len in [8, 12] {
        let mut sizes = [0u32; 29];
        sizes[ps.bindings["t0"] as usize] = len;
        let pixel = if len == 12 {
            texel
        } else {
            [1f32.to_bits(), 0, 0, 1f32.to_bits()]
        };
        verify(
            &format!("Proton read-only buffer {len} bytes"),
            &json!({
                "vertex":vertex, "fragment":ps.msl, "samplers":1,
                "fragmentBuffers":{
                    "0":([1f32, 2., 3., 4.].map(f32::to_bits)),
                    (ps.bindings["t0"].to_string()):[2,4,8],
                    (ps.bindings["sizes"].to_string()):sizes
                },
                "textures":{(ps.bindings["t1"].to_string()):{"size":[1,1,1],"channels":4,"data":texel}},
                "expected":pixel.repeat(64)
            }),
        )?;
    }
    verify(
        "Proton sample zero",
        &json!({
            "vertex":vertex, "fragment":shaders["ps_multisample_color.h:3"].msl,
            "expected":([1f32.to_bits(), 0, 0, 1f32.to_bits()].repeat(64))
        }),
    )?;
    for (selector, value) in [(0, 1), (3, 2), (u32::MAX, 3)] {
        verify(
            &format!("Proton switch {selector}"),
            &json!({
                "vertex":vertex, "fragment":shaders["d3d12_shaders.c:2218"].msl,
                "uint":true, "color":[selector,0,0,0], "expected":vec![value;64*4]
            }),
        )?;
    }
    // The projected edge from (0,8) to (16,0) leaves a triangle of clear pixels.
    let expected: Vec<_> = (0..64)
        .flat_map(|i| {
            let pixel = if i % 8 + 2 * (i / 8) < 15 {
                [37., 19.]
            } else {
                [0., 1.]
            };
            pixel.map(f32::to_bits)
        })
        .collect();
    verify(
        "Proton mixed flat varyings",
        &json!({
            "vertex":shaders["vs_varying_mixed.h:3"].msl,
            "fragment":shaders["ps_varying_mixed.h:3"].msl,
            "buffers":[[37, 19, 0, 0]], "channels":2,
            "expected":expected
        }),
    )
}
