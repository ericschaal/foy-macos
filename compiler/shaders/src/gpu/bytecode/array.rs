//! Texture array layer reuse, triplanar blending and paired near/far projections.
use super::*;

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

fn layer_readback(vertex: &str) -> Result<()> {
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

pub(super) fn readback(vertex: &str) -> Result<()> {
    layer_readback(vertex)?;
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
