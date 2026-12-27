//! Replay island shaders on synthetic inputs. Both backends use the same
//! geometry, constants, textures and allocations.
use super::*;

const GRASS: &str = "9500a6ef1dcc913762f520c8a79632a61c6a4668afa5d34f508642f04bfbfa61";
const GRASS_SHADOW: &str = "3fce3cd37d4a9e22c223fddf055a79dd88023f42abc722ba4a78da09f56967cb";
const GRASS_VERTEX: &str = "3b39d35693a5713eed5ac87adb8396cfba7970daf85693a762759cd04f759714";
const GRASS_CUTOUT: &str = "914f63247133c72427894d6bfa07623d048c58aba13d1a0f2933541e2af1a1f0";
const TERRAIN: &str = "6b4886714a5ee60fcbc55f2ec544b6282fc71946540a10eefefde9fa0ffeace1";
const CUBE: &str = "16dcda6b38977bf6f74a4dd4dcc4c8b32bbd10141b88d50eb9a8cba29d149c13";
const AO: &str = "c26ae178f4b3680a2b017910c4e498bbf7d777cb81752699b47b749cc8406af6";

pub(super) fn cases() -> [Case; 22] {
    use Layers::*;
    use Probes::*;
    use Surface::*;
    let case = |id, dxbc, batch, draw: fn(usize) -> Value| Case {
        id,
        pipeline: Pipeline::Fragment(dxbc),
        batch,
        draw,
    };
    let linked = |id, draw: fn(usize) -> Value| Case {
        id,
        pipeline: Pipeline::Linked {
            vertex: GRASS_VERTEX,
            fragment: GRASS,
        },
        batch: 16,
        draw,
    };
    let cutout = |id, draw: fn(usize) -> Value| Case {
        id,
        pipeline: Pipeline::Linked {
            vertex: GRASS_SHADOW,
            fragment: GRASS_CUTOUT,
        },
        batch: 128,
        draw,
    };
    [
        case("Cube blur", CUBE, 24, blur),
        case("Ambient occlusion Opaque", AO, 24, |side| {
            ambient(side, false)
        }),
        case("Ambient occlusion Horizon", AO, 24, |side| {
            ambient(side, true)
        }),
        case("Terrain Uniform", TERRAIN, 12, |_| {
            surface(Terrain(Uniform))
        }),
        case("Terrain Patches", TERRAIN, 12, |_| {
            surface(Terrain(Patches))
        }),
        case("Terrain Alternating", TERRAIN, 12, |_| {
            surface(Terrain(Alternating))
        }),
        case("Terrain Distinct", TERRAIN, 12, |_| {
            surface(Terrain(Distinct))
        }),
        case("Grass mask 25%", GRASS, 64, |_| {
            surface(Grass(25, Boxed(0.)))
        }),
        case("Grass mask 50%", GRASS, 64, |_| {
            surface(Grass(50, Boxed(0.)))
        }),
        case("Grass mask 100%", GRASS, 64, |_| {
            surface(Grass(100, Boxed(0.)))
        }),
        Case {
            id: "Instanced grass shadows",
            pipeline: Pipeline::Vertex(GRASS_SHADOW),
            batch: 24,
            draw: |side| grass_shadow(side, Mesh::Grid),
        },
        case("Grass sky reflection", GRASS, 64, |_| {
            surface(Grass(50, Sky))
        }),
        case("Grass probes blended", GRASS, 64, |_| {
            surface(Grass(50, Boxed(0.4)))
        }),
        case("Grass single probe", GRASS, 64, |_| {
            surface(Grass(50, Boxed(1.)))
        }),
        Case {
            id: "Instanced grass cards",
            pipeline: Pipeline::Vertex(GRASS_SHADOW),
            batch: 128,
            draw: |side| grass_shadow(side, Mesh::Cards),
        },
        linked("Grass cards boxed", |side| grass_color(side, Boxed(0.))),
        linked("Grass cards sky", |side| grass_color(side, Sky)),
        linked("Grass cards blended", |side| grass_color(side, Boxed(0.4))),
        linked("Grass cards single", |side| grass_color(side, Boxed(1.))),
        cutout("Grass cards cutout", |side| {
            grass_instances(side, Mesh::Cards, GrassPass::Cutout)
        }),
        cutout("Grass cutout identity", |side| identity_cutout(side, 1.5)),
        cutout("Grass cutout still", |side| identity_cutout(side, 0.)),
    ]
}

enum Mesh {
    Grid,
    Cards,
}

enum GrassPass {
    Inspect,
    Cutout,
    Color(Probes),
}

fn grass_shadow(side: usize, mesh: Mesh) -> Value {
    grass_instances(side, mesh, GrassPass::Inspect)
}

fn grass_color(side: usize, probes: Probes) -> Value {
    grass_instances(side, Mesh::Cards, GrassPass::Color(probes))
}

fn identity_cutout(side: usize, wind: f32) -> Value {
    let mut draw = grass_instances(side, Mesh::Cards, GrassPass::Cutout);
    set_identity_material(&mut draw, wind);
    draw
}

fn set_identity_material(draw: &mut Value, wind: f32) {
    let material = &mut draw["buffers"][0];
    material[9 * 4 + 2] = json!(1f32.to_bits());
    material[10 * 4 + 2] = json!(0);
    material[22 * 4 + 1] = json!(wind.to_bits());
}

fn grass_instances(side: usize, mesh: Mesh, pass: GrassPass) -> Value {
    let fragment = r#"#include <metal_stdlib>
using namespace metal;
struct V {
    float2 uv [[user(TEXCOORD1)]];
    float3 world [[user(TEXCOORD2)]];
    uint instance [[user(SV_InstanceID0), flat]];
};
fragment float4 xlatMtlMain(V i [[stage_in]], float4 p [[position]]) {
    return float4(float(i.instance + 1), i.uv.x, i.world.z, p.z);
}"#;
    let mut material = [[0f32; 4]; 27];
    let mut camera = [[0f32; 4]; 21];
    for i in 0..4 {
        material[7 + i][i] = 1.;
        camera[17 + i][i] = 1.;
    }
    if matches!(mesh, Mesh::Cards) {
        material[9][2] = 0.875;
        material[10][2] = 0.0625;
    }
    material[14] = [0., 1. / 1024., 1., 1.];
    material[15] = [1., 1. / 1024., 0., 0.];
    material[19][3] = 1.;
    material[20] = [2., 2., 0.5, 0.5];
    material[22] = [0.5, 1.5, 0., 0.];
    material[24] = [0.5, 0.5, 1., 0.];
    material[25] = [1., 1., 0., 0.];
    material[26] = [1., 1., 0., 0.];
    let mut light = [0f32; 24];
    light[22] = 1. / 256.;

    // Visible instance IDs permute a 32 × 32 grid of transforms after a nonzero start.
    let mut indices = vec![0u32; 3];
    let mut tile_ids = [0; 1024];
    let mut matrices = Vec::new();
    for i in 0..1024 {
        let tile = (i * 37 + 7) % 1024;
        indices.push(tile);
        tile_ids[tile as usize] = ((i + 1) as f32).to_bits();
        let mut m = [0f32; 16];
        m[0] = 1. / 64.;
        m[5] = 1. / 64.;
        m[10] = 1.;
        m[12] = (i % 32) as f32 / 16. - 63. / 64.;
        m[13] = (i / 32) as f32 / 16. - 63. / 64.;
        m[14] = (i % 16) as f32 / 32. - 0.25;
        m[15] = 1.;
        matrices.extend(m.map(f32::to_bits));
    }
    let mut volume = rgba(8, 8, 8, |x, y| [x as f32 / 8., (y % 8) as f32 / 8., 0., 1.]);
    volume["volume"] = json!(true);
    let mut positions = Vec::new();
    let mut uv = Vec::new();
    let mut triangles = Vec::new();
    let mut vertex = |u: f32, v: f32| {
        positions.extend([4. * u - 1., 4. * v - 1., 0.5, 1.].map(f32::to_bits));
        uv.extend([u, 1. - v, 0., 0.].map(f32::to_bits));
    };
    match mesh {
        Mesh::Grid => {
            const N: usize = 8;
            for y in 0..=N {
                for x in 0..=N {
                    vertex(x as f32 / N as f32, y as f32 / N as f32);
                    if x < N && y < N {
                        let i = y * (N + 1) + x;
                        let j = i + N + 1;
                        triangles.extend([i, i + 1, j, j, i + 1, j + 1]);
                    }
                }
            }
        }
        Mesh::Cards => {
            // Five independent indexed quads per instance, as in the frame.
            for x in 0..5 {
                for (u, v) in [(x, 0.), (x + 1, 0.), (x + 1, 1.), (x, 1.)] {
                    vertex(u as f32 / 5., v);
                }
                let i = x * 4;
                triangles.extend([i, i + 1, i + 2, i, i + 2, i + 3]);
            }
        }
    }
    let attr = |v: [f32; 4]| v.map(f32::to_bits).repeat(positions.len() / 4);
    let mut attributes = vec![
        attr([0., 0., 1., 0.]),
        uv,
        attr([0.; 4]),
        attr([1., 0.5, 0.25, 1.]),
    ];
    let words = |v: &[[f32; 4]]| {
        v.as_flattened()
            .iter()
            .map(|x| x.to_bits())
            .collect::<Vec<_>>()
    };
    let mut draw = if let GrassPass::Color(probes) = pass {
        let mut projection = [0; 24];
        projection[20] = 1f32.to_bits();
        let mut lighting = [[0f32; 4]; 46];
        lighting[42..].fill([0.04, 0.18, 0.21, 0.23]);
        let mut world = [0; 40];
        world[39] = 1f32.to_bits();
        attributes.insert(0, attr([1., 0., 0., 1.]));
        let mut color = surface(Surface::Grass(50, probes));
        color["vertex"] = json!({"bindings":{"t2":6,"t3":7}});
        color["buffers"] = json!([
            words(&material),
            projection,
            words(&lighting),
            world.as_slice(),
            words(&camera),
            [3, 0, 0, 0]
        ]);
        color
    } else {
        let mut shadow = json!({
            "vertex":{"bindings":{"t2":5,"t3":6}},
            "buffers":[words(&material),[0,1f32.to_bits(),0,0],light.map(f32::to_bits),words(&camera),[3,0,0,0]],
            "samplers":2, "linearSamplers":[0,1]
        });
        if matches!(pass, GrassPass::Inspect) {
            // Clip-space Y points up. Only the diagnostic fragment returns instance IDs.
            let expected: Vec<_> = (0..side * side)
                .map(|p| {
                    let x = p % side * 32 / side;
                    let y = 31 - p / side * 32 / side;
                    tile_ids[32 * y + x]
                })
                .collect();
            shadow["fragment"] = json!(fragment);
            shadow["expectedRed"] = json!(expected);
        } else {
            shadow["textures"]["0"] = grass_mask(50);
        }
        shadow
    };
    draw["indirect"] = json!({"positions":positions, "indices":triangles});
    draw["baseInstance"] = json!(5);
    draw["instances"] = json!(1024);
    draw["records"] = json!({
        "t2":{"bytes":indices.len()*4,"data":indices},
        "t3":{"bytes":matrices.len()*4,"data":matrices}
    });
    draw["attributes"] = json!(attributes);
    draw["vertexTextures"] = json!([pattern(0, 1), volume]);
    draw
}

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
    // Pin cos/sin(i * π/64). Constant folding and libm differ by a bit on two texels.
    const ROTATIONS: [[f32; 2]; 16] = [
        [1.0, 0.0],
        [0.99879545, 0.049067676],
        [0.9951847, 0.09801714],
        [0.9891765, 0.14673047],
        [0.98078525, 0.19509032],
        [0.97003126, 0.2429802],
        [0.95694035, 0.29028466],
        [0.94154406, 0.33688986],
        [0.9238795, 0.38268346],
        [0.9039893, 0.42755508],
        [0.88192123, 0.47139674],
        [0.8577286, 0.51410276],
        [0.8314696, 0.55557024],
        [0.8032075, 0.5956993],
        [0.77301043, 0.63439333],
        [0.7409511, 0.671559],
    ];
    let jitter = rgba(4, 4, 1, |x, y| {
        let i = 4 * y + x;
        let [c, s] = ROTATIONS[i];
        [c, s, i as f32 / 16., 1.]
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

enum Probes {
    Boxed(f32),
    Sky,
}

enum Surface {
    Terrain(Layers),
    Grass(usize, Probes),
}

fn grass_mask(mask: usize) -> Value {
    rgba(64, 64, 1, |x, y| {
        // Odd multipliers permute 0..64 in each row, before filtering.
        let alpha = f32::from(((x * 37) ^ (y * 19)) % 64 < 64 * mask / 100);
        [alpha, 0.32, 0.46, 0.91]
    })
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
        Surface::Grass(mask, probes) => {
            match probes {
                Probes::Boxed(weight) => buffers[5][1][3] = weight,
                Probes::Sky => {
                    for i in [0, 4] {
                        buffers[5][i + 2][3] = 0.;
                        buffers[5][i + 3] = [1., 1., 0., 0.];
                    }
                }
            }
            job["samplers"] = json!(7);
            job["vertex"] = Value::String(vertex(
            "float2 uv [[user(TEXCOORD0)]]; float4 a [[user(TEXCOORD1)]], b [[user(TEXCOORD2)]], c [[user(TEXCOORD3)]],
             d [[user(COLOR0)]]; float3 e [[user(TEXCOORD4)]]; float4 f [[user(TEXCOORD6)]];",
            "uv,float4(1,0,0,xy.x),float4(0,1,0,xy.y),float4(0,0,1,xy.x+xy.y),float4(0.81f,0.24f,0.61f,0.93f),
             float3(0.15f,0.23f,0.16f),float4(uv,0.25f,1)"));
            job["textures"]["2"] = grass_mask(mask);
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
fn each_visible_instance_has_one_tile_in_the_shadow_map() -> Result<()> {
    let mut draw = grass_shadow(64, Mesh::Grid);
    let indices: Vec<usize> = serde_json::from_value(draw["records"]["t2"]["data"].take())?;
    let red: Vec<u32> = serde_json::from_value(draw["expectedRed"].take())?;
    let start = draw["buffers"][4][0]
        .as_u64()
        .context("missing instance start")? as usize;
    assert_eq!(indices.len(), start + 1024);
    assert_eq!(red.len(), 64 * 64);
    for (instance, &tile) in indices[start..].iter().enumerate() {
        let pixel = (31 - tile / 32) * 128 + (tile % 32) * 2;
        for offset in [0, 1, 64, 65] {
            assert_eq!(red[pixel + offset], ((instance + 1) as f32).to_bits());
        }
    }
    Ok(())
}

// Check boundary inputs without changing the timed stimulus.
#[cfg(test)]
pub(super) fn verify_controls(case: &Case, draw: &Value) -> Result<()> {
    if case.pipeline == Pipeline::Fragment(GRASS) {
        // Aligned texels give isolated survivors in each corner of a quad
        // alongside whole SIMD groups with no coverage.
        let mut sparse = draw.clone();
        sparse["side"] = json!(64);
        sparse["textures"]["2"] = rgba(64, 64, 1, |x, y| {
            [f32::from(x < 32 && x % 3 == 0 && y % 3 == 0), 0., 0., 1.]
        });
        probe::verify(&format!("{} sparse cutout", case.id), &sparse)?;

        let mut control = draw.clone();
        control["fastFragmentMath"] = json!(false);
        probe::verify(&format!("{} safe math", case.id), &control)?;

        // Only positive zero may take the specialized path in fast math.
        if draw["fragmentBuffers"]["5"][7] == 0 {
            let mut control = draw.clone();
            for weight in [-0.0, -0.25, f32::MIN_POSITIVE, 0.99999] {
                control["fragmentBuffers"]["5"][7] = json!(weight.to_bits());
                probe::verify(&format!("{} weight {weight:?}", case.id), &control)?;
            }
        }
        return Ok(());
    }
    if matches!(
        case.pipeline,
        Pipeline::Linked {
            vertex: GRASS_SHADOW | GRASS_VERTEX,
            ..
        }
    ) {
        // Exercise the same linked pipelines with an identity transform and no wind.
        let mut control = draw.clone();
        for wind in [0f32, -0.0] {
            set_identity_material(&mut control, wind);
            probe::verify(&format!("{} wind {wind:?}", case.id), &control)?;
        }
        return Ok(());
    }
    if case.pipeline != Pipeline::Vertex(GRASS_SHADOW) {
        return Ok(());
    }
    let mut control = draw.clone();
    control["buffers"][0][22 * 4 + 1] = json!(0);
    probe::verify(&format!("{} without wind", case.id), &control)?;

    // A tilted transform catches one-ULP errors from regrouping dot products.
    let mut control = draw.clone();
    for (column, z) in [(7, 0.01f32), (8, 0.0075), (10, 0.045)] {
        control["buffers"][0][column * 4 + 2] = json!(z.to_bits());
    }
    control["buffers"][2][5 * 4 + 2] = json!(0);
    probe::verify(&format!("{} tilted without bias", case.id), &control)
}

#[test]
fn cutout_controls_vary_only_transform_and_wind() {
    let [.., scaled, moving, still] = cases();
    let mut draw = (scaled.draw)(64);
    let active = (moving.draw)(64);
    assert!(draw != active);
    draw["buffers"][0][9 * 4 + 2] = json!(1f32.to_bits());
    draw["buffers"][0][10 * 4 + 2] = json!(0);
    assert!(draw == active);
    assert_ne!(draw["buffers"][0][22 * 4 + 1], 0);
    draw["buffers"][0][22 * 4 + 1] = json!(0);
    assert!(draw == (still.draw)(64));
}

#[test]
fn independent_cards_cover_the_same_instances_as_the_grid() -> Result<()> {
    let mut cards = grass_shadow(64, Mesh::Cards);
    let mesh = &mut cards["indirect"];
    let positions: Vec<u32> = serde_json::from_value(mesh["positions"].take())?;
    let indices: Vec<usize> = serde_json::from_value(mesh["indices"].take())?;
    assert_eq!(positions.len(), 20 * 4);
    assert_eq!(indices.len(), 30);
    for (card, quad) in indices.as_chunks::<6>().0.iter().enumerate() {
        assert_eq!(*quad, [0, 1, 2, 0, 2, 3].map(|i| 4 * card + i));
    }
    assert_eq!(
        cards["expectedRed"],
        grass_shadow(64, Mesh::Grid)["expectedRed"]
    );
    Ok(())
}

#[test]
fn ambient_occlusion_preserves_the_release_stimulus() -> Result<()> {
    let ao = cases()
        .into_iter()
        .find(|c| c.pipeline == Pipeline::Fragment(AO))
        .context("missing ambient occlusion")?;
    assert_eq!(
        Digest::of_record(&ao.fixture())?.to_string(),
        "2826de6a9dcf0f6143caf9f203794c7988a36850fafc0afcf736a5dcf2ae265c"
    );
    Ok(())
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
