//! Exercise precompiled D3D test vectors independently of our HLSL frontend.
use super::*;
use std::collections::BTreeSet;
use unity_serialized::translation::{UnityLayout, translate_compute, translate_graphics};

use dxbc::chunks::{
    WritableChunk,
    signature::{SignatureElement, write_signature},
};

mod array;
mod march;
mod proton;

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

fn graphics_shader(
    version: u32,
    inputs: &[SignatureElement<'_>],
    outputs: &[SignatureElement<'_>],
    ops: &[u32],
) -> Vec<u8> {
    dxbc::build_dxbc(&[
        write_signature(*b"ISGN", inputs),
        write_signature(*b"OSGN", outputs),
        program(version, ops),
    ])
}

fn compute_shader(ops: &[u32]) -> Result<hlslcc::Shader> {
    hlslcc::translate(&dxbc::build_dxbc(&[program(0x50050, ops)]))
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
    hlslcc::translate(&graphics_shader(0x50, inputs, &outputs, ops))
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

// Check the common shader expansion of !isnan with unknown values at compile time.
// The final AND converts each DXBC mask to an exactly representable 0 or 1.
fn ordered_masks(vertex: &str) -> Result<()> {
    #[rustfmt::skip]
    let ops = [
        0x04000059, 0x208e46, 0, 1, 0x03000065, 0x1020f2, 0, 0x02000068, 2,
        0x08000031, 0x1000f2, 0, 0x208e46, 0, 0, 0x4001, 0, // x < 0
        0x08000018, 0x1000f2, 1, 0x4001, 0, 0x208e46, 0, 0, // 0 == x
        0x0700003c, 0x1000f2, 0, 0x100e46, 1, 0x100e46, 0,
        0x08000031, 0x1000f2, 1, 0x4001, 0, 0x208e46, 0, 0, // 0 < x
        0x0700003c, 0x1000f2, 0, 0x100e46, 1, 0x100e46, 0,
        0x07000001, 0x1020f2, 0, 0x100e46, 0, 0x4001, 0x3f800000,
        0x0100003e,
    ];
    let fragment = pixel(&ops, &[], None)?;
    for values in [
        [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::from_bits(0xffc01234),
        ],
        [-0.0, -1.0, f32::from_bits(0x7f800001), 0.0],
    ] {
        let expected = values.map(|v| if v.is_nan() { 0 } else { 1f32.to_bits() });
        for fast in [false, true] {
            verify(
                &format!("Ordered float mask (fast={fast})"),
                &json!({
                    "vertex":vertex, "fragment":fragment.msl, "fastFragmentMath":fast,
                    "color":values.map(f32::to_bits), "expected":expected.repeat(64)
                }),
            )?;
        }
    }
    Ok(())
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
    graphics_shader(0x10050, &[input], &[position], &ops)
}

fn fragment_mad() -> Vec<u8> {
    #[rustfmt::skip]
    let ops = [
        0x04000059, 0x208e46, 0, 2, 0x03000065, 0x1020f2, 0, 0x02000068, 1,
        0x0c000032, 0x100012, 0, 0x20800a, 0, 0, 0x20801a, 0, 0, 0x20800a, 0, 1,
        0x0b000032, 0x1020f2, 0, 0x20802a, 0, 0, 0x20803a, 0, 0, 0x10000a, 0,
        0x0100003e,
    ];
    graphics_shader(0x50, &[], &[field("SV_Target")], &ops)
}

#[test]
fn unity_graphics_mad_rounds_once() -> Result<()> {
    for code in [vertex_mad(), fragment_mad()] {
        let unity = translate_graphics(&code, Default::default())?.context("missing stage")?;
        assert_eq!(unity.msl.matches("fma(").count(), 2, "{:?}", unity.stage);
        assert!(!hlslcc::translate(&code)?.msl.contains("fma("));
    }
    Ok(())
}

// The first MAD rounds -2048.5² to -4196352. Only a fused second MAD
// recovers 0.25 in both the depth and color attachments.
fn unity_graphics_mad() -> Result<()> {
    let vertex =
        translate_graphics(&vertex_mad(), Default::default())?.context("missing vertex")?;
    let fragment =
        translate_graphics(&fragment_mad(), Default::default())?.context("missing fragment")?;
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

fn normal_vertex(name: &'static str, transform: Normal, shared: bool) -> (Vec<u8>, UnityLayout) {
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
    let mut layout = UnityLayout::default();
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
    let bytes = graphics_shader(0x10050, &inputs, &[clip, varying], &ops);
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
        let unity = translate_graphics(&code, layout)?.context("vertex")?;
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

fn vertex_with_texcoord(ops: &[u32]) -> Result<hlslcc::Shader> {
    let outputs = [
        SignatureElement {
            system_value: 1,
            ..field("SV_Position")
        },
        SignatureElement {
            register: 1,
            ..field("TEXCOORD")
        },
    ];
    let code = graphics_shader(0x10050, &[field("POSITION")], &outputs, ops);
    hlslcc::translate(&code)
}

const TEXCOORD: &str = r#"#include <metal_stdlib>
using namespace metal;
struct Input { float4 sum [[user(locn1)]]; };
fragment float4 xlatMtlMain(Input i [[stage_in]]) { return i.sum; }"#;

fn vertex_dot_sum() -> Result<()> {
    #[rustfmt::skip]
    let ops = [
        0x04000059,0x208e46,0,3, 0x0300005f,0x1010f2,0,
        0x04000067,0x1020f2,0,1, 0x03000065,0x1020f2,1, 0x02000068,1,
        0x05000036,0x1020f2,0,0x101e46,0, // mov o0, v0
        0x08000011,0x100012,0,0x101e46,0,0x208e46,0,0,
        0x08000011,0x100022,0,0x101e46,0,0x208e46,0,1,
        0x08000011,0x100042,0,0x101e46,0,0x208e46,0,2,
        0x07000000,0x100082,0,0x10001a,0,0x10002a,0, // r0.w = y + z
        0x07000000,0x100082,0,0x10000a,0,0x10003a,0, // r0.w = x + w
        0x05000036,0x1020f2,1,0x100e46,0, 0x0100003e,
    ];
    let vertex = vertex_with_texcoord(&ops)?;
    // Both other groupings round the unit term away in binary32.
    let [x, y, z] = [1.0f32, 33554432., -33554432.];
    let rows = [x, y, z].map(|w| [0, 0, 0, w.to_bits()]);
    verify(
        "Vertex dot sum",
        &json!({
            "vertex":vertex.msl, "fragment":TEXCOORD, "fastVertexMath":true,
            "buffers":[rows.as_flattened()],
            "expected":([x,y,z,x+(y+z)].map(f32::to_bits).repeat(64))
        }),
    )
}

fn transform_ops() -> Vec<u32> {
    #[rustfmt::skip]
    let mut ops = vec![
        0x04000059,0x208e46,0,6, 0x0300005f,0x1010f2,0,
        0x04000067,0x1020f2,0,1, 0x03000065,0x1020f2,1, 0x02000068,4,
        0x05000036,0x1020f2,0,0x101e46,0,
        0x09000038,0x1000f2,0,0x208e46,0,4,0x208e46,0,5, // mul r0, b0[4], b0[5]
    ];
    for (row, src) in [0x100e46, 0x100396, 0x1004e6].into_iter().enumerate() {
        for col in [3, 1, 0, 2] {
            let dst = 0x100002 | (0x10 << col);
            ops.extend([0x08000011, dst, 1 + row as u32, src, 0, 0x208e46, 0, col]);
        }
    }
    // Accumulate the bits before interpolation so a lost zero sign is observable.
    for row in [2, 3] {
        ops.extend([0x07000057, 0x1000f2, 1, 0x100e46, 1, 0x100e46, row]);
    }
    ops.extend([0x05000056, 0x1020f2, 1, 0x100e46, 1, 0x0100003e]); // utof
    ops
}

#[test]
fn transform_requires_complete_unmodified_columns() -> Result<()> {
    let mut ops = transform_ops();
    assert!(vertex_with_texcoord(&ops)?.msl.contains("transformRows("));
    let last = ops
        .iter()
        .rposition(|&x| x == 0x08000011)
        .context("missing dp4")?;
    for (offset, replacement) in [(0, 0x08002011), (5, 0x208396), (7, 4)] {
        let old = std::mem::replace(&mut ops[last + offset], replacement);
        assert!(!vertex_with_texcoord(&ops)?.msl.contains("transformRows("));
        ops[last + offset] = old;
    }
    Ok(())
}

fn vertex_transform() -> Result<()> {
    let vertex = vertex_with_texcoord(&transform_ops())?;
    for (x, y) in [
        ([-0., -1., -2., 4.], 0.),
        ([-0., -1., -2., -4.], 0.),
        ([-0., 1., -2., -4.], -0.),
        ([1., 2., 3., 4.], 0.5),
    ] {
        let columns: [[f32; 4]; 4] = [
            [1., y, 0., 0.],
            [0., 1., 0., 0.],
            [0., 0., 1., 0.],
            [1., 2., -1., 0.5],
        ];
        let expected = columns.map(|col| {
            let mut bits = 0;
            for row in 0..3 {
                let [a, b, c, d] = [0, 1, 2, 3].map(|k| x[(k + row) % 4] * col[k]);
                bits ^= (a + b + c + d).to_bits();
            }
            (bits as f32).to_bits()
        });
        let mut constants = columns.to_vec();
        constants.extend([x, [1.; 4]]);
        let cb = constants
            .as_flattened()
            .iter()
            .map(|x| x.to_bits())
            .collect::<Vec<_>>();
        for fast in [false, true] {
            verify(
                "Vertex transform",
                &json!({
                    "vertex":vertex.msl, "fragment":TEXCOORD, "fastVertexMath":fast,
                    "buffers":[cb], "expected":expected.repeat(64)
                }),
            )?;
        }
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
        let vertex = translate_graphics(&code, layout)?.context("missing vertex")?;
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
    let code = graphics_shader(0x50, &[instance], &[field("SV_Target")], &ops);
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
        let mut layout = UnityLayout::default();
        if flexible {
            layout.instances.insert(1, (0, 1));
        }
        let shader = translate_graphics(&code, layout)?.context("missing fragment")?;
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
    let kernel = compute_shader(&ops)?;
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
                    let target = compare::target(shader.stage, &shader);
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
    // Both sides of the comparison have the sign bit set in some lanes.
    // The last column reads outside the atomic view. Store the returned old
    // word in a separate, wider texture and check the zero at the boundary.
    #[rustfmt::skip]
    let max = compute_shader(&[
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
        let add = compute_shader(&[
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

// The last thread's first word fits even when its second word is outside the
// allocation. A short device view must still leave the final record untouched.
fn shared_words() -> Result<()> {
    for (shared, view) in [(64, 64), (60, 64), (64, 56)] {
        #[rustfmt::skip]
        let kernel = compute_shader(&[
            0x0400009e, 0x11e000, 0, 8, // u0, two words per record
            0x0400009f, 0x11f000, 0, shared,
            0x0200005f, 0x24012, 0x02000068, 2, 0x0400009b, 8, 1, 1,
            0x06000029, 0x100012, 0, 0x2400a, 0x4001, 3,
            0x070000a6, 0x11f032, 0, 0x10000a, 0, 0x4001, 17,
            0x010018be, // sync_g_t
            0x070000a5, 0x100032, 1, 0x10000a, 0, 0x11f046, 0,
            0x080000a8, 0x11e032, 0, 0x2400a, 0x4001, 0, 0x100046, 1,
            0x0100003e,
        ])?;
        let expected: Vec<_> = (0..16)
            .map(|i| {
                if 4 * i >= view {
                    SENTINEL
                } else if 4 * i >= shared {
                    0
                } else {
                    17
                }
            })
            .collect();
        verify(
            &format!("Shared {shared} bytes, device {view} bytes"),
            &json!({
                "kernel":kernel, "groups":[1,1,1],
                "records":{"u0":{"bytes":view,"data":vec![SENTINEL;16],"expected":expected}}
            }),
        )?;
    }
    Ok(())
}

fn structured_buffers() -> Result<()> {
    // Table rows depend on both the thread and the induction variable.
    // Preserve the last comparison and counter after the loop exits.
    #[rustfmt::skip]
    let table = compute_shader(&[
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
    let load = compute_shader(&[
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
    for (op, start, end, n, inputs) in [
        (0x050000b2, 2, 10, 8, 0),
        (0x050000b3, 10, 2, 8, 0),
        (0x050000b2, u32::MAX, 0, 1, 0),
        (0x050000b3, 0, u32::MAX, 1, 0),
        // The extra counter requires an argument buffer even with only 29 views.
        (0x050000b2, 2, 10, 8, 28),
    ] {
        let mut code = Vec::new();
        let mut records = json!({});
        for i in 0..inputs {
            code.extend([0x030000a1, 0x107000, i]); // dcl_resource_raw tN
            records[format!("t{i}")] = json!({"bytes":4,"data":[i]});
        }
        #[rustfmt::skip]
        code.extend([
            0x0400009e,0x11e000,1,4, 0x02000068,1, 0x0400009b,n,1,1,
            op,0x100012,0,0x11e000,1,
            0x090000a8,0x11e012,1,0x10000a,0,0x4001,0,0x10000a,0,
            0x0100003e,
        ]);
        let counter = compute_shader(&code)?;
        assert_eq!(counter.bindings.contains_key("views"), inputs != 0);
        let mut expected = [SENTINEL; 12];
        if n == 8 {
            for i in 2..10 {
                expected[i as usize] = i;
            }
        }
        records["u1"] = json!({"bytes":48,"data":vec![SENTINEL;12],"expected":expected});
        records["u1_counter"] =
            json!({"bytes":4,"data":[start,SENTINEL],"expected":[end,SENTINEL]});
        verify(
            &format!("UAV counter {start} to {end}, {inputs} inputs"),
            &json!({"kernel":counter,"groups":[1,1,1],"records":records}),
        )?;
    }
    Ok(())
}

fn independent_compute_slots() -> Result<()> {
    // D3D u0 and u3 become Metal buffer(0) and texture(0) in the same dispatch.
    #[rustfmt::skip]
    let ops = [
        0x0400009b, 8, 1, 1, 0x0200005f, 0x20072,
        0x0400009e, 0x11e000, 0, 16, 0x0400189c, 0x11e001, 3, 0x5555,
        0x02000068, 1,
        0x080000a7, 0x1000f2, 0, 0x2000a, 0x4001, 0, 0x11ee46, 0,
        0x060000a4, 0x11e0f2, 3, 0x20246, 0x100e46, 0,
        0x0100003e,
    ];
    let code = dxbc::build_dxbc(&[program(0x50050, &ops)]);
    let kernel = translate_compute(&code, BTreeMap::new())?.context("missing compute shader")?;
    assert_eq!((kernel.bindings["u0"], kernel.bindings["u3"]), (0, 0));
    let data = (1..=32)
        .map(|i| (i as f32 * 0.125).to_bits())
        .collect::<Vec<_>>();
    verify(
        "Structured buffer to compacted writable texture",
        &json!({
            "kernel":kernel,"groups":[1,1,1],
            "records":{"u0":{"data":data,"bytes":128}},
            "textures":{"u3":{"size":[8,1,1],"channels":4,"data":([0;32]),"expected":data}}
        }),
    )
}

fn vertex_stores() -> Result<()> {
    let position = SignatureElement {
        system_value: 1,
        ..field("SV_Position")
    };
    let id = SignatureElement {
        register: 1,
        system_value: 6,
        component_type: 1,
        mask: 1,
        rw_mask: 1,
        ..field("SV_VertexID")
    };
    let one = 1f32.to_bits();
    let red = [one, 0, 0, one];
    let fragment = "#include <metal_stdlib>\nusing namespace metal; fragment float4 xlatMtlMain() { return float4(1,0,0,1); }";
    #[rustfmt::skip]
    let ops = [
        0x04000059, 0x208e46, 0, 1, 0x0400009e, 0x11e000, 5, 16,
        0x0300005f, 0x1010f2, 0, 0x04000060, 0x101012, 1, 6,
        0x04000067, 0x1020f2, 0, 1, 0x05000036, 0x1020f2, 0, 0x101e46, 0,
        0x0404003f, 0x20801a, 0, 0, // return if cb0.y
        0x0a0000a8, 0x11e032, 5, 0x10100a, 1, 0x20800a, 0, 0, 0x101e46, 0,
        0x0100003e,
    ];
    let input = SignatureElement {
        rw_mask: 15,
        ..field("POSITION")
    };
    let vertex = hlslcc::translate(&graphics_shader(
        0x10050,
        &[input, id],
        std::slice::from_ref(&position),
        &ops,
    ))?;
    // The survey must link the storage entry even without a fragment partner.
    let checker = PathBuf::from(env::var_os("SHADER_READBACK").context("missing Metal probe")?)
        .with_file_name("check");
    let root = tempfile::tempdir()?;
    let dir = root.path().join("msl");
    fs::create_dir(&dir)?;
    let key = Digest::of(vertex.msl.as_bytes());
    let target = compare::target(vertex.stage, &vertex);
    fs::write(dir.join(format!("{key}.metal")), &vertex.msl)?;
    fs::write(
        dir.join("sources.json"),
        serde_json::to_vec(&BTreeMap::from([(key, target)]))?,
    )?;
    assert!(compare::check(root.path(), &checker)?.contains(&key.to_string()));
    // The full-screen triangle must render even when the storage pass returns
    // early, the record is partial or a dynamic field would cross the stride.
    for (offset, bytes, skip) in [(0, 48, 0), (8, 47, 0), (2, 48, 0), (12, 48, 0), (4, 48, 1)] {
        let mut expected = [SENTINEL; 16];
        if skip == 0 && offset <= 8 && offset % 4 == 0 {
            for (i, xy) in [[-1f32, -1.], [3., -1.], [-1., 3.]]
                .into_iter()
                .enumerate()
                .take(bytes / 16)
            {
                let at = i * 4 + offset / 4;
                expected[at..at + 2].copy_from_slice(&xy.map(f32::to_bits));
            }
        }
        verify(
            &format!("Vertex UAV offset {offset}, {bytes} bytes, skip {skip}"),
            &json!({"vertex":vertex, "fragment":fragment, "buffers":[[offset,skip,0,0]],
                    "records":{"u5":{"bytes":bytes, "data":([SENTINEL;16]), "expected":expected}},
                    "expected":red.repeat(64)}),
        )?;
    }

    #[rustfmt::skip]
    let point = [
        0x0400009e, 0x11e000, 2, 4, 0x04000067, 0x1020f2, 0, 1,
        0x090000a8, 0x11e012, 2, 0x4001, 1, 0x4001, 0, 0x4001, 7,
        0x08000036, 0x1020f2, 0, 0x4002, 0, 0, 0, one, 0x0100003e,
    ];
    let vertex = hlslcc::translate(&graphics_shader(0x10050, &[], &[position], &point))?;
    verify(
        "Vertex UAV point",
        &json!({
            "vertex":vertex, "fragment":fragment, "point":true, "side":1, "expected":red,
            "records":{"u2":{"bytes":8,"data":[0,0,SENTINEL],"expected":[0,7,SENTINEL]}}
        }),
    )
}

#[test]
#[ignore = "requires the vkd3d 1.19 source tree and Metal"]
fn conformance() -> Result<()> {
    vertex_stores()?;
    independent_compute_slots()?;
    march::readback()?;
    unity_graphics_mad()?;
    vertex_dot_sum()?;
    vertex_transform()?;
    unity_normals()?;
    instance_bounds()?;
    shared_words()?;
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
        [(49, 50), (173, 193)],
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
    let shaders = check(temp.path(), files, [(33, 34), (570, 581)])?;
    proton::buffers(&shaders)?;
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
    proton::graphics(&shaders, &probe, temp.path())?;
    let vertex = &shaders["vs_mismatch_min16float.h:3"].msl;
    mixed_depth(vertex)?;
    ordered_masks(vertex)?;
    conservative_depth(vertex)?;
    packed_face()?;
    indexed_derivative(vertex)?;
    split_derivatives(vertex)?;
    biased_mip(vertex)?;
    array::readback(vertex)?;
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
