//! An 8x8 march where the hit test, hit shading and neighboring rays can
//! depend on different steps. Exercise the generated fragment, including mips.
use super::*;

#[derive(Clone, Copy, Debug)]
enum Case {
    SharedPredicate,
    BlendCoordinate,
    BlendWeight,
    Dependent,
    Independent,
    Carry,
    SharedPosition,
    LateMiss,
    QuadExits,
}

const CASES: &[Case] = &[
    Case::SharedPredicate,
    Case::BlendCoordinate,
    Case::BlendWeight,
    Case::Dependent,
    Case::Independent,
    Case::Carry,
    Case::SharedPosition,
    Case::LateMiss,
    Case::QuadExits,
];

#[rustfmt::skip]
fn shader(case: Case) -> Result<hlslcc::Shader> {
    let split = !matches!(case, Case::SharedPredicate | Case::BlendCoordinate);
    let (temps, predicate) = match case {
        Case::SharedPredicate => (4, [0x10000a, 3]), // r3.x, also a sample coordinate
        Case::BlendCoordinate => (7, [0x10000a, 1]),
        Case::BlendWeight => (7, [0x10001a, 1]),
        _ => (3, [0x10001a, 1]), // r1.y
    };
    let mut ops = vec![0x0300005a, 0x106000, 0];
    if matches!(case, Case::BlendWeight) {
        ops.extend([0x04000059, 0x208e46, 0, 1]);
    }
    for t in 0..if split { 3 } else { 1 } {
        ops.extend([0x04001858, 0x107000, t, 0x5555]);
    }
    ops.extend([
        0x03001062, 0x1010f2, 0, 0x03000065, 0x1020f2, 0, 0x02000068, temps,
        0x0304001f, 0x10100a, 0, 0x05000036, 0x1020f2, 0, 0x4001, 0, 0x01000012,
        0x05000036, 0x1000f2, 0, 0x4001, 0, // position, counter and output
    ]);
    if matches!(case, Case::SharedPredicate) {
        ops.extend([0x07000000, 0x100012, 3, 0x10100a, 0, 0x10101a, 0]); // v0.x + v0.y
    }
    ops.extend([
        0x01000030,
        0x07000020, 0x100012, 1, 0x10001a, 0, 0x4001, 8, 0x03040003, 0x10000a, 1,
        0x07000000, 0x100032, 2, 0x100006, 0, 0x101046, 0,
        0x09000045, 0x1000f2, 1, 0x100046, 2, 0x107e46, 0, 0x106000, 0,
        0x07000000, 0x100012, 0, 0x10000a, 0, 0x10000a, 1, // advance by sample.x
        0x0304001f, predicate[0], predicate[1],
    ]);
    match case {
        Case::BlendCoordinate => ops.extend([
            0x09000045, 0x1000f2, 3, 0x101046, 0, 0x107e46, 0, 0x106000, 0,
            0x09000045, 0x1000f2, 4, 0x101016, 0, 0x107e46, 0, 0x106000, 0,
            0x07002038, 0x100012, 3, 0x10000a, 3, 0x10000a, 4, // saturate(r3.x * r4.x)
            0x08000000, 0x1000f2, 5, 0x80101e46, 0x41, 0, 0x4001, 0.25f32.to_bits(),
            0x09000032, 0x1000f2, 6, 0x100006, 3, 0x100e46, 5, 0x101e46, 0, // blend
            0x09000045, 0x100042, 0, 0x100046, 6, 0x107e46, 0, 0x106000, 0,
        ]),
        Case::BlendWeight => ops.extend([
            0x09000045, 0x1000f2, 3, 0x100006, 0, 0x107e46, 1, 0x106000, 0,
            0x09000045, 0x1000f2, 4, 0x100006, 0, 0x107e46, 2, 0x106000, 0,
            0x07000000, 0x100032, 3, 0x1000e6, 3, 0x100046, 4, // r3.xy = t1.zw + t2.xy
            0x0800000e, 0x100032, 3, 0x100046, 3, 0x208046, 0, 0, // divide by cb0[0].xy
            0x07002038, 0x100012, 3, 0x10000a, 3, 0x10001a, 3, // saturate(r3.x * r3.y)
            0x08000000, 0x1000f2, 5, 0x80101e46, 0x41, 0, 0x4001, 0.25f32.to_bits(),
            0x09000032, 0x1000f2, 6, 0x100006, 3, 0x100e46, 5, 0x101e46, 0, // blend
            0x05000036, 0x100042, 0, 0x10002a, 6, // r0.z = r6.z
        ]),
        Case::Dependent => ops.extend([
            0x09000045, 0x100042, 0, 0x100006, 0, 0x107e46, 1, 0x106000, 0,
            0x09000045, 0x100042, 0, 0x100aa6, 0, 0x107e46, 2, 0x106000, 0, // t2(r0.zz)
        ]),
        _ => ops.extend([
            0x09000045, 0x100042, 0, 0x100006, 0, 0x107e46, if split {1} else {0}, 0x106000, 0,
            0x09000045, 0x100082, 0, 0x100006, if split {0} else {3}, 0x107e46, if split {2} else {0}, 0x106000, 0,
            0x07000000, 0x100042, 0, 0x10002a, 0, 0x10003a, 0, // add both samples
        ]),
    }
    // r2.x is the previous step position. r0.x is the current position,
    // also used as a coordinate and therefore unsafe to restore early.
    if matches!(case, Case::Carry | Case::QuadExits | Case::SharedPosition) {
        let reg = if matches!(case, Case::SharedPosition) { 0 } else { 2 };
        ops.extend([0x07000000, 0x100042, 0, 0x10002a, 0, 0x10000a, reg]);
    }
    ops.extend([
        0x01000002, 0x01000015, 0x0700001e, 0x100022, 0, 0x10001a, 0, 0x4001, 1,
        0x01000016, 0x05000036, 0x1020f2, 0, 0x100aa6, 0, 0x01000015, 0x0100003e,
    ]);
    pixel(&ops, &[field("TEXCOORD")], None)
}

#[test]
fn deferred_shading_preserves_hit_inputs_and_rejects_dependent_reads() -> Result<()> {
    for &case in CASES {
        let code = shader(case)?.msl;
        assert!(code.contains("bool inRange;"), "{case:?}");
        let defer = !matches!(
            case,
            Case::BlendCoordinate | Case::Dependent | Case::SharedPosition
        );
        assert_eq!(code.contains("hasEarly"), defer, "{case:?}");
        assert_eq!(code.contains("simd_any(hit"), defer, "{case:?}");
        assert!(!code.contains("simd_any(active"), "{case:?}");
        if matches!(case, Case::BlendWeight) {
            let (_, blend) = code
                .split_once("if (quad_any(any(")
                .context("missing blend guard")?;
            assert!(blend.contains("blendRatio("));
        }
        if matches!(case, Case::SharedPredicate) {
            let (before, _) = code.split_once("bool active").context("missing march")?;
            assert!(before.contains("in.v0.x + in.v0.y"));
        }
        if matches!(case, Case::Carry | Case::QuadExits) {
            assert!(code.contains("keep"));
        }
    }
    Ok(())
}

pub(super) fn readback() -> Result<()> {
    let vertex = r#"#include <metal_stdlib>
using namespace metal;
struct V { float4 position [[position]]; float4 data [[user(locn0)]]; };
vertex V xlatMtlMain(uint i [[vertex_id]]) {
    float2 uv = float2((i<<1)&2, i&2);
    return {float4(uv*2.0f-1.0f,0.5f,1.0f),float4(0.0f,uv.y,0.0f,0.0f)};
}"#;
    let image = |texel: fn(usize, usize) -> [f32; 4]| {
        let data: Vec<_> = (0..64)
            .flat_map(|i| texel(i % 8, i / 8).map(f32::to_bits))
            .collect();
        json!({"size":[8,8,1], "channels":4, "data":data})
    };
    for &case in CASES {
        let mut expected = vec![1f32.to_bits(); 256];
        let textures = match case {
            Case::SharedPredicate => json!({"0":image(|_, _| [0.25, 1., 0.5, 0.5])}),
            Case::BlendCoordinate => json!({"0":image(|_, _| [0.25, 1., 1., 0.])}),
            _ => {
                // Mixing coordinates from different steps selects mip 1 instead of mip 0.
                let (early, late): (f32, f32) = match case {
                    Case::Dependent => (1., 1.),
                    Case::BlendWeight => (1.125 / 7. * 0.25, 1.875 / 7. * 0.25),
                    Case::Carry => (1.125, 2.125),
                    Case::SharedPosition => (1.375, 2.375),
                    Case::LateMiss => (1.125, 0.),
                    _ => (1.125, 1.875),
                };
                for (y, row) in expected.as_chunks_mut::<32>().0.iter_mut().enumerate() {
                    // The screen Y axis is inverted. Adjacent quads can finish on
                    // steps one, two, three or miss, even in the same SIMD group.
                    let value = match case {
                        Case::QuadExits => [1.125, 2.125, 2.375, 0.][y / 2],
                        _ if y % 2 == 0 => late,
                        _ => early,
                    };
                    row.fill(value.to_bits());
                }
                let field = match case {
                    Case::LateMiss => {
                        image(|x, y| [0.25, if x == 0 && y % 2 == 0 { 1. } else { 0. }, 0., 0.])
                    }
                    // Each step advances both coordinates by two texels.
                    Case::QuadExits => {
                        image(|x, y| [0.25, if y >= 6 && x < 6 { 1. } else { 0. }, 0., 0.])
                    }
                    _ => image(|x, y| [0.25, if y % 2 == 0 || x >= 2 { 1. } else { 0. }, 0., 0.]),
                };
                let mut mips = image(|_, _| [1.; 4]);
                mips["mip1"] = json!(vec![0.5f32.to_bits(); 64]);
                json!({
                    "0": field,
                    "1": image(|x, _| [0., 0., if x < 4 {0.125} else {0.875}, 0.]),
                    "2": mips
                })
            }
        };
        let fragment = shader(case)?;
        for fast in [false, true] {
            let mut test = json!({
                "vertex":vertex, "fragment":fragment.msl, "textures":textures,
                "samplers":1, "mipSamplers":[0], "fastVertexMath":fast, "fastFragmentMath":fast
            });
            if matches!(case, Case::BlendWeight) {
                test["color"] = json!([7f32, 1., 0., 0.].map(f32::to_bits));
            }
            if fast && matches!(case, Case::BlendWeight) {
                // Native fast division can round differently from a corrected quotient.
                let reference = r#"#include <metal_stdlib>
using namespace metal;
fragment float4 xlatMtlMain(float4 p [[position]], constant float4 &scale [[buffer(0)]]) {
    float x = uint(p.y) % 2 == 0 ? 1.875f : 1.125f;
    return float4(x / scale.x * 0.25f);
}"#;
                test["compareColor"] = json!(true);
                test["reference"] = json!({"vertex":vertex, "fragment":reference});
            } else {
                test["expected"] = json!(expected);
            }
            verify(&format!("March {case:?} (fast={fast})"), &test)?;
        }
    }
    Ok(())
}
