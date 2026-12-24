//! Shared Unity editor preview fixtures for FXC and vkd3d. Check modes and
//! depth as well as color, including adjacent rays that exit on different steps.
use super::*;

pub(super) fn mesh(mode: u32) -> Value {
    let (object, frame) = transforms();
    let mut params = [0u32; 16];
    params[9] = 7; // select the last UV channel
    params[10] = mode;
    params[12..14].fill(1f32.to_bits());
    let mut attrs = vec![vec![0u32; 12]; 8];
    attrs[7] = [-1f32, -1., 0., 1., 3., -1., 0., 1., -1., 3., 0., 1.]
        .map(f32::to_bits)
        .to_vec();
    let vertex = [0.25f32, 0.5, 0.75, 1.];
    for v in [[0., 0., 1., 0.], [1., 0., 0., 0.], vertex] {
        attrs.push(v.map(f32::to_bits).repeat(3));
    }
    let color = match mode {
        0 => [1., 0.9, 0.6, 1.],
        1 => vertex,
        2 => [1., 0.5, 0.5, 1.],
        3 => [0.5, 0.5, 1., 1.],
        4 => [0.518, 0.54, 0.588, 1.],
        _ => unreachable!(),
    };
    json!({"buffers":[params,object,frame],"color":params,"attributes":attrs,
        "input":vec![1f32.to_bits();256],"expected":color.map(f32::to_bits).repeat(64)})
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Volume {
    Slices,
    Sdf,
    Stepped,
    SteppedColor,
    Mixed,
    MixedZ,
    MixedColor,
    MixedColorFull,
    HitColor,
    Changing,
    Long,
    Far,
    Hit,
    Miss,
}

pub(super) fn normal_slice(sampler: u32, side: usize) -> Value {
    let mut data = volume(Volume::Slices, side);
    // The packed channels decode to (0, 0, 1). The ordinary slice keeps blue at 0.75.
    let packed = [0.5f32, 0.5, 0.75, 1.].map(f32::to_bits);
    let normal = [0.5f32, 0.5, 1., 1.].map(f32::to_bits);
    data["fragmentBuffers"]["0"][20] = json!(1f32.to_bits());
    data["fragmentBuffers"]["0"][28] = json!((sampler as f32).to_bits());
    data["textures"]["1"]["data"] = json!(packed.repeat(32 * 4 * 4));
    data["expected"] = json!(normal.repeat(side * side));
    data
}

pub(super) fn mip_ramp(stepped: bool) -> Value {
    let mut data = volume(
        if stepped {
            Volume::Stepped
        } else {
            Volume::Hit
        },
        8,
    );
    let fine = [0.25f32, 0.5, 0.75, 1.].map(f32::to_bits);
    let coarse = [0.75f32, 0.5, 0.25, 1.].map(f32::to_bits);
    data["textures"]["0"] = json!({"size":[432,1,1], "channels":4,
        "data":fine.repeat(432), "mip1":coarse.repeat(216)});
    data["mipSamplers"] = json!([1]);
    // At the near plane the inner four quads span <1 texel, the others >1.68.
    // A later hit in column 3 sees its neighbor's retired near-plane coordinate.
    let mut expected = Vec::new();
    for y in 0..8 {
        for x in 0..8 {
            expected.extend(if stepped && x >= 4 {
                [0; 4]
            } else if (2..6).contains(&x) && (2..6).contains(&y) && !(stepped && x == 3) {
                fine
            } else {
                coarse
            });
        }
    }
    data["expected"] = json!(expected);
    data
}

pub(super) fn volume(mode: Volume, side: usize) -> Value {
    let sdf = mode != Volume::Slices;
    let (object, mut frame) = transforms();
    // Project every hit to z=1/4. Misses explicitly return zero depth.
    frame[78] = 0;
    frame[82] = 0.25f32.to_bits();
    let mut view = vec![0u32; 36];
    view[18] = (-2f32).to_bits();
    let mut params = [0f32; 32];
    params[12..15].fill(2.);
    params[16..19].copy_from_slice(&[0.5, 0.5, 0.375]);
    let slice = [0.25f32, 0.5, 0.75, 1.];
    let neutral = [0.1, 0.1, 0.1, 1.];
    // Cross both ramps with both transforms on exactly the same field.
    // The mixed surface faces X. Removing X makes the clamped rim weight zero.
    if matches!(mode, Volume::MixedZ | Volume::MixedColor | Volume::HitColor) {
        frame[52] = 0;
    }
    let (mode, mut ramp, rim) = match mode {
        Volume::Stepped => {
            frame[52] = 0; // Isolate Z to show the two ramp colors directly.
            (mode, slice, false)
        }
        Volume::SteppedColor => {
            // Project out Z. A late hit needs the full rim weight even when
            // its neighbor in the same quad hit the neutral ramp earlier.
            frame[62] = 0;
            (Volume::Stepped, slice, true)
        }
        Volume::MixedZ => (Volume::Mixed, neutral, false),
        Volume::MixedColor => (Volume::Mixed, slice, false),
        Volume::MixedColorFull => (Volume::Mixed, slice, true),
        Volume::HitColor => {
            // Rotate the immediate surface's Z gradient into X.
            frame[54] = 1f32.to_bits();
            frame[62] = 0;
            (Volume::Hit, slice, true)
        }
        other => (other, neutral, false),
    };
    let colors = if mode == Volume::Stepped {
        [neutral, ramp, ramp, ramp]
            .into_iter()
            .flatten()
            .map(f32::to_bits)
            .collect()
    } else {
        ramp.map(f32::to_bits).to_vec()
    };
    if rim {
        // At weight one the subtraction still rounds before the final add.
        for c in &mut ramp[..3] {
            *c += 0.1 - *c;
        }
    }
    let slices = if mode == Volume::Changing { 32 } else { 4 };
    let mut field = Vec::new();
    if sdf {
        params[24] = 1.;
        params[28] = 0.25;
        params[29] = 1.;
        // The near plane is one third of the way from the camera to the
        // interpolated position. A step of 8 exits the box, a zero step hits.
        for i in 0..32 * 4 * slices {
            let (x, y, z) = (i % 32, i / 32 % 4, i / (32 * 4));
            let d: f32 = match mode {
                Volume::Sdf | Volume::Stepped | Volume::Mixed if z == 0 && x < 15 => 0.,
                Volume::Stepped | Volume::Long if z == 2 && x < 16 => 0.,
                Volume::Mixed if z == 1 && x < 16 => 0.,
                // Vary the stride along every axis. Only the left half reaches a zero.
                Volume::Changing if x < 16 && z >= 14 => 0.,
                Volume::Changing => 0.25 + ((x + 3 * y + 5 * z) % 12) as f32 / 16.,
                Volume::Far if z == 3 => 0.,
                Volume::Hit if z == 0 => 0.,
                // Clear the near slice before a ray can cross its left edge.
                Volume::Stepped if rim => 1.5,
                Volume::Stepped | Volume::Mixed => 1.,
                Volume::Long | Volume::Far => 0.25,
                _ => 32.,
            };
            field.extend([d.to_bits(), 0, 0, 0]);
        }
    } else {
        params[21..23].fill(8.); // only the Z slice intersects the volume
        field = slice.map(f32::to_bits).repeat(32 * 4 * 4);
    }
    let mut depth = Vec::new();
    let mut expected = Vec::new();
    for i in 0..side * side {
        let x = i % side;
        let color = match mode {
            Volume::Slices => slice,
            Volume::Hit | Volume::Far => ramp,
            Volume::Sdf | Volume::Stepped if (2 * x + 1) * 16 < side * 13 => neutral,
            Volume::Stepped | Volume::Mixed | Volume::Changing | Volume::Long if x < side / 2 => {
                ramp
            }
            _ => [0.; 4],
        };
        depth.push(if color[3] == 1. { 0.25f32.to_bits() } else { 0 });
        expected.extend(color.map(f32::to_bits));
    }
    let params = params.map(f32::to_bits);
    json!({"side":side,"buffers":[params,object,frame],
        "fragmentBuffers":{"0":params,"1":view,"2":object,"3":frame},
        "textures":{"0":{"size":[colors.len()/4,1,1],"channels":4,"data":colors},
            "1":{"size":[32,4,slices],"volume":true,"channels":4,"data":field}},
        "samplers":if sdf {2} else {4},"expected":expected,"depth":depth})
}
