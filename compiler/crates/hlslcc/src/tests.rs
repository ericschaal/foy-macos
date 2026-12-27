mod bounds;

use super::*;
use anyhow::Context;
use dxbc::chunks::{
    WritableChunk,
    signature::{SignatureElement, write_signature},
};
use layout::{BufferSlots, GraphicsLayout, StageLayout, TextureSlots};

fn instructions(version: u32, body: &[u32]) -> WritableChunk {
    let count = body.len() as u32 + 3;
    let data = [version, count]
        .into_iter()
        .chain(body.iter().copied())
        .chain([0x0100003e])
        .flat_map(u32::to_le_bytes)
        .collect();
    WritableChunk {
        fourcc: *b"SHEX",
        data,
    }
}

fn shader(body: &[u32]) -> Vec<u8> {
    dxbc::build_dxbc(&[instructions(0x50050, body)])
}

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
    body: &[u32],
) -> Vec<u8> {
    dxbc::build_dxbc(&[
        write_signature(*b"ISGN", inputs),
        write_signature(*b"OSGN", outputs),
        instructions(version, body),
    ])
}

fn pixel_shader(body: &[u32]) -> Vec<u8> {
    graphics_shader(0x50, &[field("TEXCOORD")], &[field("SV_Target")], body)
}

#[rustfmt::skip]
const DECL:&[u32]=&[
    0x0400009b,8,4,1,           // dcl_thread_group 8,4,1
    0x0400409c,0x11e001,3,0x5555, // dcl_uav_typed_texture2darray u3
    0x0200005f,0x20072,           // dcl_input vThreadID.xyz
    0x02000068,1,                 // dcl_temps 1
];

#[test]
fn identity_swizzles_are_removed_only_at_the_declared_width() {
    use values::{Base, Lane, Type, expression};

    let pair = |width| {
        [0, 1].map(|c| Lane::Value {
            ty: Type::Float,
            base: Base::Result {
                id: 7,
                uniform: false,
                width,
            },
            component: Some(c),
        })
    };
    assert_eq!(expression(&pair(2), Type::Float), "v7");
    assert_eq!(expression(&pair(4), Type::Float), "v7.xy");
    assert_eq!(expression(&pair(2), Type::Uint), "as_type<uint2>(v7)");
    assert_eq!(expression(&pair(2)[..1], Type::Uint), "as_type<uint>(v7.x)");
}

fn named_graphics(bytes: &[u8], graphics: GraphicsLayout) -> Result<Option<Shader>> {
    translate_with_layout(
        bytes,
        MetalLayout {
            stage: StageLayout::Graphics(graphics),
            textures: TextureSlots::FixedWrites,
            ..Default::default()
        },
    )
}

fn fixed_kernel(bytes: &[u8]) -> Result<Option<Shader>> {
    translate_with_layout(
        bytes,
        MetalLayout {
            stage: StageLayout::FixedKernel,
            buffers: BufferSlots::CallerChecked,
            textures: TextureSlots::WritableFirst,
            ..Default::default()
        },
    )
}

#[test]
fn named_attributes_follow_declarations_and_outputs_keep_packed_semantics() -> Result<()> {
    let packed = |name, register, mask| SignatureElement {
        register,
        mask,
        ..field(name)
    };
    let inputs = [packed("TEXCOORD", 2, 3), packed("POSITION", 6, 15)];
    let outputs = [
        SignatureElement {
            system_value: 1,
            ..field("SV_Position")
        },
        packed("TEXCOORD", 1, 3),
        packed("COLOR", 1, 12),
    ];
    #[rustfmt::skip]
    let body = [
        0x0300005f,0x1010f2,6, 0x0300005f,0x101032,2,
        0x04000067,0x1020f2,0,1, 0x03000065,0x1020f2,1,
        0x05000036,0x1020f2,0,0x101e46,6,
        0x05000036,0x1020f2,1,0x101446,2,
        0x0304003f,0x10100a,2,
    ];
    let bytes = graphics_shader(0x10050, &inputs, &outputs, &body);
    let result = named_graphics(&bytes, GraphicsLayout::default())?.context("missing shader")?;
    assert_eq!(result.attributes, [("float4", 0), ("float2", 1)]);
    assert!(result.msl.contains("v6_15 [[ attribute(0) ]]"));
    assert!(result.msl.contains("float2 v1_3 [[ user(TEXCOORD0) ]]"));
    assert!(result.msl.contains("float2 v1_12 [[ user(COLOR0) ]]"));
    assert!(result.msl.contains("value.o1.xy, value.o1.zw"));
    assert_eq!(result.msl.matches("return packVertex(out);").count(), 2);
    Ok(())
}

#[test]
fn ordered_masks_require_three_comparisons_of_the_same_lanes() -> Result<()> {
    #[rustfmt::skip]
    let code = [
        0x03001062, 0x1010f2, 0, 0x03000065, 0x1020f2, 0, 0x02000068, 2,
        0x07000031, 0x1000f2, 0, 0x101e46, 0, 0x4001, 0, // v < 0
        0x07000031, 0x1000f2, 1, 0x4001, 0, 0x101e46, 0, // 0 < v
        0x0700003c, 0x1000f2, 0, 0x100e46, 0, 0x100e46, 1,
        0x07000018, 0x1000f2, 1, 0x101e46, 0, 0x4001, 0, // v == 0
        0x0700003c, 0x1020f2, 0, 0x100e46, 0, 0x100e46, 1,
    ];
    let msl = translate(&pixel_shader(&code))?.msl;
    assert!(msl.contains("0x7f800000u"), "{msl}");
    assert!(!msl.contains(" < float4"));
    for (index, replacement) in [
        (20, 0x101006),       // second comparison uses xxxx
        (29, 0x07000031),     // repeats v < 0 instead of testing equality
        (32, 0x1011b6),       // equality reverses components
        (35, 1f32.to_bits()), // different threshold
        (39, 0x100006),       // OR combines unrelated lanes
    ] {
        let mut other = code;
        other[index] = replacement;
        assert!(
            !translate(&pixel_shader(&other))?
                .msl
                .contains("0x7f800000u")
        );
    }
    Ok(())
}

#[test]
fn named_layout_relocates_before_swizzling_and_rejects_dynamic_aliases() -> Result<()> {
    let layout = || GraphicsLayout {
        moves: [((0, 0, 2), 3)].into(),
        ..Default::default()
    };
    let emit = |src: &[u32]| {
        named_graphics(
            &pixel_shader(
                &[
                    &[
                        0x04000859, 0x208e46, 0, 1, 0x03001062, 0x1010f2, 0, 0x03000065, 0x1020f2,
                        0,
                    ][..],
                    src,
                ]
                .concat(),
            ),
            layout(),
        )
    };
    let result = emit(&[0x06000036, 0x1020f2, 0, 0x20802a, 0, 0])?.context("missing shader")?;
    assert_eq!(result.constants[&0], 64);
    assert!(result.msl.contains("float4(b0[3].x)"));
    assert!(result.msl.contains("color(xlt_remap_o[0])"));
    let error = emit(&[0x07000036, 0x1020f2, 0, 0x420802a, 0, 0x10100a, 0])
        .err()
        .context("accepted dynamically indexed relocation")?;
    assert!(format!("{error:#}").contains("dynamic indexing of relocated constants"));
    Ok(())
}

#[test]
fn vertex_stores_have_a_separate_non_rasterizing_entry() -> Result<()> {
    let position = SignatureElement {
        system_value: 1,
        ..field("SV_Position")
    };
    #[rustfmt::skip]
    let decl = [
        0x04000059, 0x208e46, 0, 1, // cb0
        0x0400009e, 0x11e000, 2, 16, // u2
        0x04000067, 0x1020f2, 0, 1, // SV_Position
        0x02000068, 1,
        0x06000036, 0x1020f2, 0, 0x208e46, 0, 0, // position from cb0
    ];
    let code = |ops: &[u32]| {
        graphics_shader(
            0x10050,
            &[],
            std::slice::from_ref(&position),
            &[&decl[..], ops].concat(),
        )
    };
    #[rustfmt::skip]
    let ops = [
        0x0404003f, 0x20801a, 0, 0, // retc_nz cb0[0].y
        0x0404001f, 0x20803a, 0, 0, // if_nz cb0[0].w
        0x0c0000a8, 0x11e032, 2, 0x20800a, 0, 0, 0x20802a, 0, 0, 0x208e46, 0, 0,
        0x01000015,
    ];
    let bytes = code(&ops);
    let shader = translate(&bytes)?;
    let entry = shader.vertex_prepass.context("missing vertex stores")?;
    assert!(shader.point_size && shader.msl.contains("[[point_size]]"));
    let (stores, raster) = shader
        .msl
        .split_once("vertex Output xlatMtlMain(")
        .context("missing raster stage")?;
    assert!(stores.contains(&format!("vertex void {entry}(")));
    assert!(stores.contains("return;") && !stores.contains("out.o0"));
    assert!(stores.contains("sizes[14] / 16u") && stores.contains("u2["));
    assert!(raster.contains("return out;") && raster.contains("out.o0"));
    assert!(!raster.contains("u2["));
    assert!(named_graphics(&bytes, GraphicsLayout::default()).is_err());
    // With no early exit, control flow that only guards stores belongs to the prepass.
    let direct = translate(&code(&ops[4..]))?;
    let (stores, raster) = direct
        .msl
        .split_once("vertex Output xlatMtlMain(")
        .context("missing direct raster stage")?;
    assert!(stores.contains("if (") && stores.contains("u2["));
    assert!(raster.contains("out.o0") && !raster.contains("if ("));
    assert_eq!(translate(&code(&[]))?.vertex_prepass, None);
    // A read of a writable view ties the two results to a single execution.
    let load = [0x090000a7, 0x100012, 0, 0x4001, 0, 0x4001, 0, 0x11e006, 2];
    assert!(translate(&code(&[&load[..], &ops].concat())).is_err());
    Ok(())
}

#[test]
fn vertex_capture_keeps_registers_and_uavs_separate() -> Result<()> {
    let field3 = SignatureElement {
        register: 3,
        ..field("VALUE")
    };
    #[rustfmt::skip]
    let body = [
        0x04000059, 0x208e46, 0, 1, // cb0
        0x0400009e, 0x11e000, 2, 16, // u2
        0x03000065, 0x1020f2, 3, // o3
        0x06000036, 0x1020f2, 3, 0x208e46, 0, 0, // o3 = cb0[0]
        0x0404003f, 0x20801a, 0, 0, // retc_nz cb0[0].y
        0x0c0000a8, 0x11e032, 2, 0x20800a, 0, 0, 0x20802a, 0, 0, 0x208e46, 0, 0,
    ];
    let code = graphics_shader(0x10050, &[], std::slice::from_ref(&field3), &body);
    let shader = translate(&code)?;
    assert_eq!(shader.vertex_capture, Some(vec![("float4", 3)]));
    assert_eq!(shader.strides["vertex_output"], 16);
    assert!(shader.vertex_prepass.is_none() && !shader.point_size);
    assert_eq!(shader.bindings["u2"], 14);
    assert_eq!(shader.bindings["vertex_output"], 15);
    assert_eq!(shader.bindings["vertex_count"], 16);
    assert!(shader.msl.contains("sizes[15]") && shader.msl.contains("out.o3 = b0[0]"));
    assert!(shader.msl.contains("u2[") && !shader.msl.contains("return out"));
    assert!(named_graphics(&code, GraphicsLayout::default()).is_err());
    assert!(translate(&graphics_shader(0x10050, &[], &[field3], &[])).is_err());
    let pos = SignatureElement {
        system_value: 1,
        ..field("SV_Position")
    };
    assert!(translate(&graphics_shader(0x10050, &[], &[pos], &[])).is_err());
    Ok(())
}

#[test]
fn vertex_preserves_unwritten_user_varyings_without_relaxing_position() -> Result<()> {
    let emit = |rw_mask, body: &[u32]| {
        let outputs = [
            SignatureElement {
                system_value: 1,
                ..field("SV_Position")
            },
            SignatureElement {
                register: 2,
                rw_mask,
                ..field("TEXCOORD")
            },
        ];
        graphics_shader(0x10050, &[], &outputs, body)
    };
    let code = [
        0x04000067, 0x1020f2, 0, 1, 0x05000036, 0x1020f2, 0, 0x4001, 0,
    ];
    let msl = translate(&emit(15, &code))?.msl;
    assert!(msl.contains("float4 o2 [[user(locn2)]];") && msl.contains("Output out = {};"));
    assert!(!translate(&emit(14, &code))?.msl.contains("user(locn2)"));
    assert!(translate(&emit(15, &code[..4])).is_err());
    Ok(())
}

#[test]
fn packed_front_face_keeps_the_flat_varying_in_its_own_lane() -> Result<()> {
    let emit = |mask, read_instance| {
        let inputs = [
            SignatureElement {
                component_type: 1,
                mask: 1,
                ..field("SV_InstanceID")
            },
            SignatureElement {
                system_value: 9,
                component_type: 1,
                mask,
                ..field("SV_IsFrontFace")
            },
        ];
        let mut ops = vec![0x04000863, 0x101022, 0, 9]; // dcl_input_ps_sgv v0.y, is_front_face
        if read_instance {
            ops.extend([0x03000862, 0x101012, 0]);
        }
        ops.extend([
            0x03000065, 0x1020f2, 0, 0x09000037, 0x1020f2, 0, 0x10101a, 0,
        ]);
        if read_instance {
            ops.extend([0x10100a, 0]);
        } else {
            ops.extend([0x4001, 1f32.to_bits()]);
        }
        ops.extend([0x4001, 0]);
        translate(&graphics_shader(0x50, &inputs, &[field("SV_Target")], &ops))
    };
    let msl = emit(2, true)?.msl;
    assert!(msl.contains("uint4 v0 [[user(locn0), flat]]"));
    assert!(msl.contains("in.v0.x") && msl.contains("sys_front_facing"));
    assert!(!msl.contains("in.v0.y"));
    assert!(!emit(2, false)?.msl.contains("[[stage_in]]"));
    for bad in [1, 4, 6] {
        assert!(emit(bad, true).is_err());
    }
    Ok(())
}

#[test]
fn packed_system_lanes_preserve_the_varying_type_in_either_signature_order() -> Result<()> {
    let system = |name, system_value, mask| SignatureElement {
        system_value,
        component_type: 1,
        mask,
        ..field(name)
    };
    let mut inputs = [
        system("SV_PrimitiveID", 7, 4),
        system("SV_IsFrontFace", 9, 8),
        SignatureElement {
            mask: 3,
            ..field("ARG")
        },
    ];
    let pixel = |inputs: &[SignatureElement], id| {
        #[rustfmt::skip]
        let code = [
            0x03000862, 0x101032, 0,
            0x04000863, 0x101042, 0, id,
            0x04000863, 0x101082, 0, 9,
            0x03000065, 0x1020f2, 0,
            0x05000036, 0x1020f2, 0, 0x101e46, 0,
        ];
        graphics_shader(0x50, inputs, &[field("SV_Target")], &code)
    };
    let bytes = pixel(&inputs, 7);
    let msl = translate(&bytes)?.msl;
    assert!(msl.contains("float4 v0 [[user(locn0), flat]]"));
    assert!(msl.contains("sys_primitive_id") && msl.contains("sys_front_facing"));
    let named = named_graphics(&bytes, GraphicsLayout::default())?.context("missing fragment")?;
    assert!(named.msl.contains("float2 v0_3 [[ user(ARG0)"));
    inputs.reverse();
    assert_eq!(translate(&pixel(&inputs, 7))?.msl, msl);
    assert!(translate(&pixel(&inputs, 10)).is_err());
    inputs[0].mask = 7;
    assert!(translate(&pixel(&inputs, 7)).is_err());
    Ok(())
}

#[test]
fn saturated_rounding_clamps_after_the_operation() -> Result<()> {
    for (op, method) in [
        (0x40, "rint"),
        (0x41, "floor"),
        (0x42, "ceil"),
        (0x43, "trunc"),
    ] {
        let shader = translate(&pixel_shader(&[
            0x03001062,
            0x1010f2,
            0,
            0x03000065,
            0x1020f2,
            0,
            0x05002000 | op,
            0x1020f2,
            0,
            0x101e46,
            0,
        ]))?;
        assert!(
            shader
                .msl
                .contains(&format!("fmax(float4(0.0f), {method}(in.v0)"))
        );
    }
    Ok(())
}

#[test]
fn fragment_derivatives_require_uniform_control() -> Result<()> {
    let pixel = |condition: [u32; 2]| {
        let body = [
            0x03001062,
            0x1010f2,
            0, // dcl_input_ps linear v0
            0x03000065,
            0x1020f2,
            0, // dcl_output o0
            0x02000068,
            1,
            0x0304001f,
            condition[0],
            condition[1],
            0x0500000b,
            0x100012,
            0,
            0x10100a,
            0, // deriv_rtx r0.x, v0.x
            0x01000012,
            0x05000036,
            0x100012,
            0,
            0x4001,
            0, // mov r0.x, 0
            0x01000015,
            0x05000036,
            0x1020f2,
            0,
            0x10000a,
            0, // mov o0, r0.x
        ];
        pixel_shader(&body)
    };
    let result = translate(&pixel([0x4001, 1]))?;
    assert_eq!(result.stage, Stage::Fragment);
    assert_eq!(result.targets, [("float4", 0)]);
    assert!(result.msl.contains("dfdx(in.v0.x)"));
    assert!(result.msl.contains("[[color(0)]]"));
    let varying = translate(&pixel([0x10100a, 0]))?.msl;
    let (entry, branch) = varying
        .split_once("if (")
        .context("missing varying branch")?;
    assert!(entry.contains("dfdx(in.v0.x)") && !branch.contains("dfdx("));
    Ok(())
}

#[test]
fn depth_views_support_comparisons_and_ordinary_reads_in_either_order() -> Result<()> {
    let decl = [
        0x0300005a, 0x106000, 0, // s0
        0x0300085a, 0x106000, 1, // s1 comparison
        0x04001858, 0x107000, 0, 0x5555, // t0
        0x03001062, 0x1010f2, 0, 0x03000065, 0x1020f2, 0, 0x02000068, 2,
    ];
    let cmp = [
        0x0b000047, 0x1000f2, 0, 0x101046, 0, 0x107e46, 0, 0x106000, 1, 0x4001, 0,
    ];
    let sample = [
        0x09000045, 0x1000f2, 1, 0x101046, 0, 0x107e46, 0, 0x106000, 0,
    ];
    let load = [0x0700002d, 0x1000f2, 1, 0x4001, 0, 0x107e46, 0];
    let out = [0x07000000, 0x1020f2, 0, 0x100e46, 0, 0x100e46, 1];
    for read in [&sample[..], &load[..]] {
        for (a, b) in [(&cmp[..], read), (read, &cmp[..])] {
            let shader = translate(&pixel_shader(&[&decl[..], a, b, &out].concat()))?;
            assert_eq!(shader.comparison_samplers, [1]);
            assert!(shader.msl.contains("depth2d<float, access::sample> t0"));
            assert!(shader.msl.contains("float4(t0.sample_compare("));
            assert!(shader.msl.contains(", 0.0f, 0.0f, 1.0f);"));
        }
    }
    let mut gather = sample;
    gather[0] = 0x0900006d;
    gather[7] = 0x10601a; // gather green
    let code = pixel_shader(&[&decl[..], &gather, &cmp, &out].concat());
    let err = translate(&code)
        .err()
        .context("accepted a non-red depth gather")?;
    assert!(err.to_string().contains("expected red channel"));
    Ok(())
}

#[test]
fn array_samples_keep_the_slice_out_of_explicit_gradients() -> Result<()> {
    let mut body = [
        0x0300005a, 0x106000, 0, // s0
        0x04004058, 0x107000, 0, 0x5555, // t0 array
        0x03001062, 0x1010f2, 0, 0x03000065, 0x1020f2, 0, 0x0d000049, 0x1020f2, 0, 0x101e46, 0,
        0x107e46, 0, 0x106000, 0, 0x101046, 0, 0x101016,
        0, // sample_d o0, v0.xyz, t0, s0, v0.xy, v0.yx
    ];
    let code = translate(&pixel_shader(&body))?.msl;
    assert!(code.contains(".sample(s0, in.v0.xy, uint(clamp(rint(in.v0.z)"));
    assert!(code.contains("gradient2d(in.v0.xy, in.v0.yx)"));
    body[3] = 0x04002858; // 2D gradients are invalid for a 3D texture
    assert!(translate(&pixel_shader(&body)).is_err());
    Ok(())
}

const TWO_TEXTURES: &[u32] = &[
    0x04000059, 0x208e46, 0, 1, // b0
    0x0300005a, 0x106000, 0, // s0
    0x04001858, 0x107000, 0, 0x5555, // t0
    0x04001858, 0x107000, 1, 0x5555, // t1
    0x03001062, 0x1010f2, 0, 0x03000065, 0x1020f2, 0, 0x02000068, 3,
];

#[test]
fn vertex_dot_sums_keep_the_first_rounding_point() -> Result<()> {
    let emit = |second: u32, rhs| -> Result<_> {
        #[rustfmt::skip]
        let body = [
            0x04000059,0x208e46,0,3, 0x0300005f,0x1010f2,0,
            0x04000067,0x1020f2,0,1, 0x02000068,1,
            0x08000011,0x100012,0,0x101e46,0,0x208e46,0,0, // dp4 r0.x
            second,    0x100022,0,0x101e46,0,0x208e46,0,1, // r0.y
            0x08000011,0x100042,0,0x101e46,0,0x208e46,0,2, // dp4 r0.z
            0x07000000,0x100082,0,0x10001a,0,rhs,0, // r0.w = y + rhs
            0x07000000,0x100082,0,0x10000a,0,0x10003a,0, // r0.w = x + w
            0x05000036,0x1020f2,0,0x100e46,0,
        ];
        let outputs = [SignatureElement {
            system_value: 1,
            ..field("SV_Position")
        }];
        let dxbc = graphics_shader(0x10050, &[field("POSITION")], &outputs, &body);
        Ok(translate(&dxbc)?.msl)
    };
    for dp in [0x0800000f, 0x08000010, 0x08000011] {
        let code = emit(dp, 0x10002a)?;
        assert!(code.contains("#pragma METAL fp math_mode(safe)"));
        assert_eq!(code.matches(" = orderedAdd(").count(), 1);
    }
    assert!(!emit(0x08000038, 0x10002a)?.contains("orderedAdd")); // mul
    assert!(!emit(0x08000011, 0x10001a)?.contains("orderedAdd")); // double
    Ok(())
}

#[test]
fn vertex_products_cross_only_independent_sample_consumers() -> Result<()> {
    let inputs = [field("POSITION")];
    let outputs = [SignatureElement {
        system_value: 1,
        ..field("SV_Position")
    }];
    #[rustfmt::skip]
    let header = [
        0x0300005f,0x1010f2,0, 0x04000067,0x1020f2,0,1, 0x02000068,6,
        0x0b000048,0x1000f2,0,0x101046,0,0x107e46,0,0x106000,0,0x4001,0,
    ];
    let emit = |source, reg, coords| -> Result<_> {
        #[rustfmt::skip]
        let tail = [
            0x0b000048,0x1000f2,1,coords,0,0x107e46,1,0x106000,0,0x4001,0,
            0x07000000,0x1000f2,2,0x100e46,0,0x100e46,1, // add r2, r0, r1
            0x07000038,0x1000f2,2,0x100e46,2,0x100e46,0, // mul r2, r2, r0
            0x0700004d,0x1000f2,4,0x1000f2,5,0x100e46,2, // sincos r4, r5, r2
            0x07000011,0x100012,3,source,reg,0x101e46,0, // dp4 r3.x
            0x08000011,0x100022,3,0x101e46,0,0x208e46,0,0, // dp4 r3.y
            0x07000000,0x1000f2,2,0x100e46,4,0x100e46,5,
            0x07000000,0x1020f2,0,0x100e46,2,0x100446,3,
        ];
        let dxbc = graphics_shader(
            0x10050,
            &inputs,
            &outputs,
            &[&TWO_TEXTURES[..15], &header, &tail].concat(),
        );
        let code = translate(&dxbc)?.msl;
        let (_, after) = code.split_once("t1.sample(").context("missing read")?;
        let (before, _) = after.split_once("sincos(").context("missing sincos")?;
        Ok(before.matches("dot(").count())
    };
    assert_eq!(emit(0x101e46, 0, 0x101046)?, 2);
    assert_eq!(emit(0x101e46, 0, 0x100046)?, 0);
    for reg in [0, 1, 2, 4, 5] {
        assert_eq!(emit(0x100e46, reg, 0x101046)?, 0);
    }
    Ok(())
}

#[test]
fn vertex_choices_keep_both_sincos_results_in_scope() -> Result<()> {
    let outputs = [SignatureElement {
        system_value: 1,
        ..field("SV_Position")
    }];
    let emit = |flag: &[u32], other: u32| -> Result<_> {
        #[rustfmt::skip]
        let mut body = vec![
            0x04000059,0x208e46,0,1, 0x0300005f,0x1010f2,0,
            0x04000067,0x1020f2,0,1, 0x02000068,5,
            0x0700004d,0x1000f2,0,0x1000f2,1,0x101e46,0, // sincos r0, r1, v0
            0x0700004d,0x1000f2,2,0x1000f2,3,0x100e46,0, // sincos r2, r3, r0
            0x07000000,0x1000f2,4,0x100e46,2,0x100e46,3,
            0x07000000,0x1000f2,4,0x100e46,4,0x100e46,1,
        ];
        let movc = 0x07000037 + ((flag.len() as u32) << 24);
        body.extend([movc, 0x1000f2, 4]);
        body.extend_from_slice(flag);
        body.extend([0x100e46, 4, 0x101e46, 0]);
        body.extend([0x07000000, 0x1020f2, 0, 0x100e46, 4, 0x100e46, other]);
        let dxbc = graphics_shader(0x10050, &[field("POSITION")], &outputs, &body);
        Ok(translate(&dxbc)?.msl)
    };
    let uniform = [0x20800a, 0, 0];
    let code = emit(&uniform, 4)?;
    let (_, active) = code.split_once("if (").context("missing vertex branch")?;
    assert_eq!(active.matches("sincos(").count(), 2);
    for shared in 0..4 {
        assert!(!emit(&uniform, shared)?.contains("if ("));
    }
    assert!(!emit(&[0x10100a, 0], 4)?.contains("if ("));
    Ok(())
}

#[test]
fn overlap_only_independent_reads_across_uniform_sampling_branches() -> Result<()> {
    let uniform = [0x0404001f, 0x20800a, 0, 0]; // if_nz b0[0].x
    let varying = [0x0304001f, 0x10100a, 0];
    let read = [
        0x0b000048, 0x1000f2, 0, 0x101046, 0, 0x107e46, 0, 0x106000, 0, 0x4001, 0, // sample_l
    ];
    let after = [
        0x01000012, 0x05000036, 0x1000f2, 0, 0x4001, 0, 0x01000015, // else r0 = 0
        0x07000038, 0x1000f2, 0, 0x100e46, 0, 0x101e46, 0, // consumer of the merge
    ];
    let end = [
        0x09000045, 0x1000f2, 1, 0x100046, 1, 0x107e46, 1, 0x106000,
        0, // r1 = sample(t1, r1.xy)
        0x07000000, 0x1020f2, 0, 0x100e46, 0, 0x100e46, 1,
    ];
    let emit = |test: &[u32], sample: &[u32], effect: &[u32], source| -> Result<bool> {
        let coords = [0x07000000, 0x100032, 1, source, 0, 0x101046, 0];
        let body = [TWO_TEXTURES, test, sample, effect, &after, &coords, &end].concat();
        let msl = translate(&pixel_shader(&body))?.msl;
        let (before, branch) = msl.split_once("if (").context("missing sample branch")?;
        assert!(branch.contains("t0.sample("));
        assert_eq!(msl.matches("t1.sample(").count(), 1);
        Ok(before.contains("t1.sample("))
    };
    assert!(emit(&uniform, &read, &[], 0x101046)?);
    assert!(!emit(&uniform, &read, &[], 0x100046)?); // merge-dependent coordinates
    assert!(!emit(&varying, &read, &[], 0x101046)?);
    let discard = [0x0304000d, 0x10101a, 0];
    assert!(!emit(&uniform, &read, &discard, 0x101046)?);
    let mut implicit = read[..9].to_vec();
    implicit[0] = 0x09000045;
    assert!(!emit(&uniform, &implicit, &[], 0x101046)?);
    Ok(())
}

const WEIGHTED_SAMPLES: &[u32] = &[
    0x0b000048, 0x1000f2, 0, 0x101046, 0, 0x107e46, 0, 0x106000, 0, 0x4001,
    0, // r0 = sample_l t0
    0x05000036, 0x1000f2, 2, 0x100e46, 0, // r2 = r0
    0x08000031, 0x100012, 2, 0x20800a, 0, 0, 0x4001, 0x3f800000, // weight < 1
    0x0304001f, 0x10000a, 2, // if_nz r2.x
    0x0b000048, 0x1000f2, 1, 0x101046, 0, 0x107e46, 1, 0x106000, 0, 0x4001, 0,
];
const WEIGHTED_MAD: [u32; 11] = [
    0x0a000032, 0x1000f2, 0, 0x20800a, 0, 0, 0x100e46, 0, 0x100e46, 1,
    0x01000015, // r0 = weight * r0 + r1, endif
];

#[test]
fn zero_weight_specialization_keeps_a_complete_fallback() -> Result<()> {
    let out = [0x05000036, 0x1020f2, 0, 0x100e46, 0];
    let emit = |blend: &[u32], extra: &[u32], output: &[u32]| -> Result<String> {
        let body = [TWO_TEXTURES, WEIGHTED_SAMPLES, extra, blend, output].concat();
        Ok(translate(&pixel_shader(&body))?.msl)
    };
    let mad = WEIGHTED_MAD;
    let code = emit(&mad, &[], &out)?;
    let (fast, rest) = code.split_once("#endif").context("missing fast path")?;
    assert!(fast.contains("__FAST_MATH__") && fast.contains("__FINITE_MATH_ONLY__"));
    assert!(fast.contains("as_type<uint>(b0[0].x) == 0u"));
    assert!(!fast.contains("t0.sample(") && fast.contains("t1.sample("));
    assert!(rest.contains("t0.sample(") && rest.contains("t1.sample("));
    let mut reversed = mad;
    reversed[3..8].rotate_right(2);
    assert!(emit(&reversed, &[], &out)?.contains("__FAST_MATH__"));
    for (index, value) in [(3, 0x208e46), (3, 0x20801a), (9, 0)] {
        let mut other = mad;
        other[index] = value; // per-lane weights, unrelated scalar or live addend
        assert!(!emit(&other, &[], &out)?.contains("__FAST_MATH__"));
    }
    let post = [0x07000000, 0x1020f2, 0, 0x100e46, 0, 0x10001a, 2]; // r0 + r2.y
    assert!(!emit(&mad, &[], &post)?.contains("__FAST_MATH__"));
    let discard = [0x0304000d, 0x10101a, 0];
    assert!(!emit(&mad, &discard, &out)?.contains("__FAST_MATH__"));
    let long = [0x07000000, 0x1000f2, 1, 0x100e46, 1, 0x101e46, 0].repeat(64);
    assert!(!emit(&mad, &long, &out)?.contains("__FAST_MATH__"));
    Ok(())
}

#[test]
fn cutout_samples_reach_every_uniform_exit_without_escaping_local_values() -> Result<()> {
    let extra = [
        0x04001858, 0x107000, 2, 0x5555, 0x04001858, 0x107000, 3, 0x5555,
    ];
    let early = [
        0x02000068, 7, 0x09000045, 0x1000f2, 3, 0x101046, 0, 0x107e46, 2, 0x106000,
        0, // sample t2
    ];
    let scale = [0x07000038, 0x1000f2, 3, 0x100e46, 3, 0x101e46, 0]; // r3 *= v0
    let offset = [0x07000000, 0x1000f2, 4, 0x100e46, 3, 0x101e46, 0]; // r4 = r3 + v0
    let late = [
        0x07000000, 0x100032, 6, 0x101046, 0, 0x101046, 0, 0x09000045, 0x1000f2, 5, 0x100046, 6,
        0x107e46, 3, 0x106000, 0, // sample t3
        0x07000000, 0x1000f2, 0, 0x100e46, 0, 0x100e46, 3,
    ];
    let end = [0x07000000, 0x1020f2, 0, 0x100e46, 0, 0x100e46, 5];
    let both = [0x07000000, 0x1000f2, 0, 0x100e46, 0, 0x100e46, 4];
    let shared = [0x07000000, 0x1000f2, 0, 0x100e46, 0, 0x10000a, 6];
    let emit = |depth, kill: &[u32], branch: &[u32], use_after: &[u32]| -> Result<String> {
        let body = [
            &TWO_TEXTURES[..15],
            &extra,
            &TWO_TEXTURES[15..21],
            &early,
            &scale.repeat(depth),
            &offset,
            kill,
            branch,
            &WEIGHTED_MAD,
            &late,
            use_after,
            &end,
        ]
        .concat();
        Ok(translate(&pixel_shader(&body))?.msl)
    };
    let kill = [0x0304000d, 0x10101a, 0];
    let msl = emit(6, &kill, WEIGHTED_SAMPLES, &both)?;
    for (code, op) in [
        (&msl, "!="),
        (
            &emit(6, &[0x0300000d, 0x10101a, 0], WEIGHTED_SAMPLES, &both)?,
            "==",
        ),
    ] {
        let (prefix, rest) = code
            .split_once(") discard_fragment();")
            .context("missing cutout")?;
        let test = prefix
            .rsplit_once("if (")
            .context("missing discard test")?
            .1;
        assert!(test.ends_with(&format!(" {op} 0u")));
        assert!(rest.trim_start().starts_with(&format!(
            "if (simd_all({test} || simd_is_helper_thread())) return out;"
        )));
        assert_eq!(code.matches("simd_all(").count(), 1);
    }
    let (fast, rest) = msl.split_once("#endif").context("missing fast path")?;
    let (yes, no) = rest
        .split_once("} else {")
        .context("missing original branch")?;
    for arm in [fast, yes, no] {
        assert_eq!(arm.matches("t2.sample(").count(), 1);
        assert_eq!(arm.matches("t3.sample(").count(), 1);
        assert!(arm.find("t2.sample(") < arm.find("t3.sample("));
    }
    let mut nested = WEIGHTED_SAMPLES.to_vec();
    let at = nested.len() - 8;
    nested[at..at + 2].copy_from_slice(&[0x100046, 3]); // r3 used inside the original branch
    for code in [
        emit(5, &kill, WEIGHTED_SAMPLES, &both)?, // cannot cover the code growth
        emit(6, &[], WEIGHTED_SAMPLES, &both)?,
        emit(6, &[0x0304000d, 0x10001a, 4], WEIGHTED_SAMPLES, &both)?,
        emit(6, &kill, &nested, &both)?,
        emit(6, &kill, WEIGHTED_SAMPLES, &[])?,
        emit(6, &kill, WEIGHTED_SAMPLES, &[both, shared].concat())?,
    ] {
        assert!(code.contains("__FAST_MATH__"));
        assert!(!code.contains("simd_all("));
        assert_eq!(code.matches("t2.sample(").count(), 1);
        assert_eq!(code.matches("t3.sample(").count(), 1);
    }
    Ok(())
}

#[test]
fn gradient_dependencies_survive_a_nested_join_but_cannot_cross_a_phi() -> Result<()> {
    let before = [
        0x0300005a, 0x106000, 0, // s0
        0x04001858, 0x107000, 0, 0x5555, // t0
        0x03001062, 0x1010f2, 0, 0x03000065, 0x1020f2, 0, 0x02000068, 1, 0x0304001f, 0x10100a,
        0, // if_nz v0.x
        0x07000000, 0x100032, 0, 0x101046, 0, 0x101046, 0, // r0.xy = v0.xy + v0.xy
        0x0304001f, 0x10101a, 0, // if_nz v0.y
    ];
    let sample = [
        0x09000045, 0x1000f2, 0, 0x100046, 0, 0x107e46, 0, 0x106000, 0,
    ];
    let dx = [0x0500007a, 0x1000f2, 0, 0x10000a, 0]; // deriv_rtx_coarse r0, r0.x
    let after = [
        0x01000012, 0x05000036, 0x1000f2, 0, 0x4001, 0, 0x01000015, 0x05000036, 0x1020f2, 0,
        0x100e46, 0,
    ];
    let overwrite = [0x05000036, 0x100012, 0, 0x4001, 0];
    for op in [&sample[..], &dx] {
        let emit = |nested: &[u32]| {
            translate(&pixel_shader(
                &[&before[..], nested, &[0x01000015], op, &after].concat(),
            ))
        };
        let code = emit(&[])?.msl;
        let (entry, branch) = code.split_once("if (").context("missing varying branch")?;
        assert!(entry.contains(" + "));
        if op == sample {
            assert!(entry.contains("dfdx(") && entry.contains("dfdy("));
            assert!(branch.contains(".sample(") && branch.contains("gradient2d("));
        } else {
            assert!(entry.contains("quad_shuffle(") && !branch.contains("quad_shuffle("));
        }
        let error = emit(&overwrite).err().context("hoisted a varying merge")?;
        assert!(format!("{error:#}").contains("gradient depends on unproven value"));
    }
    // Both results share an instruction ID. A dependency on either lane
    // prevents moving the pair, even though the derivative reads only x.
    let split = [0x0700004d, 0x100012, 0, 0x100022, 0, 0x100046, 0];
    let emit = |nested: &[u32]| {
        translate(&pixel_shader(
            &[&before[..], nested, &[0x01000015], &split, &dx, &after].concat(),
        ))
    };
    let code = emit(&[])?.msl;
    let (entry, _) = code.split_once("if (").context("missing varying branch")?;
    assert!(entry.contains("sin(") && entry.contains("cos(") && entry.contains("quad_shuffle("));
    let mut overwrite_y = overwrite;
    overwrite_y[1] = 0x100022;
    assert!(emit(&overwrite).is_err());
    assert!(emit(&overwrite_y).is_err());
    Ok(())
}

#[test]
fn gradient_placement_distinguishes_flat_and_interpolated_conditions() -> Result<()> {
    let emit = |decl| {
        translate(&pixel_shader(&[
            decl, 0x1010f2, 0, 0x03000065, 0x1020f2, 0, 0x0304001f, 0x10100a, 0, 0x0500007b,
            0x1020f2, 0, 0x10101a, 0, 0x01000012, 0x05000036, 0x1020f2, 0, 0x4001, 0, 0x01000015,
        ]))
    };
    for (decl, flat) in [(0x03000862, true), (0x03001062, false)] {
        let code = emit(decl)?.msl;
        let (entry, arm) = code.split_once("if (").context("missing varying branch")?;
        assert_eq!(arm.contains("dfdx("), flat);
        assert_eq!(entry.contains("dfdx("), !flat);
    }
    Ok(())
}

#[test]
fn sample_gradients_precede_multiple_divergent_exits() -> Result<()> {
    let exit = [
        0x0304001f, 0x10100a, 0, 0x05000036, 0x1020f2, 0, 0x4001, 0, 0x0100003e, 0x01000015,
    ];
    let mut other = exit;
    other[1] = 0x10101a;
    other[7] = 1f32.to_bits();
    let code = translate(&pixel_shader(
        &[
            &[
                0x0300005a, 0x106000, 0, 0x04001858, 0x107000, 0, 0x5555, 0x03001062, 0x1010f2, 0,
                0x03000065, 0x1020f2, 0, 0x02000068, 1,
            ][..],
            &exit,
            &other,
            &[
                0x07000038, 0x100032, 0, 0x101046, 0, 0x101046, 0, 0x09000045, 0x1020f2, 0,
                0x100046, 0, 0x107e46, 0, 0x106000, 0,
            ],
        ]
        .concat(),
    ))?
    .msl;
    let (entry, rest) = code
        .split_once("if (as_type")
        .context("missing varying branch")?;
    assert!(entry.contains("dfdx(") && entry.contains("dfdy("));
    assert!(rest.contains("gradient2d(") && rest.contains("float4(1.0f)"));
    Ok(())
}

#[test]
fn biased_samples_require_uniform_coordinates_layer_and_bias_definitions() -> Result<()> {
    let before = [
        0x0300005a, 0x106000, 0, 0x04004058, 0x107000, 0, 0x5555, 0x03001062, 0x1010f2, 0,
        0x03000065, 0x1020f2, 0, 0x02000068, 1, 0x0304001f, 0x10100a, 0, // if_nz v0.x
        0x07000000, 0x1000f2, 0, 0x101e46, 0, 0x101e46, 0, 0x0304001f, 0x10101a,
        0, // if_nz v0.y
    ];
    let after = [
        0x01000015, 0x0b00004a, 0x1000f2, 0, 0x100e46, 0, 0x107e46, 0, 0x106000, 0, 0x10003a, 0,
        0x01000012, 0x05000036, 0x1000f2, 0, 0x4001, 0, 0x01000015, 0x05000036, 0x1020f2, 0,
        0x100e46, 0,
    ];
    let emit = |nested: &[u32]| translate(&pixel_shader(&[&before[..], nested, &after].concat()));
    let code = emit(&[])?.msl;
    let (entry, branch) = code.split_once("if (").context("missing varying branch")?;
    assert!(entry.contains(" + ") && entry.contains(".sample(") && entry.contains("bias("));
    assert!(!branch.contains(".sample("));
    for lane in 0..4 {
        let overwrite = [0x05000036, 0x100002 | (16 << lane), 0, 0x4001, 0];
        let error = emit(&overwrite).err().context("hoisted a varying merge")?;
        assert!(format!("{error:#}").contains("gradient depends on unproven value"));
    }
    Ok(())
}

#[test]
fn uniform_choices_sink_only_exclusive_arithmetic() -> Result<()> {
    let mut body = [
        0x04000059, 0x208e46, 0, 1, // b0
        0x03001062, 0x1010f2, 0, 0x03000065, 0x1020f2, 0, 0x02000068, 1, 0x0500004b, 0x100012, 0,
        0x10100a, 0, // sqrt r0.x, v0.x
        0x0500004b, 0x100022, 0, 0x10101a, 0, // sqrt r0.y, v0.y
        0x0a002037, 0x100042, 0, 0x20800a, 0, 0, 0x10000a, 0, 0x10102a, 0, 0x0a002037, 0x100082, 0,
        0x20800a, 0, 0, 0x10001a, 0, 0x10103a, 0, 0x05000036, 0x1020f2, 0, 0x100ee6,
        0, // o0 = r0.zwzw
    ];
    let emit = |code: &[u32]| translate(&pixel_shader(code)).map(|s| s.msl);
    let yes = emit(&body)?;
    assert!(yes.contains("if (as_type<uint>(b0[0].x) != 0u)"));
    let (active, _) = yes.split_once("} else {").context("missing branch")?;
    assert_eq!(active.matches("sqrt(").count(), 2);
    // A varying condition must not introduce a divergent branch.
    let varying = [
        &body[..22],
        &[0x09002037, 0x100042, 0, 0x10100a, 0],
        &body[28..32],
        &[0x09002037, 0x100082, 0, 0x10100a, 0],
        &body[38..],
    ]
    .concat();
    assert!(!emit(&varying)?.contains("if ("));
    assert_eq!(yes.matches("fmin(").count(), 4);
    body[45] = 0x100e46; // both square roots also feed an output
    assert!(!emit(&body)?.contains("if ("));
    body[45] = 0x100ee6;
    body[35] = 0x20801a; // neighboring selects read different flags
    assert!(!emit(&body)?.contains("if ("));
    body[35] = 0x20800a;
    body[40] = 0x10001a; // both arms read the last square root
    assert!(!emit(&body)?.contains("if ("));
    body[40] = 0x10103a;
    body.swap(28, 30);
    body.swap(38, 40);
    let no = emit(&body)?;
    let (_, active) = no.split_once("} else {").context("missing else")?;
    assert_eq!(active.matches("sqrt(").count(), 2);
    Ok(())
}

#[test]
fn terminal_output_copies_keep_sampling_on_the_correct_arm() -> Result<()> {
    let entry = [
        0x0300005a, 0x106000, 0, // s0
        0x04001858, 0x107000, 0, 0x5555, // t0
        0x03001062, 0x1010f2, 0, 0x03000065, 0x1020f2, 0, 0x02000068, 1,
    ];
    let init = [0x05000036, 0x1000f2, 0, 0x4001, 0];
    let test = [0x0304001f, 0x10100a, 0];
    let sample = [
        0x09000045, 0x1000f2, 0, 0x101046, 0, 0x107e46, 0, 0x106000, 0,
    ];
    let end = [0x01000015, 0x05000036, 0x1020f2, 0, 0x100e46, 0];
    let emit = |body: &[&[u32]]| {
        translate(&pixel_shader(
            &[&entry[..], &body.concat(), &sample, &end].concat(),
        ))
    };
    assert!(emit(&[&test]).is_err()); // missing result on the other arm
    for (code, miss) in [
        (emit(&[&init, &test])?, "== 0u"),
        (emit(&[&test, &init, &[0x01000012]])?, "!= 0u"),
    ] {
        assert!(
            code.msl
                .contains(&format!("takeTail = !(as_type<uint>(in.v0.x) {miss});"))
        );
        let (_, body) = code
            .msl
            .split_once("if (quad_any(takeTail))")
            .context("missing vote")?;
        let (hit, miss) = body
            .split_once("if (!takeTail)")
            .context("missing miss case")?;
        assert!(hit.contains(".sample(") && !miss.contains(".sample("));
        assert!(miss.contains("float4(0.0f)"));
    }
    let table = [0x04000069, 0, 2, 1]; // dcl_indexableTemp x0[2], 1
    let write = [0x06000036, 0x203012, 0, 0, 0x4001, 7]; // x0[0].x = 7
    let code = emit(&[&table, &init, &test, &write])?;
    assert!(!code.msl.contains("quad_any(takeTail)"));
    assert!(code.msl.contains("x0[0u].x = 7u;"));
    Ok(())
}

#[test]
fn blend_guard_needs_a_finite_weight_normal_endpoint_and_exclusive_reads() -> Result<()> {
    let entry = [
        0x0300005a, 0x106000, 0, // s0
        0x04001858, 0x107000, 0, 0x5555, // t0
        0x03001062, 0x1010f2, 0, 0x03000065, 0x1020f2, 0, 0x02000068, 4, 0x05000036, 0x1000f2, 3,
        0x4001, 0, 0x01000030, // r3 = 0, loop
        0x09000045, 0x1000f2, 0, 0x101046, 0, 0x107e46, 0, 0x106000, 0, 0x09000045, 0x1000f2, 1,
        0x101016, 0, 0x107e46, 0, 0x106000, 0,
    ];
    let emit = |endpoint: f32, sat: u32, extra: &[u32]| {
        let ops = [
            0x07000038 | sat,
            0x100012,
            0,
            0x10000a,
            0,
            0x10000a,
            1, // r0.x = saturate(r0.x * r1.x)
            0x08000000,
            0x1000f2,
            2,
            0x80101e46,
            0x41,
            0,
            0x4001,
            endpoint.to_bits(), // end - v0
            0x09000032,
            0x1000f2,
            3,
            0x100006,
            0,
            0x100e46,
            2,
            0x101e46,
            0, // mad r3, r0.x, r2, v0
        ];
        let tail = [0x01000002, 0x01000016, 0x05000036, 0x1020f2, 0, 0x100e46, 3];
        translate(&pixel_shader(&[&entry[..], &ops, extra, &tail].concat())).map(|s| s.msl)
    };
    let sat = 1 << 13;
    let code = emit(0.25, sat, &[])?;
    let (before, after) = code
        .split_once("if (quad_any(any(")
        .context("missing blend guard")?;
    assert!(!before.contains(".sample("));
    assert_eq!(after.matches(".sample(").count(), 2);
    for value in [0., -0., f32::INFINITY, f32::NAN, f32::from_bits(1)] {
        assert!(!emit(value, sat, &[])?.contains("quad_any(any("));
    }
    assert!(!emit(0.25, 0, &[])?.contains("quad_any(any("));
    let shared = [0x05000036, 0x100082, 3, 0x10000a, 1]; // r3.w also reads r1.x
    assert!(!emit(0.25, sat, &shared)?.contains("quad_any(any("));
    Ok(())
}

#[test]
fn march_requires_a_shared_position_update_and_an_unobserved_counter() -> Result<()> {
    let head = [
        0x0300005a, 0x106000, 0, // s0
        0x04001858, 0x107000, 0, 0x5555, // t0
        0x03001062, 0x1010f2, 0, 0x03000065, 0x1020f2, 0, 0x02000068, 3, 0x0304001f, 0x10100a, 0,
        0x05000036, 0x1020f2, 0, 0x4001, 0, 0x01000012, 0x05000036, 0x1000f2, 0, 0x4001, 0,
        0x01000030, // zero position, counter and output
        0x07000020, 0x100012, 1, 0x10001a, 0, 0x4001, 8, 0x03040003, 0x10000a, 1, 0x07000000,
        0x100032, 2, 0x100006, 0, 0x101046, 0, 0x09000045, 0x1000f2, 1, 0x100046, 2, 0x107e46, 0,
        0x106000, 0, 0x07000000, 0x100012, 0, 0x10000a, 0, 0x10000a, 1, // advance r0.x
        0x0304001f, 0x10000a, 1, 0x09000045, 0x100042, 0, 0x100006, 0, 0x107e46, 0, 0x106000,
        0, // shade hit
    ];
    let emit = |hit: &[u32], output| {
        let tail = [
            0x01000002, 0x01000015, 0x0700001e, 0x100022, 0, 0x10001a, 0, 0x4001,
            1, // advance counter
            0x01000016, 0x05000036, 0x1020f2, 0, output, 0, 0x01000015,
        ];
        translate(&pixel_shader(&[&head[..], hit, &tail].concat())).map(|s| s.msl)
    };
    let msl = emit(&[], 0x100aa6)?;
    assert!(msl.contains("bool inRange;") && msl.contains("m0 = active"));
    assert!(msl.contains(" & !inRange);"));
    assert_eq!(msl.matches("if (quad_any(retire)) break;").count(), 2);
    // Both failed proofs must keep the original per-lane assignments.
    let changed = [0x05000036, 0x100012, 0, 0x4001, 7];
    for fallback in [emit(&changed, 0x100aa6)?, emit(&[], 0x100556)?] {
        assert!(!fallback.contains("bool inRange;"));
        assert!(fallback.contains("m1 = active"));
    }
    Ok(())
}

#[test]
fn first_loop_vote_must_dominate_every_implicit_sample() -> Result<()> {
    let entry = [
        0x0300005a, 0x106000, 0, // s0
        0x04001858, 0x107000, 0, 0x5555, // t0
        0x03001062, 0x1010f2, 0, 0x03000065, 0x1020f2, 0, 0x02000068, 1, 0x0304001f, 0x10100a,
        0, // if_nz v0.x
        0x05000036, 0x1020f2, 0, 0x4001, 0, 0x01000012, // o0 = 0, else
        0x05000036, 0x1000f2, 0, 0x4001, 0, // r0 = 0
    ];
    let sample = [
        0x09000045, 0x1000f2, 0, 0x101046, 0, 0x107e46, 0, 0x106000, 0,
    ];
    let emit = |before: &[u32], header: &[u32]| {
        let body = [
            &entry[..],
            before,
            &[0x01000030],
            header,
            &[0x03000003, 0x10101a, 0], // breakc_z v0.y
            &sample,
            &[0x01000002, 0x01000016], // break, endloop
            &[0x05000036, 0x1020f2, 0, 0x100e46, 0, 0x01000015],
        ]
        .concat();
        translate(&pixel_shader(&body)).map(|s| s.msl)
    };
    let guarded = emit(&[], &[])?;
    assert!(!guarded.contains("quad_any(takeTail)"));
    assert!(guarded.contains("if (!quad_any(active"));
    assert!(emit(&sample, &[])?.contains("quad_any(takeTail)"));
    assert!(emit(&[], &sample)?.contains("quad_any(takeTail)"));
    Ok(())
}

#[test]
fn bit_fields_mask_counts_and_stop_at_the_last_bit() -> Result<()> {
    let store = [0x060000a4, 0x11e0f2, 3, 0x20246, 0x100006, 0];
    let emit = |code: &[u32]| translate(&shader(&[DECL, code, &store].concat())).map(|s| s.msl);
    let mut field = [
        0x0a00008c, 0x100012, 0, 0x4001, 38, 0x4001, 62, 0x2001a, 0x4001, 3,
    ];
    assert!(emit(&field)?.contains("insert_bits(3u, tid.y, 30u, 2u)"));
    field[0] = 0x0800008a;
    assert!(emit(&field[..8])?.contains("extract_bits(tid.y, 30u, 2u)"));
    field[0] = 0x0800008b;
    assert!(emit(&field[..8])?.contains("extract_bits(as_type<int>(tid.y), 30u, 2u)"));
    field[4] = 32;
    assert!(!emit(&field[..8])?.contains("extract_bits("));
    let mut shift = [0x06000055, 0x100012, 0, 0x2001a, 0x4001, 63];
    assert!(emit(&shift)?.contains("tid.y >> 31u"));
    shift[4] = 0x2000a;
    shift[0] = 0x05000055;
    assert!(emit(&shift[..5])?.contains("tid.y >> (tid.x & 31u)"));
    Ok(())
}

#[test]
fn sincos_shares_range_reduction_only_for_matching_lanes() -> Result<()> {
    let mut decl = DECL.to_vec();
    decl[DECL.len() - 1] = 2; // dcl_temps 2
    let emit = |inst: &[u32]| translate(&shader(&[&decl[..], inst].concat()));
    let mut pair = [0x0700004d, 0x100032, 0, 0x100032, 1, 0x4001, 0x3f000000];
    let both = emit(&pair)?.msl;
    assert!(both.contains("float2 cos4;"));
    assert!(both.contains("float2 sin4 = sincos(float2(0.5f), cos4);"));
    pair[3] = 0x100042;
    let split = emit(&pair)?.msl;
    assert!(split.contains("float2 sin4 = sin(") && split.contains("float cos4 = cos("));
    let cos = emit(&[0x0600004d, 0xd000, 0x100012, 0, 0x4001, 0])?.msl;
    assert!(cos.contains("float cos4 = cos(") && !cos.contains("sincos("));
    Ok(())
}

#[test]
fn paired_integer_results_read_the_same_incoming_lanes() -> Result<()> {
    let mut decl = DECL.to_vec();
    decl[DECL.len() - 1] = 2;
    let mut body = [
        0x0800004e, 0x100012, 0, 0x100012, 1, 0x2000a, 0x4001, 0, // udiv r0.x, r1.x, tid.x, 0
        0x0a00008e, 0x100012, 0, 0x100012, 1, 0x2001a, 0x10000a, 0, 0x10000a, 1, // swapc
    ];
    let emit = |code: &[u32]| translate(&shader(&[&decl[..], code].concat()));
    let code = emit(&body)?.msl;
    assert_eq!(code.matches("uint(0xffffffffu), 0u == 0u").count(), 2);
    assert!(code.contains("select(quot4, rem4, tid.y != 0u)"));
    assert!(code.contains("select(rem4, quot4, tid.y != 0u)"));
    body[12] = 0;
    assert!(emit(&body).is_err());
    Ok(())
}

#[test]
fn paired_results_use_the_incoming_table_address() -> Result<()> {
    let table = [0x04000069, 0, 2, 2]; // dcl_indexableTemp x0[2], 2
    let index = [0x04000036, 0x100012, 0, 0x2000a]; // r0.x = tid.x
    let emit = |body: &[u32]| translate(&shader(&[DECL, &table, body].concat()));
    // Both results can write r0.x and x0[r0.x] in the same instruction.
    #[rustfmt::skip]
    let pairs: &[&[u32]] = &[
        &[0x0b00004e, 0x100012, 0, 0x4203012, 0, 0x10000a, 0, 0x4001, 7, 0x4001, 3], // udiv
        &[0x0c00008e, 0x100012, 0, 0x4203012, 0, 0x10000a, 0, 0x2000a, 0x4001, 7, 0x4001, 3], // swapc
        &[0x0900004d, 0x100012, 0, 0x4203012, 0, 0x10000a, 0, 0x4001, 0], // sincos
        &[0x0900004d, 0x100012, 0, 0x4203022, 0, 0x10000a, 0, 0x4001, 0], // split sin and cos
    ];
    for &pair in pairs {
        let msl = emit(&[&index, pair].concat())?.msl;
        assert!(msl.contains("if (tid.x < 2u) x0[tid.x]."), "{msl}");
    }
    // A sparse read returns the texel to x0[r0.x] and the residency flag to r0.x.
    let texture = [0x04001858, 0x107001, 5, 0x5555];
    let load = [
        0x0b0000df, 0x4203012, 0, 0x10000a, 0, 0x100012, 0, 0x4001, 0, 0x107e46, 5,
    ];
    let msl = emit(&[&texture[..], &index, &load].concat())?.msl;
    assert!(msl.contains("if (tid.x < 2u) x0[tid.x].x"));
    Ok(())
}

#[test]
fn first_result_address_is_live_across_the_preceding_join() -> Result<()> {
    #[rustfmt::skip]
    let body = [
        0x04000069, 0, 2, 1, // dcl_indexableTemp x0[2], 1
        0x0204001f, 0x2000a, // if_nz tid.x
        0x05000036, 0x100012, 0, 0x4001, 1, // r0.x = 1
        0x01000012, // else
        0x05000036, 0x100012, 0, 0x4001, 0, // r0.x = 0
        0x01000015, // endif
        0x0b00004e, 0x4203012, 0, 0x10000a, 0, 0x100012, 0, 0x4001, 7, 0x4001, 3, // udiv x0[r0.x], r0.x, 7, 3
    ];
    let msl = translate(&shader(&[DECL, &body].concat()))?.msl;
    assert!(msl.contains("= quot"));
    Ok(())
}

#[test]
fn masked_moves_read_old_lanes_and_preserve_float_bits() -> Result<()> {
    let code = shader(
        &[
            DECL,
            &[
                0x05000036, 0x100032, 0, 0x4001, 0x3f800000, // mov r0.xy, 1
                0x05000036, 0x100022, 0, 0x4001, 0x80000000, // mov r0.y, -0
                0x05000036, 0x100032, 0, 0x100016, 0, // mov r0.xy, r0.yxxx
                0x060000a4, 0x11e0f2, 3, 0x20246, 0x100446, 0, // store u3, tid, r0.xyxy
            ],
        ]
        .concat(),
    );
    let result = translate(&code)?;
    assert_eq!(result.threads, Some([8, 4, 1]));
    assert_eq!(result.bindings["u3"], 0);
    assert!(
        result.msl.contains("float4(-0.0f, 1.0f, -0.0f, 1.0f)"),
        "{}",
        result.msl
    );
    assert!(!result.msl.contains("const "));
    Ok(())
}

#[test]
fn rejects_truncation_oversized_counts_and_unsupported_instructions() {
    let mut code = shader(DECL);
    for end in 0..code.len() {
        assert!(translate(&code[..end]).is_err());
    }
    code[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(translate(&code).is_err());
    for tail in [
        &[0u32][..],
        &[0x010007ff],
        &[0x0400009b, 1, 1, 1],
        &[0x0300001f, 0x4001, 1],
        &[0x01000015],
        &[0x04000036, 0x100012, 0, 0x4001],
    ] {
        assert!(
            translate(&shader(&[DECL, tail].concat())).is_err(),
            "{tail:?}"
        );
    }
    assert!(translate(&shader(&[0x0400009b, 32, 32, 2])).is_err());
}

#[test]
fn rejects_undeclared_reads_and_branch_local_values() {
    let store = [0x060000a4, 0x11e0f2, 3, 0x20246, 0x100006, 0];
    assert!(translate(&shader(&[DECL, &store].concat())).is_err());
    let branch = [
        0x0304001f, 0x4001, 1, 0x05000036, 0x100012, 0, 0x4001, 0, 0x01000015,
    ];
    assert!(translate(&shader(&[DECL, &branch, &store].concat())).is_err());
}

#[test]
fn undefined_padding_can_be_copied_but_never_observed() -> Result<()> {
    let copy = [
        0x05000036, 0x100012, 0, 0x4001, 17, // mov r0.x, 17
        0x05000036, 0x100062, 0, 0x100106, 0, // mov r0.yz, r0.xxyx
    ];
    let mut store = [0x060000a4, 0x11e0f2, 3, 0x20246, 0x100556, 0];
    let valid = translate(&shader(&[DECL, &copy, &store].concat()))?;
    assert!(valid.msl.contains("as_type<float>(0x00000011u)"));
    store[4] = 0x100aa6;
    assert!(translate(&shader(&[DECL, &copy, &store].concat())).is_err());
    Ok(())
}

#[test]
fn complementary_predicates_define_both_paths() -> Result<()> {
    let init = [
        0x06000020, 0x100012, 0, 0x20006, 0x4001, 0, // ieq r0.x, tid.x, 0
        0x09000037, 0x100022, 0, 0x10000a, 0, 0x4001, 99, 0x10001a,
        0, // movc r0.y, r0.x, 99, r0.y
    ];
    let mut branch = [
        0x0500003b, 0x100012, 0, 0x10000a, 0, // not r0.x, r0.x
        0x0304001f, 0x10000a, 0, // if_nz r0.x
        0x05000036, 0x100022, 0, 0x4001, 7, 0x01000015,
    ];
    let store = [0x060000a4, 0x11e0f2, 3, 0x20246, 0x100556, 0];
    let valid = translate(&shader(&[DECL, &init, &branch, &store].concat()))?;
    assert!(valid.msl.contains("m0 = 7u;"));
    assert!(valid.msl.contains("m0 = 99u;"));
    // Bitwise not reverses an all-bits mask. Both 1 and ~1 are nonzero.
    let mut and = [0x07000001, 0x100012, 0, 0x10000a, 0, 0x4001, u32::MAX];
    let masked = |op: &[u32]| {
        translate(&shader(
            &[DECL, &init[..6], op, &init[6..], &branch, &store].concat(),
        ))
    };
    assert!(masked(&and)?.msl.contains("m0 = 99u;"));
    and[6] = 1;
    assert!(masked(&and).is_err());
    assert!(translate(&shader(&[DECL, &init, &store].concat())).is_err());
    branch[5] = 0x0300001f; // if_z overwrites only the already initialized path
    assert!(translate(&shader(&[DECL, &init, &branch, &store].concat())).is_err());
    Ok(())
}

#[test]
fn guarded_values_follow_copies_and_complementary_selects() -> Result<()> {
    let mut decl = DECL.to_vec();
    decl[DECL.len() - 1] = 2;
    let initial = [
        0x06000020, 0x100012, 0, 0x20006, 0x4001, 0, // ieq r0.x, tid.x, 0
        0x09000037, 0x100022, 0, 0x10000a, 0, 0x4001, 99, 0x10001a,
        0, // r0.y = r0.x ? 99 : undef
        0x05000036, 0x100042, 1, 0x10001a, 0, // r1.z = r0.y
        0x05000036, 0x100022, 0, 0x4001, 17, // overwrite original
    ];
    let store = [0x060000a4, 0x11e0f2, 3, 0x20246, 0x100aa6, 1]; // store r1.z
    let emit = |code: &[u32]| translate(&shader(&[&decl[..], &initial, code, &store].concat()));
    assert!(emit(&[]).is_err());
    let fill = [
        0x0300001f, 0x10000a, 0, // if_z r0.x
        0x05000036, 0x100042, 1, 0x4001, 7, 0x01000015,
    ];
    let msl = emit(&fill)?.msl;
    assert!(msl.contains("m0 = 7u;") && msl.contains("m0 = 99u;"));
    let mut select = [0x09000037, 0x100042, 1, 0x10000a, 0, 0x10002a, 1, 0x4001, 7];
    assert!(emit(&select)?.msl.contains("select(7u, 99u,"));
    select[3] = 0x10001a; // unrelated condition
    assert!(emit(&select).is_err());
    select[3] = 0x10000a;
    select[5..].rotate_left(2); // read the undefined lane on the wrong side
    assert!(emit(&select).is_err());
    Ok(())
}

#[test]
fn zero_flag_must_kill_the_undefined_lane_before_use() -> Result<()> {
    let mut branch = [
        0x0204001f, 0x2000a, // if_nz tid.x
        0x05000036, 0x100022, 0, 0x4001, 99, // mov r0.y, 99
        0x04000036, 0x100012, 0, 0x2001a, // mov r0.x, tid.y
        0x01000012, 0x05000036, 0x100012, 0, 0x4001, 0, // else mov r0.x, 0
        0x01000015, 0x0300001f, 0x10000a, 0, // if_z r0.x
        0x05000036, 0x100022, 0, 0x4001, 7, 0x01000015, 0x060000a4, 0x11e0f2, 3, 0x20246, 0x100556,
        0,
    ];
    let compile = |code: &[u32]| translate(&shader(&[DECL, code].concat()));
    let msl = compile(&branch)?.msl;
    assert!(msl.contains(" = 99u;") && msl.contains(" = 7u;"));
    branch[16] = 1;
    assert!(compile(&branch).is_err());
    branch[16] = 0;
    branch[18] = 0x0304001f; // if_nz no longer covers the undefined path
    branch[19] = 0x100006; // vkd3d encodes the scalar predicate as xxxx
    assert!(compile(&branch).is_err());
    let mut invert = [
        0x05000036, 0x100012, 0, 0x10000a, 0, 0x0500003b, 0x100012, 0, 0x10000a, 0,
    ];
    let test = |ops: &[u32]| compile(&[&branch[..18], ops, &branch[18..]].concat());
    test(&invert)?;
    invert[8] = 0x10001a; // different source, cannot use the proof
    assert!(test(&invert).is_err());
    invert[8] = 0x10000a;
    invert[5] = 0x05000036; // two identity moves
    assert!(test(&invert).is_err());
    Ok(())
}

#[test]
fn fuse_only_exact_upper_bounds_on_the_same_lanes() -> Result<()> {
    let mut body = [
        0x0800001c, 0x100032, 0, 0x4002, 0x7f800000, 0x7fc00000, 0,
        0, // ftou r0.xy, (+inf, NaN)
        0x07000054, 0x100032, 0, 0x100e46, 0, 0x4001, 2, // umin r0.xy, r0.xy, 2
        0x060000a4, 0x11e0f2, 3, 0x20246, 0x100446, 0,
    ];
    let compile = |code: &[u32]| translate(&shader(&[DECL, code].concat())).map(|s| s.msl);
    let fused = compile(&body)?;
    assert!(fused.contains("uint2(fmin(fmax(") && !fused.contains("4294967296.0f"));
    body[14] = (1 << 24) + 1;
    assert!(compile(&body)?.contains("4294967296.0f"));
    body[14] = 2;
    body[11] = 0x100016; // r0.yx
    assert!(compile(&body)?.contains("4294967296.0f"));
    Ok(())
}

#[test]
fn fold_masked_constants_only_for_the_same_bounded_index() -> Result<()> {
    let cb = [0x04000059, 0x208e46, 0, 1];
    let mut body = [
        0x0400001c, 0x100032, 0, 0x20046, // ftou r0.xy, tid.xy
        0x07000054, 0x100032, 0, 0x100e46, 0, 0x4001, 1, // umin r0.xy, r0.xy, 1
        0x07000020, 0x100042, 0, 0x10000a, 0, 0x4001, 0, // ieq r0.z, r0.x, 0
        0x07000020, 0x100082, 0, 0x10000a, 0, 0x4001, 1, // ieq r0.w, r0.x, 1
        0x08000001, 0x100042, 0, 0x10002a, 0, 0x20800a, 0, 0, // and r0.z, r0.z, b0[0].x
        0x08000001, 0x100082, 0, 0x10003a, 0, 0x20801a, 0, 0, // and r0.w, r0.w, b0[0].y
        0x0700003c, 0x100012, 0, 0x10002a, 0, 0x10003a, 0, // or r0.x, r0.z, r0.w
        0x060000a4, 0x11e0f2, 3, 0x20246, 0x100006, 0, // store r0.xxxx
    ];
    let emit = |body: &[u32]| translate(&shader(&[DECL, &cb, body].concat()));
    assert!(
        emit(&body)?
            .msl
            .contains("select(b0[0].x, b0[0].y, as_type<float>(tid.x) >= 1.0f)")
    );
    let mut root = [
        0x0400004b,
        0x100032,
        0,
        0x20016, // sqrt r0.xy, tid.yx
        0x07000038,
        0x100032,
        0,
        0x4001,
        7f32.to_bits(),
        0x100046,
        0, // mul r0.xy, 7, r0.xy
        0x0500001c,
        0x100032,
        0,
        0x100046,
        0, // ftou r0.xy, r0.xy
    ];
    let scaled = |prefix: &[u32]| emit(&[prefix, &body[4..]].concat()).map(|s| s.msl);
    // The nearest float to 1/49 still rounds below the first entry.
    let cutoff = f32::from_bits(0x3ca72f06);
    assert!(cutoff.next_down().sqrt() * 7.0 < 1.0 && cutoff.sqrt() * 7.0 >= 1.0);
    let simplified = scaled(&root)?;
    assert!(simplified.contains(&format!("as_type<float>(tid.y) >= {cutoff:?}f")));
    assert!(!simplified.contains("sqrt(") && !simplified.contains("fmin("));
    // A second use of the original index must keep the entire chain.
    let both = emit(
        &[
            &root[..],
            &body[4..],
            &[0x060000a4, 0x11e0f2, 3, 0x20246, 0x100556, 0],
        ]
        .concat(),
    )?
    .msl;
    assert!(both.contains("sqrt(") && both.contains("fmin(") && both.contains("select("));
    root[0] |= 1 << 13; // saturate the sqrt
    assert!(!scaled(&root)?.contains("as_type<float>(tid.y) >="));
    root[0] &= !(1 << 13);
    root[8] = (-7f32).to_bits();
    assert!(!scaled(&root)?.contains("as_type<float>(tid.y) >="));
    body[10] = 2; // The two masks no longer cover the whole domain.
    assert!(!emit(&body)?.msl.contains("select("));
    body[10] = 1;
    body[21] = 0x10001a; // r0.y may differ from r0.x
    assert!(!emit(&body)?.msl.contains("select("));
    Ok(())
}

#[test]
fn dead_arithmetic_keeps_indirect_addresses_and_side_effects() -> Result<()> {
    let cb = [0x04000059, 0x208e46, 0, 4];
    let body = [
        0x0600001e, 0x100012, 0, 0x2000a, 0x4001, 1, // iadd r0.x, tid.x, 1
        0x0700001e, 0x100022, 0, 0x10000a, 0, 0x4001, 17, // unused
        0x07000036, 0x100012, 0, 0x420800a, 0, 0x10000a, 0,          // mov r0.x, b0[r0.x].x
        0x010048be, // sync_uglobal_t
        0x060000a4, 0x11e0f2, 3, 0x20246, 0x100006, 0,
    ];
    let msl = translate(&shader(&[DECL, &cb, &body].concat()))?.msl;
    assert!(msl.contains("v5 = tid.x + 1u") && msl.contains("b0[v5]"));
    assert!(!msl.contains("17u") && msl.contains("threadgroup_barrier("));
    assert!(msl.contains("u3.write("));
    // Neither definition reaches an arithmetic consumer. Only the test
    // and the array slice of the conditional store keep them live.
    let slice = [
        0x0600001e, 0x100042, 0, 0x2002a, 0x4001, 3, 0x0600001e, 0x100082, 0, 0x2000a, 0x4001, 5,
        0x0304001f, 0x10003a, 0, 0x05000036, 0x100032, 0, 0x4001, 0, 0x070000a4, 0x11e0f2, 3,
        0x100e46, 0, 0x4001, 0, 0x01000015,
    ];
    let msl = translate(&shader(&[DECL, &slice].concat()))?.msl;
    assert!(msl.contains("tid.z + 3u") && msl.contains("tid.x + 5u"));
    assert!(msl.contains("if (v5 != 0u)") && msl.contains("uint2(0u), v4"));
    Ok(())
}

#[test]
fn refine_division_only_for_integer_inputs_and_a_uniform_unsigned_scale() -> Result<()> {
    let cb = [0x04000059, 0x208e46, 0, 1];
    let mut body = [
        0x0400002b, 0x100032, 0, 0x20046, // itof r0.xy, tid.xy
        0x06000056, 0x100042, 0, 0x208006, 0, 0, // utof r0.z, b0[0].x
        0x0700000e, 0x100032, 0, 0x100046, 0, 0x100aa6, 0, // div r0.xy, r0.xy, r0.zz
        0x060000a4, 0x11e0f2, 3, 0x20246, 0x100446, 0, // store r0.xyxy
    ];
    let emit = |body: &[u32]| translate(&shader(&[DECL, &cb, body].concat()));
    let dead = emit(&body[..17])?.msl;
    assert!(!dead.contains("refinedRatio") && !dead.contains("const float"));
    assert!(
        emit(&body)?
            .msl
            .contains("refinedRatio<true>(v5, float2(v6))")
    );
    // A nested else has a dead divide on the other arm. Keep the helper
    // declaration and the single live use inside the loop.
    let nested = emit(
        &[
            &[0x01000030, 0x0204001f, 0x2000a], // loop, if_nz tid.x
            &body[..17],
            &[0x05000036, 0x100032, 0, 0x4001, 0], // overwrite before the loop exit
            &[0x01000012],                         // else
            &body,
            &[0x01000015, 0x01000002, 0x01000016], // endif, break, endloop
        ]
        .concat(),
    )?
    .msl;
    assert!(nested.contains("inline T refinedRatio"));
    let (before, after) = nested.split_once("} else {").context("missing else")?;
    assert!(!before.contains("refinedRatio<true>"));
    assert_eq!(after.matches("refinedRatio<true>").count(), 1);
    body[15] = 0x100046; // two different, varying divisors
    assert!(!emit(&body)?.msl.contains("refinedRatio"));
    body[15] = 0x100aa6;
    body[4] = 0x0600002b; // signed denominator
    assert!(!emit(&body)?.msl.contains("refinedRatio"));
    body[4] = 0x06000056;
    body[0] = 0x04000036; // bitcast without conversion
    assert!(!emit(&body)?.msl.contains("refinedRatio"));
    Ok(())
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "exhaustive reciprocal check, run in release mode"
)]
fn corrected_reciprocals_require_a_strict_residual_bound() {
    // Scale d into [1, 2). Only the two neighbors of 1/d can pass the bound.
    const N: u64 = 1 << 23;
    for b in N..2 * N {
        let d = b as f32 / N as f32;
        let expected = ((4 * N * N + b) / (2 * b)) as f32 / (2 * N) as f32;
        for seed in [expected.next_down(), expected, expected.next_up()] {
            let error = (-seed).mul_add(d, 1.);
            if error.abs() < f32::EPSILON / 2. {
                assert_eq!(error.mul_add(seed, seed), expected, "{d} with seed {seed}");
            }
        }
    }
    let d = 2f32.next_down();
    let error = (-0.5f32).mul_add(d, 1.);
    assert_eq!(error, f32::EPSILON / 2.);
    assert_ne!(error.mul_add(0.5, 0.5), 1. / d);
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "exhaustive midpoint check, run in release mode"
)]
fn corrected_quotients_near_binary32_midpoints() {
    use std::num::Wrapping;
    // See shaders/RESULTS.md. Solve 2*s*a - k*b = delta near odd midpoints k/2.
    const N: i64 = 1 << 23;
    let mut checked = 0;
    for b in N..2 * N {
        let g = b.isolate_lowest_one();
        if g >= 8 {
            continue;
        }
        // Invert the odd factor of b modulo a power of two, doubling bits each step.
        let mut inv = Wrapping(1i64);
        for _ in 0..5 {
            inv *= Wrapping(2) - Wrapping(b / g) * inv;
        }
        for magnitude in (g..8).step_by((2 * g) as usize) {
            if magnitude * N >= 4 * b {
                continue;
            }
            for delta in [-magnitude, magnitude] {
                for s in [N, 2 * N] {
                    let period = 2 * s / g;
                    let k0 = (Wrapping(-delta / g) * inv).0 & (period - 1);
                    let first = 2 * N + (k0 - 2 * N).rem_euclid(period);
                    for k in (first..4 * N).step_by(period as usize) {
                        let a = (k * b + delta) / (2 * s);
                        if !(N..2 * N).contains(&a) || (a >= b) != (s == N) {
                            continue;
                        }
                        assert_eq!(2 * s * a - k * b, delta);
                        let nearest = (2 * s * a + b) / (2 * b);
                        let (x, d) = (a as f32, b as f32);
                        let r = 1.0 / d;
                        let q = x * r;
                        let y = (-q).mul_add(d, x).mul_add(r, q);
                        assert_eq!(y, nearest as f32 / s as f32, "{a}/{b}");
                        checked += 1;
                    }
                }
            }
        }
    }
    assert_eq!(checked, 30_735_434);
}

#[test]
fn scalarize_only_proven_table_loops_and_keep_exit_values() -> Result<()> {
    #[rustfmt::skip]
    let init = [
        0x04000069,0,4,4, 0x05000036,0x100012,0,0x4001,0,
        0x01000030, 0x07000021,0x100022,0,0x10000a,0,0x4001,4,
        0x03040003,0x10001a,0,
        0x07000036,0x4203012,0,0x10000a,0,0x10000a,0,
    ];
    let step = [0x0700001e, 0x100012, 0, 0x10000a, 0, 0x4001, 1, 0x01000016];
    let read = [0x06000036, 0x100042, 0, 0x20300a, 0, 3];
    let emit = |init: &[u32], body: &[u32], step: &[u32], read: &[u32]| {
        translate(&shader(&[DECL, init, body, step, read].concat()))
    };
    let code = emit(&init, &[], &step, &read)?.msl;
    assert!(!code.contains("x0[") && !code.contains("while ("));
    // Both changes disprove the trip count. A stale copy of the loop test
    // must not be used to promote an unrelated array index; fall back to a
    // mutable local array and preserve the original loop.
    let mut invalid = init;
    invalid[8] = 1;
    let unscalarized = emit(&invalid, &[], &step, &read)?.msl;
    assert!(unscalarized.contains("uint4 x0[4] = {};") && unscalarized.contains("while ("));
    let mut stride = step;
    stride[6] = 2;
    let strided = emit(&init, &[], &stride, &read)?.msl;
    assert!(strided.contains("uint4 x0[4] = {};") && strided.contains("while ("));
    let reset = emit(&init, &init[4..9], &step, &read)?.msl;
    assert!(reset.contains("uint4 x0[4] = {};") && reset.contains("while ("));
    let mut bad = read;
    bad[5] = 4;
    assert!(emit(&init, &[], &step, &bad).is_err());
    let mut alias = read;
    alias[2] = 1;
    assert!(emit(&init, &[], &step, &alias).is_err());
    Ok(())
}

#[test]
fn dynamic_load_checks_the_last_swizzled_field_in_both_buffer_layouts() -> Result<()> {
    let emit = |decl, view, stride| {
        translate(&shader(
            &[
                DECL,
                &[
                    decl,
                    view,
                    0,
                    stride,
                    0x070000a7,
                    0x100012,
                    0,
                    0x2000a,
                    0x2001a,
                    view | 0x26,
                    0,
                ],
            ]
            .concat(),
        ))
    };
    for (decl, view) in [(0x040000a2, 0x107000), (0x0400009e, 0x11e000)] {
        let msl = emit(decl, view, 16)?.msl;
        assert!(msl.contains("tid.y < 8u && (tid.y & 3u) == 0u"));
        assert!(msl.contains("tid.y / 4u + 2u]"));
        assert!(emit(decl, view, 8).is_err());
    }
    Ok(())
}

#[test]
fn pipeline_layout_keeps_resource_conventions_independent_of_stage() -> Result<()> {
    #[rustfmt::skip]
    let resources = [
        0x040000a2, 0x107000, 0, 12,  // structured t0
        0x0300005a, 0x106000, 5,      // s5
        0x05000079, 0x100012, 0, 0x107006, 0, // bufinfo t0
    ];
    let bytes = shader(&[DECL, &resources].concat());
    let layout = MetalLayout {
        stage: StageLayout::FixedKernel,
        textures: TextureSlots::FixedWrites,
        ..Default::default()
    };
    let result = translate_with_layout(&bytes, layout.clone())?.context("expected compute")?;
    assert_eq!(result.bindings["u3"], 3);
    assert_eq!(result.bindings["t0"], 14);
    assert_eq!(result.bindings["s5"], 5);
    assert!(result.msl.contains("sizes[14] / 12u"));
    let fragment = graphics_shader(0x50, &[], &[], &[]);
    assert!(translate_with_layout(&fragment, layout).is_err());
    let graphics = MetalLayout {
        stage: StageLayout::Graphics(layout::GraphicsLayout::default()),
        ..Default::default()
    };
    assert!(translate_with_layout(&bytes, graphics).is_err());
    let invalid = MetalLayout {
        stage: StageLayout::Graphics(layout::GraphicsLayout {
            relative_instance_if: Some("ENABLE\n#endif"),
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(translate_with_layout(&fragment, invalid).is_err());
    Ok(())
}

#[test]
fn named_graphics_reserves_sparse_writable_textures_before_reads() -> Result<()> {
    #[rustfmt::skip]
    let resources = [
        0x04001858, 0x107001, 0, 0x5555, // t0
        0x04001858, 0x107001, 2, 0x5555, // t2
        0x0400189c, 0x11e001, 0, 0x5555, // u0
        0x0400189c, 0x11e001, 3, 0x5555, // u3
    ];
    let fragment = graphics_shader(0x50, &[], &[], &resources);
    let shader =
        named_graphics(&fragment, GraphicsLayout::default())?.context("missing fragment")?;
    for (name, slot) in [("t0", 1), ("t2", 2), ("u0", 0), ("u3", 3)] {
        assert_eq!(shader.bindings[name], slot);
        assert!(shader.msl.contains(&format!(" {name} [[texture({slot})]]")));
    }
    let sparse = graphics_shader(0x50, &[], &[], &resources[12..]);
    let pinned =
        named_graphics(&sparse, GraphicsLayout::default())?.context("missing sparse fragment")?;
    assert_eq!(pinned.bindings["u3"], 3);
    assert_eq!(translate(&sparse)?.bindings["u3"], 0);
    Ok(())
}

#[test]
fn fixed_kernel_keeps_declared_counters_without_an_allocation() -> Result<()> {
    let emit = |token| {
        let bytes = shader(&[DECL, &[token, 0x11e000, 2, 16]].concat());
        fixed_kernel(&bytes)?.context("missing structured UAV")
    };
    let shader = emit(0x0480009e)?;
    assert_eq!(shader.bindings["u2"], 2);
    assert_eq!(shader.bindings.get("u2_counter"), Some(&0));
    assert!(shader.msl.contains("atomic_uint* u2_counter [[buffer(0)]]"));
    assert!(!emit(0x0400009e)?.bindings.contains_key("u2_counter"));
    Ok(())
}

#[test]
fn caller_checked_buffers_reserve_uavs_before_allocating_other_arguments() -> Result<()> {
    #[rustfmt::skip]
    let resources = [
        0x04000059, 0x208e46, 0, 1,           // cb0
        0x040000a2, 0x107000, 7, 12,          // t7
        0x0400009e, 0x11e000, 0, 336,         // u0
        0x0480009e, 0x11e000, 2, 4,           // u2 with a counter
        0x050000b2, 0x100012, 0, 0x11e000, 2, // imm_atomic_alloc r0.x, u2
        0x070000a7, 0x100022, 0, 0x2000a, 0x2001a, 0x107006, 7,
        0x070000a8, 0x11e012, 0, 0x2000a, 0x2001a, 0x10001a, 0,
    ];
    let bytes = shader(&[DECL, &resources].concat());
    let fixed = fixed_kernel(&bytes)?.context("no device buffers")?;
    assert_eq!(fixed.strides["t7"], 12);
    assert_eq!(fixed.strides["u0"], 336);
    // Both texture(0) and buffer(0) are valid here. Preserve the resource
    // class in memory and the existing register names in the probe protocol.
    let typed = fixed.bindings.typed().collect::<BTreeMap<_, _>>();
    assert_eq!(typed[&Resource::WritableBuffer(0)], 0);
    assert_eq!(typed[&Resource::WritableTexture(3)], 0);
    assert_eq!(typed[&Resource::Buffer(7)], 3);
    assert_eq!(typed[&Resource::Counter(2)], 4);
    assert_eq!(
        serde_json::to_value(&fixed.bindings)?,
        serde_json::json!({"u0":0,"b0":1,"u2":2,"t7":3,"u2_counter":4,"u3":0})
    );
    for (i, name) in ["u0", "b0", "u2", "t7", "u2_counter"].iter().enumerate() {
        assert_eq!(fixed.bindings[*name], i as u32);
    }
    assert!(!fixed.bindings.contains_key("sizes") && !fixed.msl.contains("sizes["));
    assert!(fixed.msl.contains("tid.x < 134217728u"));
    assert!(fixed.msl.contains(&format!("tid.x < {}u", u32::MAX / 336)));
    assert!(fixed.msl.contains("tid.y < 336u && (tid.y & 3u) == 0u"));
    let standalone = translate(&bytes)?;
    assert_eq!(standalone.bindings["sizes"], 29);
    assert!(standalone.msl.contains("sizes[15] / 336u"));
    Ok(())
}

#[test]
fn caller_checked_buffer_does_not_substitute_an_index_limit_for_a_buffer_length() -> Result<()> {
    let code = [
        0x040000a2, 0x107000, 7, 12, 0x05000079, 0x100012, 0, 0x107006, 7,
    ];
    let bytes = shader(&[DECL, &code].concat());
    assert!(translate(&bytes)?.msl.contains("sizes[14] / 12u"));
    let error = fixed_kernel(&bytes)
        .err()
        .context("missing query diagnostic")?;
    assert!(error.root_cause().to_string().contains("view length"));
    Ok(())
}

#[test]
fn large_buffer_sets_share_free_slots_with_counters_and_respect_fixed_bindings() -> Result<()> {
    let make = |count, uav| {
        let mut code = DECL.to_vec();
        for n in 0..count {
            code.extend([0x040000a2, 0x107000, n, 4]);
        }
        code.extend([0x0480009e, 0x11e000, uav, 16]);
        code.extend([0x04000059, 0x208e46, 0, 1]); // b0 declared last
        shader(&code)
    };
    let shader = translate(&make(26, 63))?;
    for (name, slot) in [
        ("b0", 0),
        ("t14", 28),
        ("t15", 1),
        ("u63", 12),
        ("u63_counter", 13),
        ("sizes", 29),
    ] {
        assert_eq!(shader.bindings[name], slot);
    }
    assert!(shader.buffer_arguments.is_empty());
    // The counter pushes this kernel past the direct limit. Bind all views
    // indirectly and keep b0 and the length table in their original slots.
    let large = translate(&make(27, 63))?;
    assert_eq!(large.bindings["b0"], 0);
    assert_eq!(large.bindings["views"], 14);
    assert_eq!(large.bindings["sizes"], 29);
    assert!(!large.bindings.contains_key("t0"));
    assert_eq!(large.buffer_arguments["t0"], 0);
    assert_eq!(large.buffer_arguments["u63"], 27);
    assert_eq!(large.buffer_arguments["u63_counter"], 28);
    assert!(
        large
            .msl
            .contains("device atomic_uint* u63_counter [[id(28)]]")
    );
    assert!(translate(&make(27, 64)).is_err());
    assert!(fixed_kernel(&make(0, 30)).is_err());
    let fixed = fixed_kernel(&make(0, 29))?.context("missing pinned UAV")?;
    assert_eq!(fixed.bindings["u29"], 29);
    Ok(())
}

#[test]
fn structured_counters_get_distinct_bindings_and_require_a_scalar_result() -> Result<()> {
    let emit = |decl, dst| {
        translate(&shader(
            &[
                DECL,
                &[
                    decl, 0x11e000, 1, 16, 0x0400009e, 0x11e000, 4, 4, 0x050000b2, dst, 0,
                    0x11e000, 1, 0x050000b3, 0x100022, 0, 0x11e000, 4,
                ],
            ]
            .concat(),
        ))
    };
    let result = emit(0x0480009e, 0x100012)?;
    for (slot, key) in ["u1", "u4", "u1_counter", "u4_counter"]
        .into_iter()
        .enumerate()
    {
        assert_eq!(result.bindings[key], slot as u32 + 14);
    }
    assert!(
        result
            .msl
            .contains("atomic_fetch_add_explicit(u1_counter, 1u, memory_order_relaxed);")
    );
    assert!(
        result
            .msl
            .contains("atomic_fetch_sub_explicit(u4_counter, 1u, memory_order_relaxed) - 1u;")
    );
    assert!(emit(0x0400009e, 0x100032).is_err());
    assert!(emit(0x040000a2, 0x100012).is_err());
    let raw = [
        0x0300009d, 0x11e000, 0, 0x050000b2, 0x100012, 0, 0x11e000, 0,
    ];
    assert!(translate(&shader(&[DECL, &raw].concat())).is_err());
    Ok(())
}

#[test]
fn structured_reads_share_a_checked_record_only_in_scope() -> Result<()> {
    let resource = [0x040000a2, 0x107000, 0, 12]; // structured t0, stride 12
    let load = |slot, offset| {
        [
            0x080000a7, 0x100012, 0, 0x2000a, 0x4001, offset, 0x107006, slot,
        ]
    };
    let emit = |body: &[u32]| translate(&shader(&[DECL, &resource, body].concat()));
    let pair = [load(0, 0), load(0, 8)].concat();
    let same = emit(&pair)?.msl;
    assert_eq!(same.matches("t0[tid.x]").count(), 1);
    assert!(same.contains("sizes[14] / 12u") && same.contains("array<uint, 3>{}"));
    let second = [0x040000a2, 0x107000, 1, 12];
    let separate = emit(&[&second[..], &load(0, 0), &load(1, 0), &load(0, 8)].concat())?.msl;
    for view in ["t0[tid.x]", "t1[tid.x]"] {
        assert_eq!(separate.matches(view).count(), 1);
    }
    let branch = [&[0x0304001f, 0x4001, 1][..], &pair, &[0x01000015], &pair].concat();
    assert_eq!(emit(&branch)?.msl.matches("t0[tid.x]").count(), 2);
    let dominating = [&pair[..], &branch].concat();
    assert_eq!(emit(&dominating)?.msl.matches("t0[tid.x]").count(), 1);
    let sibling = [
        &branch[..3],
        &pair,
        &[0x01000012],
        &pair,
        &[0x01000015],
        &pair,
    ]
    .concat();
    assert_eq!(emit(&sibling)?.msl.matches("t0[tid.x]").count(), 3);
    assert!(emit(&[load(0, 0), load(0, 12)].concat()).is_err());
    Ok(())
}

#[test]
fn only_raster_ordered_fragment_views_share_an_order_group() -> Result<()> {
    #[rustfmt::skip]
    let ps = |flags: u32| graphics_shader(0x50, &[], &[], &[
        0x0400189c | (flags << 16), 0x11e001, 1, 0x5555,
        0x0400189c, 0x11e001, 2, 0x5555,
        0x0302009d, 0x11e000, 3,
        0x0402009e, 0x11e000, 4, 16,
    ]);
    let code = translate(&ps(2))?.msl;
    for (name, space) in [
        ("u1", "texture(0)"),
        ("u3", "buffer(14)"),
        ("u4", "buffer(15)"),
    ] {
        assert!(code.contains(&format!("{name} [[{space}, raster_order_group(0)]]")));
    }
    assert!(code.contains("u2 [[texture(1)]]"));
    for flags in [1, 3, 0x80] {
        assert!(translate(&ps(flags)).is_err());
    }
    let mut compute = DECL.to_vec();
    compute[4] |= 2 << 16;
    assert!(translate(&shader(&compute)).is_err());
    // A runtime exit cannot be expanded into individually ordered writes.
    #[rustfmt::skip]
    let looped = graphics_shader(0x50, &[], &[], &[
        0x04000059, 0x208e46, 0, 1,
        0x0402189c, 0x11e001, 0, 0x5555,
        0x01000030,
        0x04040003, 0x20800a, 0, 0,
        0x070000a4, 0x11e0f2, 0, 0x4001, 0, 0x4001, 1,
        0x01000016,
    ]);
    assert!(
        translate(&looped)
            .err()
            .context("unbounded ordered loop accepted")?
            .to_string()
            .contains("raster-ordered")
    );
    Ok(())
}

#[test]
fn textures_and_buffers_obey_the_same_register_limits() -> Result<()> {
    for (mut decl, limit) in [
        (vec![0x04001858, 0x107001, 0, 0x5555], 128), // texture2d
        (vec![0x030000a1, 0x107000, 0], 128),         // raw buffer
        (vec![0x0400189c, 0x11e001, 0, 0x5555], 64),  // writable texture2d
        (vec![0x0300009d, 0x11e000, 0], 64),          // writable raw buffer
    ] {
        decl[2] = limit - 1;
        translate(&shader(&[DECL, &decl].concat()))?;
        decl[2] = limit;
        assert!(translate(&shader(&[DECL, &decl].concat())).is_err());
    }
    Ok(())
}

#[test]
fn typed_views_preserve_metal_slots_and_reject_overlaps() -> Result<()> {
    let textures = [
        0x04002858, 0x107001, 2, 0x5555, 0x04002858, 0x107001, 10, 0x5555, 0x04002858, 0x107001, 3,
        0x5555,
    ];
    let shader_for = |extra: &[u32]| translate(&shader(&[DECL, &textures, extra].concat()));
    let output = shader_for(&[])?;
    for (name, slot) in [("u3", 0), ("t10", 1), ("t2", 2), ("t3", 3)] {
        assert_eq!(output.bindings[name], slot);
        assert!(output.msl.contains(&format!(" {name} [[texture({slot})]]")));
    }
    assert!(shader_for(&[0x040000a2, 0x107000, 10, 12]).is_err());
    Ok(())
}

#[test]
fn volume_tiling_requires_independent_dispatch_ids() -> Result<()> {
    let mut decl = DECL.to_vec();
    decl[1..4].fill(4);
    decl[4] = 0x0400289c; // texture3d u3
    decl.extend([0x04002858, 0x107001, 5, 0x5555]); // texture3d t5
    let body = [
        0x0700002d, 0x1000f2, 0, 0x4001, 0, 0x107e46, 5, // ld r0, 0, t5
        0x060000a4, 0x11e0f2, 3, 0x20246, 0x100e46, 0, // store u3, tid, r0
    ];
    let emit = |extra: &[u32]| translate(&shader(&[&decl[..], extra, &body].concat()));
    assert!(emit(&[])?.msl.contains("threads_per_grid"));
    for input in [0x21072, 0x22072, 0x24012] {
        assert!(!emit(&[0x0200005f, input])?.msl.contains("threads_per_grid"));
    }
    let read_write = [0x070000a3, 0x1000f2, 0, 0x4001, 0, 0x11ee46, 3];
    assert!(!emit(&read_write)?.msl.contains("threads_per_grid"));
    let buffer = [0x040000a2, 0x107000, 0, 12];
    assert!(!emit(&buffer)?.msl.contains("threads_per_grid"));
    Ok(())
}

#[test]
fn pointwise_volume_layout_keeps_the_logical_dispatch_contract() -> Result<()> {
    let mut decl = DECL.to_vec();
    decl[1..4].fill(4);
    decl[4] = 0x0400289c;
    decl.extend([0x04002858, 0x107001, 5, 0x5555]);
    let body = [
        0x04000036, 0x100072, 0, 0x20246, // mov r0.xyz, tid
        0x05000036, 0x100082, 0, 0x4001, 0, // mip 0
        0x0700002d, 0x1000f2, 0, 0x100e46, 0, 0x107e46, 5, 0x060000a4, 0x11e0f2, 3, 0x20246,
        0x100e46, 0,
    ];
    let emit = |extra: &[u32], body: &[u32]| translate(&shader(&[&decl[..], extra, body].concat()));
    let output = emit(&[], &body)?;
    assert_eq!(output.threads, Some([4; 3]));
    assert_eq!(output.metal_threads, Some([8, 4, 1]));
    let fixed =
        fixed_kernel(&shader(&[&decl[..], &body].concat()))?.context("missing volume kernel")?;
    assert_eq!(fixed.threads, Some([4; 3]));
    assert_eq!(fixed.metal_threads, None);
    assert!(!fixed.msl.contains("threads_per_grid"));
    assert_eq!((fixed.bindings["u3"], fixed.bindings["t5"]), (0, 1));
    assert!(!output.msl.contains("threads_per_grid"));
    let guarded =
        |op, branch: &[u32]| emit(&[op, 0x2000a], &[branch, &[0x01000015]].concat()).map(|s| s.msl);
    for (op, test) in [(0x0204001f, "tid.x != 0u"), (0x0200001f, "tid.x == 0u")] {
        let msl = guarded(op, &body)?;
        assert!(msl.contains(&format!("{test} ? tid.x : 0xffffffffu")));
        assert!(!msl.contains("if ("));
    }
    let mut two_writes = body.to_vec();
    two_writes.extend(&body[16..]);
    assert!(guarded(0x0204001f, &two_writes)?.contains("if ("));
    let mut mip = body;
    mip[8] = 1;
    assert!(guarded(0x0204001f, &mip)?.contains("if ("));
    let uniform = emit(
        &[0x0304001f, 0x4001, 0],
        &[&body[..], &[0x01000015]].concat(),
    )?;
    assert!(uniform.msl.contains("if ("));
    for input in [0x21072, 0x22072, 0x24012] {
        assert_eq!(emit(&[0x0200005f, input], &body)?.metal_threads, None);
    }
    for sync in [
        &[0x010048be][..],
        &[0x0304001f, 0x4001, 1, 0x010048be, 0x01000015], // if_nz 1, sync, endif
    ] {
        let synchronized = emit(sync, &body)?;
        assert_eq!(synchronized.metal_threads, None);
        assert!(synchronized.msl.contains("threadgroup_barrier"));
        assert!(!synchronized.msl.contains("threads_per_grid"));
    }
    for index in [3, 19] {
        let mut swizzled = body;
        swizzled[index] = 0x20216; // tid.yxz
        assert_eq!(emit(&[], &swizzled)?.metal_threads, None);
        assert!(guarded(0x0204001f, &swizzled)?.contains("if (tid.x"));
    }
    Ok(())
}

#[test]
fn regroup_only_independent_texture_threads_with_a_divergent_mask() -> Result<()> {
    let mut decl = DECL.to_vec();
    decl[2] = 8;
    decl.extend([0x0200005f, 0x24012, 0x04001858, 0x107001, 5, 0x5555]);
    let compile = |mask, other: &[u32]| {
        let body = [
            0x06000001, 0x100012, 0, 0x2400a, 0x4001, mask, // and r0.x, gi, mask
            0x0300001f, 0x10000a, 0, // if_z r0.x
            0x0700002d, 0x1000f2, 0, 0x4001, 0, 0x107e46, 5, 0x060000a4, 0x11e0f2, 3, 0x20246,
            0x100e46, 0, 0x01000015,
        ];
        translate(&shader(&[&decl[..], other, &body].concat())).map(|s| s.msl)
    };
    let packed = compile(9, &[])?;
    assert!(packed.contains("threads_per_threadgroup") && packed.contains("gi ^= swapBits"));
    assert!(packed.contains("tid.xy = (tid.xy & ~7u)"));
    for mask in [0, 8, 33] {
        assert!(!compile(mask, &[])?.contains("swapBits"));
    }
    let local = [0x0200005f, 0x22072];
    let buffer = [0x040000a2, 0x107000, 0, 12];
    assert!(!compile(9, &local)?.contains("swapBits"));
    assert!(!compile(9, &buffer)?.contains("swapBits"));
    assert!(!compile(9, &[0x010048be])?.contains("swapBits"));
    Ok(())
}

#[test]
fn texture_loads_preserve_native_format_defaults() -> Result<()> {
    let mut body = [
        0x04001858, 0x107001, 5, 0x5555, // dcl_resource_texture2d t5
        0x0700002d, 0x100012, 0, 0x4001, 0, 0x107006, 5,
    ];
    let red = translate(&shader(&[DECL, &body].concat()))?;
    assert!(red.msl.contains("t5.read(") && !red.msl.contains("t5.get_width"));
    body[9] = 0x107ff6;
    let alpha = translate(&shader(&[DECL, &body].concat()))?;
    assert!(alpha.msl.contains("t5.read(") && !alpha.msl.contains("get_width"));
    assert!(!alpha.msl.contains(".w = ") && !alpha.msl.contains("get_num_mip_levels"));
    Ok(())
}

#[test]
fn residency_uses_the_same_access_as_the_texel_and_requires_a_status() -> Result<()> {
    let mut decl = DECL.to_vec();
    decl[DECL.len() - 1] = 2;
    let mut body = [
        0x04001858, 0x107001, 5, 0x5555, // dcl_resource_texture2d t5
        0x090000df, 0x1000f2, 0, 0x100012, 1, 0x4001, 0, 0x107e46, 5, // ld feedback
        0x050000ea, 0x100022, 1, 0x10000a, 1, // check_access_fully_mapped r1.y, r1.x
    ];
    let emit = |code: &[u32]| translate(&shader(&[&decl[..], code].concat()));
    let msl = emit(&body)?.msl;
    assert_eq!(msl.matches(".sparse_read(").count(), 1);
    assert!(msl.contains("access5.value()") && msl.contains("access5.resident()"));
    body[17] = 0; // the color is not a status
    assert!(emit(&body).is_err());
    body[8] = 0; // the two results may not alias
    assert!(emit(&body[..13]).is_err());
    Ok(())
}

#[test]
fn conditional_move_can_initialize_part_of_a_vector() -> Result<()> {
    let code = [
        0x05000036, 0x100042, 0, 0x4001, 5, // mov r0.z, 5
        0x06000020, 0x100012, 0, 0x20006, 0x4001, 0, // ieq r0.x, tid.x, 0
        0x09000037, 0x100062, 0, 0x10000a, 0, 0x4001, 99, 0x100e46,
        0, // movc r0.yz, r0.x, 99, r0
        0x0300001f, 0x10000a, 0, // if_z r0.x
        0x05000036, 0x100022, 0, 0x4001, 7, 0x01000015, 0x060000a4, 0x11e0f2, 3, 0x20246, 0x100996,
        0, // store u3, tid, r0.yzyz
    ];
    let output = translate(&shader(&[DECL, &code].concat()))?;
    assert!(output.msl.contains("select(5u, 99u,"));
    assert!(output.msl.contains("m0 = 7u;") && output.msl.contains("m0 = 99u;"));
    Ok(())
}

#[test]
fn narrow_color_outputs_keep_their_attachment_width() -> Result<()> {
    for (mask, ty) in [(1, "float"), (3, "float2")] {
        let target = SignatureElement {
            mask,
            rw_mask: 15 ^ mask,
            ..field("SV_Target")
        };
        let dst = 0x102002 | (u32::from(mask) << 4);
        let body = [0x03000065, dst, 0, 0x05000036, dst, 0, 0x4001, 0];
        let shader = translate(&graphics_shader(0x50, &[], &[target], &body))?;
        assert_eq!(shader.targets, [(ty, 0)]);
        assert!(shader.msl.contains(&format!("    {ty} o0 [[color(0)]]")));
        assert!(shader.msl.contains("out.o0 = "));
    }
    Ok(())
}

#[test]
fn typed_color_must_be_written_on_each_exit() -> Result<()> {
    let outputs = [SignatureElement {
        component_type: 1,
        ..field("SV_Target")
    }];
    let pixel = |version, other: &[u32]| {
        let body = [
            &[0x03000065, 0x1020f2, 0, 0x0304001f, 0x4001, 1][..],
            &[0x05000036, 0x1020f2, 0, 0x4001, 8],
            other,
            &[0x01000015],
        ]
        .concat();
        graphics_shader(version, &[], &outputs, &body)
    };
    let otherwise = [0x01000012, 0x05000036, 0x1020f2, 0, 0x4001, 9];
    for version in [0x40, 0x41, 0x50] {
        let output = translate(&pixel(version, &otherwise))?;
        assert_eq!(output.targets, [("uint4", 0)]);
        assert!(output.msl.contains("out.o0 = uint4(9u)"));
        assert!(translate(&pixel(version, &[])).is_err());
        assert!(translate(&pixel(version, &[0x01000012, 0x0100003e])).is_err());
    }
    assert!(translate(&pixel(0x51, &otherwise)).is_err());
    Ok(())
}

#[test]
fn depth_and_coverage_require_independent_writes_on_each_exit() -> Result<()> {
    let output = |name, component_type| SignatureElement {
        component_type,
        register: u32::MAX,
        mask: 1,
        rw_mask: 14,
        ..field(name)
    };
    let outputs = [output("SV_Coverage", 1), output("SV_Depth", 3)];
    let pixel = |body: &[u32]| graphics_shader(0x50, &[], &outputs, body);
    let declare = &[0x02000065, 0xf000, 0x02000065, 0xc001][..];
    let coverage = &[0x04000036, 0xf001, 0x4001, 5][..];
    let depth = &[0x04000036, 0xc001, 0x4001, 0][..];
    let msl = translate(&pixel(&[declare, coverage, depth].concat()))?.msl;
    assert!(msl.contains("out.coverage = 5u") && msl.contains("out.depth = "));
    let early = &[0x0100206a][..];
    assert!(translate(&pixel(&[early, declare, coverage, depth].concat())).is_err());
    assert!(translate(&shader(&[early, DECL].concat())).is_err());
    let empty = graphics_shader(0x50, &[], &[], early);
    assert!(
        translate(&empty)?
            .msl
            .contains("[[early_fragment_tests]] fragment void")
    );
    for (first, last) in [(coverage, depth), (depth, coverage)] {
        let branch = &[0x0304001f, 0x4001, 1][..];
        let incomplete = [declare, first, branch, last, &[0x01000015]].concat();
        assert!(translate(&pixel(&incomplete)).is_err());
        assert!(
            translate(&pixel(
                &[declare, first, &[0x0304003f, 0x4001, 1], last].concat()
            ))
            .is_err()
        );
    }
    assert!(translate(&pixel(&[&declare[2..], coverage, depth].concat())).is_err());
    for (name, reg, attr) in [
        ("SV_DepthGreaterEqual", 0x26001, "greater"),
        ("SV_DepthLessEqual", 0x27001, "less"),
    ] {
        let render = |declaration, write, duplicate| {
            let mut fields = vec![output(name, 3)];
            if duplicate {
                fields.push(output("SV_Depth", 3));
            }
            let body = [0x02000065, declaration, 0x04000036, write, 0x4001, 0];
            translate(&graphics_shader(0x50, &[], &fields, &body))
        };
        assert!(
            render(reg, reg, false)?
                .msl
                .contains(&format!("[[depth({attr})]]"))
        );
        assert!(render(0xc001, reg, false).is_err());
        assert!(render(reg, reg ^ 0x1000, false).is_err());
        assert!(render(reg, reg, true).is_err());
    }
    Ok(())
}

#[test]
fn sample_positions_distinguish_texture_patterns_from_the_rasterizer() -> Result<()> {
    let query = |decl: &[u32], source: &[u32], pad: &[u32]| {
        let len = (source.len() + 5 + pad.len()) as u32;
        let args = [&[len << 24 | 0x6e, 0x1000f2, 0], source, &[0x4001, 2], pad].concat();
        translate(&shader(&[DECL, decl, &args].concat()))
    };
    let ms = [0x04004858, 0x107000, 5, 0x5555]; // Texture2DMSArray t5
    let source = [0x107e46, 5];
    let result = query(&ms, &source, &[])?;
    assert_eq!(result.bindings["t5_positions"], 14);
    assert!(result.msl.contains("2u < t5.get_num_samples()"));
    assert!(result.msl.contains("t5_positions[2u] - 0.5f"));
    assert!(query(&ms, &source, &[0x1000]).is_err());
    assert!(query(&[0x04001858, 0x107000, 5, 0x5555], &source, &[]).is_err());
    assert!(query(&[], &[0xe046], &[]).is_err()); // no rasterizer in a kernel
    let pixel = pixel_shader(&[
        0x03000065, 0x1020f2, 0, 0x0600006e, 0x1020f2, 0, 0xee46, 0x4001, 1,
    ]);
    let ps = translate(&pixel)?;
    assert!(
        ps.msl
            .contains("1u < get_num_samples() ? float4(get_sample_position(1u)")
    );
    assert_eq!(ps.bindings.typed().count(), 0);
    Ok(())
}

#[test]
fn sample_info_rejects_resource_extensions() -> Result<()> {
    let ms = [0x04002058, 0x107001, 5, 0x5555]; // Texture2DMS t5
    let args = [0x1000f2, 0, 0x107e46, 5];
    let query = |prefix: &[u32]| translate(&shader(&[DECL, &ms, prefix, &args].concat()));
    assert!(query(&[0x0500006f])?.msl.contains("t5.get_num_samples()"));
    let error = query(&[0x8600006f, 0x102])
        .err()
        .context("accepted extended sample_info")?;
    assert!(
        error
            .to_string()
            .contains("unsupported instruction extension")
    );
    Ok(())
}

#[test]
fn resource_extensions_must_match_declared_dimension_and_type() -> Result<()> {
    let mut query = [
        0x04004058, 0x107001, 5, 0x5555, 0x8900003d, 0x80000202, 0x155543, 0x1000f2, 0, 0x4001, 0,
        0x107e46, 5,
    ];
    let check = |query: &[u32]| translate(&shader(&[DECL, query].concat()));
    assert!(check(&query)?.msl.contains("t5.get_array_size()"));
    query[5] = 0x800000c2;
    assert!(check(&query).is_err());
    query[5] = 0x80000202;
    query[6] = 0x111103;
    assert!(check(&query).is_err());
    Ok(())
}

#[test]
fn switch_arms_read_the_original_selector_and_merge_their_results() -> Result<()> {
    let selector = [0x04000036, 0x100012, 0, 0x2000a, 0x0300004c, 0x10000a, 0]; // r0.x = tid.x, switch r0.x
    let mut body = [
        0x03000006, 0x4001, 0, // case 0
        0x05000036, 0x100012, 0, 0x4001, 2, 0x01000002, 0x03000006, 0x4001, 2, // case 2
        0x05000036, 0x100012, 0, 0x4001, 3, 0x01000002, 0x0100000a, // default
        0x05000036, 0x100012, 0, 0x4001, 4, 0x01000002, 0x01000017, // endswitch
        0x060000a4, 0x11e0f2, 3, 0x20246, 0x100006, 0,
    ];
    let emit = |code: &[u32]| translate(&shader(&[DECL, &selector, code].concat()));
    let msl = emit(&body)?.msl;
    assert!(msl.contains("if (tid.x == 0u)") && msl.contains("if (tid.x == 2u)"));
    assert!(msl.contains(" = 4u;") && msl.contains("as_type<float>(m"));
    // Three noncontiguous labels share one body, which overwrites the selector.
    let labels = &[0x03000006, 0x4001, 7, 0x03000006, 0x4001, u32::MAX][..];
    let grouped = emit(&[&body[..9], labels, &body[9..]].concat())?.msl;
    assert!(grouped.contains("tid.x == 7u || tid.x == 4294967295u || tid.x == 2u"));
    assert_eq!(grouped.matches(" = 3u;").count(), 1);
    assert!(emit(&[labels, labels, &body].concat()).is_err());
    assert!(emit(&[&body[..18], labels, &body[18..]].concat()).is_err()); // default
    assert!(emit(&body[..25]).is_err()); // missing endswitch
    body[11] = 0;
    assert!(emit(&body).is_err()); // duplicate label
    body[11] = 2;
    body[8] = 0x0100003a; // nop instead of break
    assert!(emit(&body).is_err());
    Ok(())
}

#[test]
fn switch_breaks_guard_only_the_current_arm() -> Result<()> {
    let start = [0x0200004c, 0x2000a, 0x03000006, 0x4001, 0]; // switch tid.x, case 0
    let write = [0x060000a4, 0x11e0f2, 3, 0x20246, 0x4001, 9];
    let end = [0x01000002, 0x01000017]; // break, endswitch
    let emit = |body: &[u32]| translate(&shader(&[DECL, &start, body, &end].concat()));
    let cond = [0x02040003, 0x2001a]; // breakc_nz tid.y
    let inner = [0x01000030, 0x01000002, 0x01000016]; // loop, break, endloop
    let code = [&cond[..], &inner, &start, &write, &end].concat();
    let msl = emit(&code)?.msl;
    assert!(
        msl.contains("if (tid.y == 0u)") && msl.matches("break;").count() == 1,
        "{msl}"
    );
    assert_eq!(msl.matches(".write(").count(), 1);
    let branch = [0x0204001f, 0x2001a, 0x01000012, 0x01000002, 0x01000015]; // if Y, else break
    let other = emit(&[&branch[..], &write].concat())?.msl;
    assert!(
        other.contains("if (tid.y != 0u)") && other.matches(".write(").count() == 1,
        "{other}"
    );
    assert!(emit(&[&inner[..1], &end].concat()).is_err());
    assert!(emit(&[&start[..], &write, &end[1..]].concat()).is_err()); // inner fallthrough
    assert!(emit(&[0x01002002]).is_err()); // saturated break
    assert!(emit(&start.repeat(65)).is_err());
    Ok(())
}

#[test]
fn switch_case_writes_require_a_mutable_table() -> Result<()> {
    #[rustfmt::skip]
    let body = [
        0x04000069, 0, 2, 1, // dcl_indexableTemp x0[2], 1
        0x04000036, 0x100012, 0, 0x2000a, // r0.x = tid.x
        0x0300004c, 0x10000a, 0, // switch r0.x
        0x03000006, 0x4001, 0, // case 0
        0x06000036, 0x203012, 0, 0, 0x4001, 7, // x0[0].x = 7
        0x06000036, 0x100012, 0, 0x20300a, 0, 0, // r0.x = x0[0].x
        0x01000002, 0x0100000a, // break, default
        0x05000036, 0x100012, 0, 0x4001, 2, // r0.x = 2
        0x01000002, 0x01000017, // break, endswitch
        0x060000a4, 0x11e0f2, 3, 0x20246, 0x100006, 0,
    ];
    let msl = translate(&shader(&[DECL, &body].concat()))?.msl;
    let (_, case) = msl.split_once("if (tid.x == 0u)").context("missing case")?;
    assert!(case.contains("x0[0u].x = 7u;"));
    Ok(())
}

#[test]
fn loop_preserves_iteration_state_and_rejects_unbalanced_edges() -> Result<()> {
    let init = [0x05000036, 0x100012, 0, 0x4001, 0];
    let body = [
        0x01000030, // loop
        0x07000020, 0x100022, 0, 0x10000a, 0, 0x4001, 4, 0x0304001f, 0x10001a, 0, 0x01000002,
        0x01000015, // conditional break
        0x0700001e, 0x100012, 0, 0x10000a, 0, 0x4001, 1,          // iadd r0.x, r0.x, 1
        0x01000016, // endloop
    ];
    let store = [0x060000a4, 0x11e0f2, 3, 0x20246, 0x100006, 0];
    let valid = translate(&shader(&[DECL, &init, &body, &store].concat()))?;
    assert!(valid.msl.contains("h0 + 1u"));
    assert!(valid.msl.contains("float4(as_type<float>(m0))"));
    assert!(translate(&shader(&[DECL, &init, &body[1..]].concat())).is_err());
    assert!(translate(&shader(&[DECL, &init, &body[..body.len() - 1]].concat())).is_err());
    assert!(translate(&shader(&[DECL, &[0x01000030, 0x01000016]].concat())).is_err());
    Ok(())
}

#[test]
fn programmable_gather_keeps_offset_producers_and_separates_array_layers() -> Result<()> {
    let emit = |dimension, sampler| {
        #[rustfmt::skip]
        let code = [
            0x04000059, 0x208e46, 0, 1, 0x0300005a, 0x106000, 0,
            dimension, 0x107000, 0, 0x5555,
            0x03000065, 0x1020f2, 0, 0x02000068, 1,
            0x0800001e, 0x100032, 0, 0x208046, 0, 0, 0x4001, 1,
            0x0c00007f, 0x1020f2, 0, 0x208246, 0, 0, 0x100046, 0, 0x107e46, 0, sampler, 0,
        ];
        translate(&pixel_shader(&code))
    };
    let msl = emit(0x04004058, 0x10602a)?.msl;
    assert!(msl.contains("const uint2 ") && msl.contains("extract_bits(as_type<int2>(v"));
    assert!(msl.contains("get_array_size()") && msl.contains("component::z"));
    assert!(emit(0x04003058, 0x10602a).is_err()); // cube
    assert!(emit(0x04004058, 0x106000).is_err()); // missing selector
    Ok(())
}

#[test]
fn typed_atomics_use_integer_texels_and_preserve_the_old_word() -> Result<()> {
    let emit = |format, op| {
        let uav = [0x0400189c, 0x11e001, 7, format]; // u7, texture2d
        let fetch = [op, 0x100012, 0, 0x11e000, 7, 0x20246, 0x4001, 42];
        let store = [0x060000a4, 0x11e0f2, 3, 0x20246, 0x100006, 0];
        translate(&shader(&[DECL, &uav, &fetch, &store].concat()))
    };
    let max = emit(0x4444, 0x080000bc)?;
    assert!(max.msl.contains("texture2d<uint, access::read_write> u7"));
    assert!(
        max.msl
            .contains("u7.atomic_fetch_max(tid.xy, uint4(42u)).x")
    );
    assert!(max.msl.contains("u3.write("));
    assert_eq!(max.atomic_textures[&max.bindings["u7"]], "r32Uint");
    assert_eq!(max.atomic_textures.len(), 1);
    assert!(max.metal_threads.is_none());
    assert!(
        emit(0x3333, 0x080000ba)?
            .msl
            .contains("u7.atomic_fetch_max(")
    );
    assert!(emit(0x5555, 0x080000b4).is_err()); // float
    assert!(emit(0x3333, 0x080000bc).is_err()); // unsigned max on signed data
    assert!(emit(0x4444, 0x080000ba).is_err()); // signed max on unsigned data
    Ok(())
}

#[test]
fn scalar_atomic_indices_do_not_discard_explicit_offsets() -> Result<()> {
    let resource = [0x0400009e, 0x11e000, 0, 4];
    let emit = |code: &[u32]| translate(&shader(&[DECL, &resource, code].concat()));
    let scalar = emit(&[
        0x04000036, 0x100012, 0, 0x2000a, 0x070000ad, 0x11e000, 0, 0x100006, 0, 0x4001, 1,
    ])?;
    assert!(scalar.msl.contains("&u0[tid.x]"));
    let pair = emit(&[0x060000ad, 0x11e000, 0, 0x20246, 0x4001, 1])?;
    assert!(pair.msl.contains("tid.y < 4u") && pair.msl.contains("(tid.y & 3u) == 0u"));
    Ok(())
}

#[test]
fn guarded_stores_and_atomic_retries_stay_inside_their_branch() -> Result<()> {
    let code = [
        0x0204001f, 0x2000a, // if_nz tid.x
        0x060000a8, 0x11e032, 0, 0x2000a, 0x2001a,
        0x20046, // store u0[tid.x].xy at tid.y bytes
        0x060000af, 0x11e000, 0, 0x20246, 0x4001, 7, // atomic_imin
        0x080000ac, 0x11e000, 0, 0x20246, 0x4001, 7, 0x4001, 13, // cmpstore
        0x01000015,
    ];
    let emit = |stride| {
        translate(&shader(
            &[DECL, &[0x0400009e, 0x11e000, 0, stride], &code].concat(),
        ))
    };
    let msl = emit(12)?.msl;
    let (_, branch) = msl
        .split_once("if (tid.x != 0u)")
        .context("missing guard")?;
    assert!(branch.contains("tid.y < 8u && (tid.y & 3u) == 0u"));
    assert_eq!(branch.matches("atomic_store_explicit").count(), 2);
    assert_eq!(
        branch
            .matches("atomic_compare_exchange_weak_explicit")
            .count(),
        2
    );
    assert!(branch.contains("> as_type<int>(7u)") && branch.contains(" == 7u &&"));
    assert!(emit(4).is_err());
    Ok(())
}

#[test]
fn barriers_require_uniform_entry_exit_and_back_edges() -> Result<()> {
    let emit = |code: &[u32]| translate(&shader(&[DECL, code].concat()));
    let sync = 0x010048be; // sync_uglobal_t
    let mut code = [
        0x05000036, 0x100012, 0, 0x4001, 0, 0x01000030, 0x07000020, 0x100022, 0, 0x10000a, 0,
        0x4001, 4, 0x03040003, 0x10001a, 0, sync, 0x0700001e, 0x100012, 0, 0x10000a, 0, 0x4001, 1,
        0x01000016,
    ];
    assert!(
        emit(&code)?
            .msl
            .contains("threadgroup_barrier(mem_flags::mem_device")
    );
    // The limit or the increment can depend on the thread ID.
    for (op, src) in [(6, 11), (17, 22)] {
        code[op] -= 1 << 24;
        let variant = [&code[..src], &[0x2000a], &code[src + 2..]].concat();
        assert!(emit(&variant).is_err());
        code[op] += 1 << 24;
    }
    let divergent = &[0x0204001f, 0x2000a][..];
    assert!(emit(&[divergent, &[sync, 0x01000015]].concat()).is_err());
    assert!(emit(&[divergent, &[0x0100003e, 0x01000015, sync]].concat()).is_err());
    assert!(emit(&[0x010040be]).is_err()); // memory fence without execution synchronization
    Ok(())
}

#[test]
fn loop_test_reads_the_updated_counter_and_preserves_a_carried_predicate() -> Result<()> {
    let init = [0x05000036, 0x100012, 0, 0x4001, 0]; // mov r0.x, 0
    let mut body = [
        0x01000030, 0x07000020, 0x100022, 0, 0x10000a, 0, 0x4001, 4, // ieq r0.y, r0.x, 4
        0x03040003, 0x10001a, 0, // breakc_nz r0.y
        0x0700001e, 0x100012, 0, 0x10000a, 0, 0x4001, 1, // iadd r0.x, r0.x, 1
        0x060000a4, 0x11e0f2, 3, 0x20246, 0x100556, 0,          // store r0.y
        0x01000007, // continue
        0x01000016,
    ];
    let emit = |code: &[u32]| translate(&shader(&[DECL, &init, code].concat()));
    let msl = emit(&body)?.msl;
    assert!(msl.contains("while (!(m0 == 4u))"));
    assert!(msl.contains("float4(0.0f)") && msl.contains("continue;"));
    body[8] = 0x03000003; // breakc_z, exit before the first iteration
    let msl = emit(&body)?.msl;
    assert!(msl.contains("while (m0 == 4u)"));
    assert!(msl.contains("as_type<float>(0xffffffffu)"));
    let flag = [0x05000036, 0x100022, 0, 0x4001, 7];
    let msl = emit(&[&flag[..], &body, &body[18..24]].concat())?.msl;
    assert!(msl.contains("while (true)") && msl.contains("float4(as_type<float>(m1))"));
    // The branch reads the new flag. Its old value never needs a snapshot.
    assert!(msl.contains("const uint h0 = m0;") && !msl.contains("const uint h1 = m1;"));
    body[9] = 0x10000a; // break uses the counter, not the comparison
    assert!(emit(&body)?.msl.contains("while (true)"));
    Ok(())
}

#[test]
fn loop_test_reloads_a_mutable_row_on_each_iteration() -> Result<()> {
    #[rustfmt::skip]
    let body = [
        0x04000069, 0, 2, 1, // dcl_indexableTemp x0[2], 1
        0x06000036, 0x203012, 0, 0, 0x4001, 0, // x0[0].x = 0
        0x01000030, // loop
        0x08000021, 0x100012, 0, 0x20300a, 0, 0, 0x4001, 3, // ige r0.x, x0[0].x, 3
        0x03040003, 0x10000a, 0, // breakc_nz r0.x
        0x0900001e, 0x203012, 0, 0, 0x20300a, 0, 0, 0x4001, 1, // x0[0].x++
        0x01000016, // endloop
        0x06000036, 0x100012, 0, 0x20300a, 0, 0,
        0x060000a4, 0x11e0f2, 3, 0x20246, 0x100006, 0,
    ];
    let msl = translate(&shader(&[DECL, &body].concat()))?.msl;
    let (entry, loop_body) = msl
        .split_once("while (true)")
        .context("missing loop test")?;
    let (test, _) = loop_body.split_once("break;").context("missing exit")?;
    assert!(!entry.contains("= x0[0u]") && test.contains("= x0[0u]"));
    Ok(())
}

#[test]
fn loop_edge_reads_stay_in_scope() -> Result<()> {
    #[rustfmt::skip]
    let body = [
        0x04000859, 0x208e46, 0, 8, // cb0[8], dynamic
        0x04000036, 0x100022, 0, 0x2000a, // r0.y = tid.x
        0x01000030, // loop
        0x05040003, 0x420800a, 0, 0x10001a, 0, // breakc_nz cb0[r0.y].x
        0x01000002, 0x01000016, // break, endloop
        0x07000036, 0x100012, 0, 0x420800a, 0, 0x10001a, 0, // r0.x = cb0[r0.y].x
        0x060000a4, 0x11e0f2, 3, 0x20246, 0x100006, 0,
    ];
    let msl = translate(&shader(&[DECL, &body].concat()))?.msl;
    assert_eq!(msl.matches("b0[tid.x]").count(), 2);
    Ok(())
}

#[test]
fn only_version_unit_stride_loops_indexed_by_a_stable_range() -> Result<()> {
    let mut decl = DECL.to_vec();
    decl[DECL.len() - 1] = 2; // dcl_temps 2
    decl.extend([0x040000a2, 0x107000, 0, 12]); // structured t0
    let init = [0x05000036, 0x100012, 0, 0x4001, 0]; // r0.x = 0
    let mut head = [
        0x01000030, 0x07000021, 0x100022, 0, 0x10000a, 0, 0x4001, 4, // ige
        0x03040003, 0x10001a, 0, // breakc_nz r0.y
    ];
    let read = [
        0x090000a7, 0x100012, 1, 0x10000a, 0, 0x4001, 0, 0x107006, 0, // t0[r0.x]
        0x060000a4, 0x11e0f2, 3, 0x20246, 0x100006, 1, // store r1.x
    ];
    let mut step = [0x0700001e, 0x100012, 0, 0x10000a, 0, 0x4001, 1];
    let emit = |code: &[u32]| translate(&shader(&[&decl[..], &init, code, &[0x01000016]].concat()));
    let check = |code: &[&[u32]], versioned| -> Result<()> {
        let msl = emit(&code.concat())?.msl;
        assert_eq!(
            msl.matches("while (").count(),
            if versioned { 2 } else { 1 },
            "{msl}"
        );
        assert_eq!(msl.matches(" ? t0[").count(), 1);
        assert_eq!(msl.contains(" = t0[h0];"), versioned);
        assert_eq!(
            msl.contains("(m0 < 4u) & (4u <= sizes[14] / 12u)"),
            versioned
        );
        Ok(())
    };
    check(&[&head, &read, &step], true)?;
    check(&[&head, &step, &read], false)?;
    check(&[&head, &read, &step, &[0x01000007]], false)?; // continue
    for increment in [0, 2, u32::MAX] {
        step[6] = increment;
        check(&[&head, &read, &step], false)?;
    }
    step[6] = 1;
    head[1] = 0x0700004f; // ult
    check(&[&head, &read, &step], false)?; // reversed test
    head[8] = 0x03000003; // breakc_z
    check(&[&head, &read, &step], true)?;
    head[6..8].copy_from_slice(&[0x10002a, 0]); // carried limit in r0.z
    let limit = [0x05000036, 0x100042, 0, 0x4001, 4];
    let update = [0x0700001e, 0x100042, 0, 0x10002a, 0, 0x4001, 1];
    check(&[&limit, &head, &read, &step, &update], false)?;
    Ok(())
}

#[test]
fn reuses_pure_expressions_only_in_scope() -> Result<()> {
    // and r0.x, vThreadID.x, 3
    let mask = [0x06000001, 0x100012, 0, 0x20006, 0x4001, 3];
    let begin = [0x0304001f, 0x4001, 1]; // if_nz l(1)
    let end = [0x01000015];
    let code = shader(&[DECL, &mask, &mask, &begin, &mask, &end, &mask].concat());
    assert!(!translate(&code)?.msl.contains("tid.x & 3u"));
    let store = [0x060000a4, 0x11e0f2, 3, 0x20246, 0x100006, 0];
    let code = shader(
        &[
            DECL, &mask, &mask, &store, &begin, &mask, &store, &end, &mask, &store,
        ]
        .concat(),
    );
    let result = translate(&code)?;
    assert_eq!(result.msl.matches("tid.x & 3u").count(), 1);
    assert_eq!(result.msl.matches("u3.write(").count(), 3);
    // A definition in one arm is unavailable in the sibling and after the join.
    let code = shader(
        &[
            DECL,
            &begin,
            &mask,
            &store,
            &[0x01000012],
            &mask,
            &store,
            &end,
            &mask,
            &store,
        ]
        .concat(),
    );
    assert_eq!(translate(&code)?.msl.matches("tid.x & 3u").count(), 3);
    let enter = [0x01000030];
    let exit = [0x01000002, 0x01000016];
    let code = shader(&[DECL, &enter, &mask, &store, &exit, &mask, &store].concat());
    assert_eq!(translate(&code)?.msl.matches("tid.x & 3u").count(), 2);
    let code = shader(
        &[
            DECL, &mask, &store, &enter, &mask, &store, &exit, &mask, &store,
        ]
        .concat(),
    );
    assert_eq!(translate(&code)?.msl.matches("tid.x & 3u").count(), 1);
    Ok(())
}

#[test]
fn branch_merge_preserves_only_live_lanes() -> Result<()> {
    // Both arms write all lanes. Only .z crosses the join into the store.
    let branch = [
        0x0304001f, 0x4001, 1, 0x05000036, 0x1000f2, 0, 0x4001, 42, 0x01000012, 0x05000036,
        0x1000f2, 0, 0x4001, 19, 0x01000015, 0x060000a4, 0x11e0f2, 3, 0x20246, 0x100aa6, 0,
    ];
    let result = translate(&shader(&[DECL, &branch].concat()))?;
    assert_eq!(result.msl.matches("uint m").count(), 1);
    assert!(result.msl.contains("m0 = 42u;"));
    assert!(result.msl.contains("m0 = 19u;"));
    assert!(result.msl.contains("float4(as_type<float>(m0))"));
    Ok(())
}

#[test]
fn rejects_aliasing_chunk_table_entries() {
    let payload = WritableChunk {
        fourcc: *b"STAT",
        data: vec![0; 4],
    };
    let mut code = dxbc::build_dxbc(&[
        payload,
        WritableChunk {
            fourcc: *b"SHDR",
            data: shader(DECL)[44..].to_vec(),
        },
    ]);
    assert!(translate(&code).is_ok());
    // The chunk table is not required to be in file order.
    code[32..40].rotate_left(4);
    assert!(translate(&code).is_ok());
    for offset in [0, 36, 44, code.len() as u32 - 7, u32::MAX] {
        let mut bad = code.clone();
        bad[32..36].copy_from_slice(&offset.to_le_bytes());
        assert!(translate(&bad).is_err());
    }
    let mut bad = code.clone();
    bad[44..48].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(translate(&bad).is_err());
    code.copy_within(36..40, 32);
    let fail = translate(&code).err().map(|e| e.to_string());
    assert_eq!(fail.as_deref(), Some("overlapping DXBC chunks"));
}

#[test]
fn signed_integer_clamp_preserves_the_sign_bit() -> Result<()> {
    let clamp = [
        0x06000024,
        0x100012,
        0,
        0x20006,
        0x4001,
        u32::MAX, // imax r0.x, tid.x, -1
        0x07000025,
        0x100012,
        0,
        0x10000a,
        0,
        0x4001,
        16, // imin r0.x, r0.x, 16
        0x060000a4,
        0x11e0f2,
        3,
        0x20246,
        0x100006,
        0,
    ];
    let out = translate(&shader(&[DECL, &clamp].concat()))?;
    assert!(
        out.msl
            .contains("max(as_type<int>(tid.x), as_type<int>(0xffffffffu))")
    );
    assert!(out.msl.contains("min(v4, as_type<int>(0x00000010u))"));
    Ok(())
}

#[test]
fn resinfo_converts_the_whole_dimension_vector() -> Result<()> {
    let mut query = [
        0x04004058, 0x107001, 5, 0x5555, // dcl_resource_texture2darray t5
        0x0700003d, 0x1000f2, 0, 0x4001, 0, 0x107e46, 5, // resinfo r0, 0, t5
        0x060000a4, 0x11e0f2, 3, 0x20246, 0x100e46, 0,
    ];
    let program = translate(&shader(&[DECL, &query].concat()))?;
    assert!(
        program
            .msl
            .contains("float4(uint4(0u < t5.get_num_mip_levels()")
    );
    query[4] |= 2 << 11;
    let bytes = shader(&[DECL, &query].concat());
    let integer = translate(&bytes)?;
    assert!(
        integer
            .msl
            .contains("const uint4 v5 = is_null_texture(t5) ? uint4(0) : uint4(")
    );
    let bound = translate_with_layout(
        &bytes,
        MetalLayout {
            bound_textures: true,
            ..Default::default()
        },
    )?
    .context("expected compute")?;
    assert!(bound.msl.contains("const uint4 v5 = uint4("));
    Ok(())
}

#[test]
fn masked_dot_reads_xyz_even_when_writing_w() -> Result<()> {
    let dot = [
        0x0d000010,
        0x100082,
        0,
        0x4002,
        1f32.to_bits(),
        2f32.to_bits(),
        3f32.to_bits(),
        4f32.to_bits(),
        0x4002,
        5f32.to_bits(),
        6f32.to_bits(),
        7f32.to_bits(),
        8f32.to_bits(),
        0x060000a4,
        0x11e0f2,
        3,
        0x20246,
        0x100ff6,
        0,
    ];
    let result = translate(&shader(&[DECL, &dot].concat()))?;
    assert!(
        result
            .msl
            .contains("dot(float3(1.0f, 2.0f, 3.0f), float3(5.0f, 6.0f, 7.0f))")
    );
    Ok(())
}

#[test]
fn fixed_and_mutable_tables_share_the_row_limit() {
    let emit = |size| {
        let body = [
            0x04000069, 0, 4095, 1, // x0[4095]
            0x04000069, 1, size, 1, // x1[size]
            0x06000036, 0x4203012, 0, 0x2000a, 0x4001, 7, // x0[tid.x].x = 7
        ];
        translate(&shader(&[DECL, &body].concat()))
    };
    assert!(emit(1).is_ok());
    assert!(emit(2).is_err());
    assert!(emit(u32::MAX).is_err());
}

#[test]
fn indexed_rows_are_shared_only_until_the_next_write() -> Result<()> {
    let table = [0x04000069, 0, 2, 1]; // dcl_indexableTemp x0[2], 1
    let init = [0x06000036, 0x203012, 0, 0, 0x4001, 7];
    let next = [0x06000036, 0x203012, 0, 1, 0x4001, 9];
    let read = [0x06000036, 0x100012, 0, 0x420300a, 0, 0x2000a]; // x0[tid.x].x
    let store = [0x060000a4, 0x11e0f2, 3, 0x20246, 0x100006, 0];
    let emit = |second: &[u32], update: &[u32]| {
        translate(&shader(
            &[
                DECL, &table, &init, second, &read, &store, update, &read, &store,
            ]
            .concat(),
        ))
    };
    assert!(emit(&[], &[]).is_err()); // Dynamic reads require a complete column.
    let fixed = emit(&next, &[])?.msl;
    assert!(fixed.contains("constant uint4 x0[2]"));
    assert_eq!(fixed.matches("x0[tid.x]").count(), 1);
    let mutable = emit(&next, &next)?.msl;
    assert!(mutable.contains("uint4 x0[2] = {};"));
    assert_eq!(mutable.matches("x0[tid.x]").count(), 2);
    Ok(())
}

#[test]
fn mutable_tables_check_dynamic_bounds_and_invalidate_across_branches() -> Result<()> {
    // dcl_indexableTemp x0[4], 4; conditional write to x0[0].x, dynamic write
    // to x0[tid.x].y, then read x0[0].xy and store to u3[tid.x].
    #[rustfmt::skip]
    let body = [
        0x04000069, 0, 4, 4, // dcl_indexableTemp x0[4], 4
        0x0204001f, 0x2000a, // if_nz tid.x
        0x06000036, 0x203012, 0, 0, 0x4001, 7, // mov x0[0].x, 7
        0x01000015, // endif
        0x06000036, 0x4203022, 0, 0x2000a, 0x4001, 9, // mov x0[tid.x].y, 9
        0x06000036, 0x100032, 0, 0x203046, 0, 0, // mov r0.xy, x0[0].xy
        0x060000a4, 0x11e0f2, 3, 0x20246, 0x100046, 0, // store_uav_typed u3, tid.xy, r0.xyxx
    ];
    let out = translate(&shader(&[DECL, &body].concat()))?;
    assert!(out.msl.contains("uint4 x0[4] = {};"));
    assert!(out.msl.contains("x0[0u].x = 7u;"));
    assert!(out.msl.contains("if (tid.x < 4u) x0[tid.x].y = 9u;"));
    assert!(out.msl.contains("= x0[0u];"));

    // Dynamic read out-of-bounds is guarded; static out-of-bounds is rejected.
    #[rustfmt::skip]
    let bad_static = [
        0x04000069, 0, 2, 4,
        0x06000036, 0x203012, 0, 2, 0x4001, 1, // x0[2].x out of bounds for size 2
    ];
    assert!(translate(&shader(&[DECL, &bad_static].concat())).is_err());
    Ok(())
}
