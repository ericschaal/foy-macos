//! Replay the expensive island fragments on synthetic textures. The same
//! triangle, constants and allocations feed both compilers on every draw.
use super::*;

const GRASS: &str = "9500a6ef1dcc913762f520c8a79632a61c6a4668afa5d34f508642f04bfbfa61";
const TERRAIN: &str = "6b4886714a5ee60fcbc55f2ec544b6282fc71946540a10eefefde9fa0ffeace1";
const CUBE: &str = "16dcda6b38977bf6f74a4dd4dcc4c8b32bbd10141b88d50eb9a8cba29d149c13";
const AO: &str = "c26ae178f4b3680a2b017910c4e498bbf7d777cb81752699b47b749cc8406af6";

fn vertex(fields: &str, values: &str) -> String {
    format!(
        r#"#include <metal_stdlib>
using namespace metal;
struct V {{ float4 position [[position]]; {fields} }};
vertex V xlatMtlMain(uint i [[vertex_id]]) {{
    float2 xy = float2((i << 1) & 2, i & 2) * 2.0f - 1.0f;
    float2 uv = xy * float2(0.5f,-0.5f) + 0.5f;
    return {{float4(xy,0.5f,1.0f),{values}}};
}}"#
    )
}

fn rgba(
    w: usize,
    h: usize,
    layers: usize,
    mut pixel: impl FnMut(usize, usize) -> [f32; 4],
) -> Value {
    let words: Vec<_> = (0..w * h * layers)
        .flat_map(|i| pixel(i % w, i / w).map(f32::to_bits))
        .collect();
    json!({"size":[w,h,layers],"channels":4,"data":words})
}

fn pattern(slot: u32, layers: usize) -> Value {
    // Distinct data per binding catches swapped textures.
    let mut state = 17 + slot;
    let mut tex = rgba(64, 64, layers, |_, _| {
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as f32 / 256.
        };
        [
            0.32 + 0.36 * next(),
            0.32 + 0.36 * next(),
            0.68 + 0.32 * next(),
            0.25 + 0.5 * next(),
        ]
    });
    if layers == 6 {
        tex["cube"] = json!(true);
    }
    tex
}

fn blur(side: usize) -> Value {
    let vs = vertex("float4 dir [[user(TEXCOORD0)]];", "float4(xy,1,1)");
    let mut cb = [0f32; 12];
    cb[9] = 2. / side as f32;
    cb[10] = 0.23;
    json!({"vertex":vs,"color":cb.map(f32::to_bits),"samplers":1,
        "linearSamplers":[0],"textures":{"0":pattern(0,6)}})
}

fn ambient(side: usize, sky: bool) -> Value {
    let vs = vertex("float2 uv [[user(TEXCOORD1)]];", "uv");
    let n = side as f32;
    let mut camera = [0f32; 32];
    camera[22] = 500.;
    camera[24..].copy_from_slice(&[n, n, 1. + 1. / n, 1. + 1. / n, 0., 0., 1., 0.002]);
    let mut pass = [0f32; 48];
    pass[..4].copy_from_slice(&[2., 2., -1., -1.]);
    for i in [4, 9, 14] {
        pass[i] = 1.;
    }
    pass[20..25].copy_from_slice(&[0.35 * n, 100., -0.2, 0.03, 2.]);
    pass[32] = 4.;
    pass[41..46].copy_from_slice(&[80., 20., 0., 1., 1.]);
    let z: Vec<_> = (0..side * side)
        .map(|i| {
            let (x, y) = (i % side, i / side);
            let z = if sky && y * 3 < side {
                0.001f32
            } else {
                0.1 + ((x / 8 + 3 * (y / 16)) % 9) as f32 / 64.
            };
            z.to_bits()
        })
        .collect();
    let jitter = rgba(4, 4, 1, |x, y| {
        let i = (4 * y + x) as f32;
        let (s, c) = (i * std::f32::consts::PI / 64.).sin_cos();
        [c, s, i / 16., 1.]
    });
    json!({"vertex":vs,"samplers":3,"repeatSamplers":[2],
        "fragmentBuffers":{"0":camera.map(f32::to_bits),"1":pass.map(f32::to_bits).as_slice()},
        "textures":{"0":{"size":[side,side,1],"channels":1,"data":z},"1":jitter,"2":pattern(2,1)}})
}

#[derive(Debug, PartialEq)]
enum Layers {
    Uniform,
    Patches,
    Alternating,
    Distinct,
}

enum Surface {
    Terrain(Layers),
    Grass(usize),
}

fn surface(kind: Surface) -> Value {
    // Material, camera, lighting, fog, view and reflection probe constants.
    let mut buffers = [20, 5, 42, 26, 12, 8].map(|n| vec![[0.21f32, 0.34, 0.23, 0.49]; n]);
    buffers[1][4] = [9., 11., 8., 1.];
    buffers[2][0] = [0.48, 0.6, 0.64, 1.];
    buffers[2][39] = [1., 0.76, 0.53, 1.];
    buffers[3][24] = [0., 0., 0.022, 0.13];
    buffers[3][25] = [7., 9., 10., 1.];
    for i in [0, 4] {
        buffers[5][i] = [10., 12., 10., 0.63];
        buffers[5][i + 1] = [-7., -9., -9., 0.];
        buffers[5][i + 2] = [1., 2., 1., 1.];
        buffers[5][i + 3] = [1., 1., 0.75, 0.];
    }
    let mut job = json!({});
    for i in 0..8 {
        job["textures"][i.to_string()] = pattern(i, if i < 6 { 1 } else { 6 });
    }
    match kind {
        Surface::Terrain(variant) => {
            job["samplers"] = json!(9);
            job["vertex"] = Value::String(vertex(
            "float4 a [[user(TEXCOORD0)]], b [[user(TEXCOORD1)]], c [[user(TEXCOORD2)]], d [[user(TEXCOORD3)]];
             float3 e [[user(TEXCOORD4)]], f [[user(TEXCOORD5)]], g [[user(TEXCOORD6)]]; float4 h [[user(TEXCOORD8)]];",
            "float4(1,0,0,xy.x),float4(0,1,0,xy.y),float4(0,0,1,xy.x+xy.y),float4(uv,0.23f,8+uv.x*60),
             float3(0.32f,0.22f,0.46f),float3(xy.x,xy.x+xy.y,xy.y),float3(0.57f,0.69f,0.83f),float4(uv,0.5f,1)"));
            for i in [7, 8, 19] {
                buffers[0][i] = [1. / 64., 1. / 64., 64., 64.];
            }
            buffers[0][9] = [0.53, 0.1, 0.4, 0.7];
            buffers[0][10] = [1.1, 14., 54., 1.];
            buffers[0][11] = [0.37, 2., 0.13, 0.77];
            buffers[0][12] = [2.2, 0., 0.61, 1.];
            buffers[0][17] = [0., 0.1, 37., 44.];
            buffers[0][18] = [0.33, 0.79, 0.05, 1.];
            job["textures"]["0"] = rgba(64, 64, 1, |x, y| {
                // Two material indices and a blend weight per control texel.
                let layer = match variant {
                    Layers::Uniform => 0,
                    Layers::Patches => x / 4 + y / 5,
                    Layers::Alternating | Layers::Distinct => x + 2 * y,
                };
                let second = if variant == Layers::Distinct {
                    layer
                } else {
                    layer / 2
                };
                [
                    (layer % 4) as f32 / 255.,
                    ((second + 2) % 4) as f32 / 255.,
                    0.1 + ((x + y) % 8) as f32 / 16.,
                    1.,
                ]
            });
            job["textures"]["2"] =
                rgba(256, 4, 1, |x, _| [0.4, 0.5, 0.6, 0.2 + (x % 5) as f32 / 8.]);
            for i in [8, 9] {
                job["textures"][i.to_string()] = pattern(i, 4);
            }
            job["linearSamplers"] = json!([0, 1, 2, 3, 4, 8]);
            // Wrap the control map so edge pixels also have distinct neighbors.
            job["repeatSamplers"] = if variant == Layers::Distinct {
                json!([3, 4, 5, 8])
            } else {
                json!([3, 4, 8])
            };
        }
        Surface::Grass(mask) => {
            job["samplers"] = json!(7);
            job["vertex"] = Value::String(vertex(
            "float2 uv [[user(TEXCOORD0)]]; float4 a [[user(TEXCOORD1)]], b [[user(TEXCOORD2)]], c [[user(TEXCOORD3)]],
             d [[user(COLOR0)]]; float3 e [[user(TEXCOORD4)]]; float4 f [[user(TEXCOORD6)]];",
            "uv,float4(1,0,0,xy.x),float4(0,1,0,xy.y),float4(0,0,1,xy.x+xy.y),float4(0.81f,0.24f,0.61f,0.93f),
             float3(0.15f,0.23f,0.16f),float4(uv,0.25f,1)"));
            job["textures"]["2"] = rgba(64, 64, 1, |x, y| {
                // Odd multipliers permute 0..64 in each row, before filtering.
                let alpha = f32::from(((x * 37) ^ (y * 19)) % 64 < 64 * mask / 100);
                [alpha, 0.32, 0.46, 0.91]
            });
            job["linearSamplers"] = json!([0, 1, 2, 3, 4, 5, 6]);
            job["repeatSamplers"] = json!([3, 4, 5, 6]);
        }
    }
    for (i, buf) in buffers.iter().enumerate() {
        job["fragmentBuffers"][i.to_string()] = json!(
            buf.as_flattened()
                .iter()
                .map(|x| x.to_bits())
                .collect::<Vec<_>>()
        );
    }
    job
}

#[test]
fn distinct_layers_never_repeat_in_a_control_cell() -> Result<()> {
    let mut job = surface(Surface::Terrain(Layers::Distinct));
    let repeat: Vec<u32> = serde_json::from_value(job["repeatSamplers"].take())?;
    assert!(repeat.contains(&5));
    let data: Vec<u32> = serde_json::from_value(job["textures"]["0"]["data"].take())?;
    assert_eq!(data.len(), 64 * 64 * 4);
    for channel in 0..2 {
        let layer = |x: usize, y: usize| {
            let i = (64 * (y % 64) + x % 64) * 4 + channel;
            (f32::from_bits(data[i]) * 255.).round() as u32
        };
        for y in 0..64 {
            for x in 0..64 {
                let mut cell =
                    [(x, y), (x + 1, y), (x, y + 1), (x + 1, y + 1)].map(|(x, y)| layer(x, y));
                cell.sort_unstable();
                assert_eq!(cell, [0, 1, 2, 3]);
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires Windows player build 27436499 and Metal"]
fn timing() -> Result<()> {
    let data = PathBuf::from(
        env::var_os("PLAYER_DATA").context("set PLAYER_DATA to Survival Fountain of Youth_Data")?,
    );
    let probe = PathBuf::from(env::var_os("SHADER_READBACK").context("run make bench-islands")?);
    let tools = unity_mac::Toolchain::load(probe.parent())?;
    let temp = tempfile::tempdir()?;
    // Pin the converter's prepared DXBC, including Unity's sampler fixups.
    let (inventory, programs) =
        unity_serialized::prepare_with_instancing(&data.canonicalize()?, true)?;
    let inputs: BTreeMap<_, _> = inventory
        .assets
        .iter()
        .flat_map(|file| &file.objects)
        .flat_map(|object| &object.programs)
        .filter(|job| {
            job.stage == unity_shader_plan::Stage::Fragment
                && job.moves.is_empty()
                && job.samplers.is_empty()
                && job.instances.is_empty()
        })
        .map(|job| (job.bytecode.to_string(), job.bytecode))
        .collect();
    let side = 320;
    let run = |id: &str, key: &str, mut job: Value, batch| -> Result<()> {
        let hash = inputs
            .get(key)
            .with_context(|| format!("missing {id} from build 27436499"))?;
        let code = programs.get(*hash)?;
        let shader = unity_serialized::translation::translate_graphics(code, Default::default())?
            .context("unexpected fallback")?;
        pair_shader(&tools, temp.path(), &mut job, "fragment", code, shader)?;
        job["reference"]["vertex"] = job["vertex"].clone();
        job["compareColor"] = json!(true);
        job["fastFragmentMath"] = json!(true);
        job["side"] = json!(side);
        verify(id, &job)?;
        ensure!(
            measure(id, job, batch)?.is_some(),
            "missing timing for {id}"
        );
        Ok(())
    };
    run("Cube blur", CUBE, blur(side), 24)?;
    for (name, sky) in [("Opaque", false), ("Horizon", true)] {
        run(
            &format!("Ambient occlusion {name}"),
            AO,
            ambient(side, sky),
            24,
        )?;
    }
    use Layers::*;
    for variant in [Uniform, Patches, Alternating, Distinct] {
        run(
            &format!("Terrain {variant:?}"),
            TERRAIN,
            surface(Surface::Terrain(variant)),
            12,
        )?;
    }
    for mask in [25, 50, 100] {
        run(
            &format!("Grass mask {mask}%"),
            GRASS,
            surface(Surface::Grass(mask)),
            64,
        )?;
    }
    tools.check()
}
