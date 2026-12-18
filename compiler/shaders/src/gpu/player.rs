//! Local-only replays of packed stage pairs and isolated vertex transforms.
//! Inputs and expected pixels are synthetic. No player data is checked in.
use super::*;
use unity_serialized::corpus::{self, Payload};

mod islands;

fn image(side: usize, layers: usize) -> Vec<u32> {
    (0..side * side * layers)
        .flat_map(|i| {
            let x = (1 + i % side) as f32;
            let y = (1 + i / side) as f32;
            [x, y, x + y, 0.5].map(f32::to_bits)
        })
        .collect()
}

fn depth(side: usize) -> Vec<u32> {
    (0..side * side)
        .map(|i| (((i * 13 + 1) % 64) as f32 / 64.).to_bits())
        .collect()
}

#[test]
#[ignore = "requires a local Windows player and Metal"]
fn windows_player() -> Result<()> {
    let data = PathBuf::from(
        env::var_os("PLAYER_DATA").context("set PLAYER_DATA to SonsOfTheForest_Data")?,
    );
    const VS: &str = "639c0f6220c4202538c4ac47e07b6c1c689f68996e82ec1dfcea2cb8a63714bc";
    const PS: &str = "4ad01a3abd712bfd80013fb4b27afcfa3a28a094c99f162c324360e98fe2f19e";
    const EXPOSE: &str = "dcb6e2b041f91007b4e5f188081fcd0c70c22b22239b326bb9b5eaaeddfff71c";
    const WAVES: &str = "0fd0eabb4b78e6b232491818a61478bc2374c1c55a7c92b6b095032e3a47620a";
    let mut shaders = BTreeMap::new();
    let inventory = corpus::scan(&crate::player::files(&data)?, |payload| {
        if let Payload::Dxbc(Some(_), bytes) = payload {
            let digest = Digest::of(bytes);
            let id = digest.to_string();
            if [VS, PS, EXPOSE, WAVES].contains(&id.as_str()) && !shaders.contains_key(&id) {
                shaders.insert(id, (digest, hlslcc::translate(bytes)?));
            }
        }
        Ok(())
    })?;
    ensure!(
        shaders.len() == 4,
        "missing pinned shaders in this Windows build"
    );
    ensure!(
        inventory.pairs.contains(&(shaders[VS].0, shaders[PS].0)),
        "missing HDRP stage pair"
    );

    let mut wave = gerstner(16);
    wave["kernel"] = json!(shaders[WAVES].1);
    verify("Player Gerstner", &wave)?;

    // Expose two array slices. Read back the entire UAV, then sample the
    // selected slice directly on the GPU and compare color and depth.
    let side = 16;
    let input = image(side, 2);
    let exposed: Vec<_> = input
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            if i % 4 == 3 {
                v
            } else {
                (f32::from_bits(v) * 1.5).to_bits()
            }
        })
        .collect();
    let mut params = vec![0; 400];
    params[397] = 0.75f32.to_bits();
    let z = depth(side);
    let mut output = texture([side, side, 2], 4, exposed.clone());
    output["read"] = json!(true);
    let prepare = json!({"kernel":shaders[EXPOSE].1, "groups":[2,2,2], "buffers":[params],
        "textures":{
            "t0":{"size":[1,1,1],"channels":1,"data":[2f32.to_bits()]},
            "t1":{"size":[side,side,2],"channels":4,"data":input}, "u0":output,
        }
    });
    for (slice, values) in exposed.chunks_exact(4 * side * side).enumerate() {
        let flip = slice == 1;
        let transform = if flip {
            [1., -1., 0., 1.]
        } else {
            [1., 1., 0., 0.]
        };
        let expected = |src: &[u32], width: usize| {
            if flip {
                src.chunks_exact(width)
                    .rev()
                    .flatten()
                    .copied()
                    .collect::<Vec<_>>()
            } else {
                src.to_vec()
            }
        };
        verify(
            &format!("HDRP exposure to color and depth slice {slice}"),
            &json!({
                "prepare":prepare, "side":side, "vertex":shaders[VS].1.msl, "fragment":shaders[PS].1.msl,
                "buffers":[transform.map(f32::to_bits)], "color":([0;8]), "samplers":2,
                "textures":{"0":{"source":"u0","slice":slice},"1":{"size":[side,side,1],"channels":1,"data":z}},
                "depth":expected(&z,side),"expected":expected(values,side*4)
            }),
        )?;
    }
    Ok(())
}

// Each instance covers one column of the shadow target.
// The vertex shader reads its transform, the fragment shader reads its LOD fade.
fn vegetation(name: &str, vertex: &str, fragment: &str, base: u32, start: u32) -> Result<()> {
    let grass = name == "Islander/Vegetation Leafy Grass";
    let one = 1f32.to_bits();
    let mut camera = vec![0; 21 * 4];
    for i in 0..4 {
        camera[17 * 4 + i * 5] = one;
    }
    let stride = if grass { 36 } else { 20 };
    let mut records = vec![0; start as usize * stride];
    let mut pixels = Vec::new();
    let mut depths = Vec::new();
    for i in 0..8 {
        let visible = i % 3 != 1;
        let z = (i + 1) as f32 / 16.;
        let mut record = [0f32; 36];
        record[0] = 1. / 16.;
        record[5] = 1.;
        record[10] = 1.;
        record[12] = i as f32 / 4. - 15. / 16.;
        record[14] = z - 0.5;
        record[15] = 1.;
        if grass {
            // Leafy Grass also transforms the displaced vertex back to object space.
            record[16] = 16.;
            record[21] = 1.;
            record[26] = 1.;
            record[28] = -16. * record[12];
            record[30] = -record[14];
            record[31] = 1.;
        }
        record[stride - 4] = if visible { 1. } else { -1. };
        records.extend(record[..stride].iter().map(|v| v.to_bits()));
        pixels.extend(if visible { [0; 4] } else { [0, one, one, one] });
        let displaced = if grass { z + 0.125 } else { z };
        depths.push(if visible { displaced.to_bits() } else { one });
    }
    let draw = [start, 0, 0, 0];
    let mut color = [0; 32];
    color[31] = one;
    let mut job = json!({
            "vertex":vertex, "fragment":fragment,
            "instances":8,"baseInstance":base, "quad":true,
            "attributes":[([0;16]),([0;16]),([one;16])],
            "buffers":[vec![0;40],vec![0;4],vec![0;24],camera,draw,records],
            "fragmentBuffers":{"0":color, "1":draw, "2":records}, "samplers":2,
            "textures":{"0":{"size":[1,1,1],"channels":4,"data":[one,one,one,one]},
                        "1":{"size":[1,1,1],"channels":4,"data":[0,0,0,0.5f32.to_bits()]}},
            "expected":pixels.repeat(8), "depth":depths.repeat(8)
    });
    if grass {
        // The 2D wind map and 3D interaction volume each add 1/16 to depth.
        let mut params = vec![0; 22 * 4];
        for i in [37, 59, 68, 69] {
            params[i] = one;
        }
        params[38] = 0.25f32.to_bits();
        params[41] = 2.5f32.to_bits();
        job["buffers"][0] = json!(params);
        job["attributes"] = json!([
            ([0; 16]),
            ([0; 16]),
            ([0; 16]),
            ([0, one, 0, one].repeat(4))
        ]);
        let wind = json!({"size":[1,1,1],"channels":4,"data":[0,0.25f32.to_bits(),0,0]});
        let mut volume = wind.clone();
        volume["volume"] = json!(true);
        job["vertexTextures"] = json!([wind, volume]);
        job["fragmentBuffers"] = json!({"0":draw,"1":records});
    }
    verify(
        &format!("Packed {name} shadows (Metal base {base}, Unity start {start})"),
        &job,
    )
}

// At 2^23 the ULP is one. Adding the world offset rounds the three
// vertices' depths to 0, 1, 1 relative to the camera. Reassociation
// across the object and camera transforms can flatten the entire plane.
fn title_depth(name: &str, vertex: &str, wind: bool) -> Result<()> {
    let (mut object, mut camera) = transforms();
    object.resize(64, 0);
    let offset = 8_388_608_f32;
    for i in [2, 6] {
        object[i] = (1f32 / 32.).to_bits();
        object[i + 16] = (-1f32 / 32.).to_bits();
    }
    object[14] = offset.to_bits();
    object[30] = (-offset).to_bits();
    camera[17 * 4 + 14] = (-offset).to_bits();
    let z: Vec<_> = (0..64)
        .map(|i| ((i % 8 + 8 - i / 8) as f32 / 16.).to_bits())
        .collect();
    let one = 1f32.to_bits();
    let mut params = vec![0; 64];
    params[47] = one;
    params[57] = one;
    let mut job = json!({
        "vertex":vertex, "fragment":WHITE_FRAGMENT, "fastVertexMath":true,
        "attributes":vec![vec![one;16];4],
        "buffers":[params, vec![0;44], vec![0;40], camera, vec![0;4], object, vec![0;56]],
        "depth":z, "expected":vec![one;256]
    });
    if wind {
        job["samplers"] = json!(1);
        job["vertexTextures"] = json!([{"size":[1,1,1],"channels":4,"data":[0,0,0,0]}]);
    }
    verify(&format!("Packed {name} depth"), &job)
}

// A cancelled normal must contribute zero probe lighting. A tiny nonzero
// normal must still be normalized, so clamping all small lengths fails.
fn normal_lighting(vertex: &str) -> Result<()> {
    let fragment = r#"#include <metal_stdlib>
using namespace metal;
struct Input { float3 light [[user(TEXCOORD4)]]; };
fragment float4 xlatMtlMain(Input input [[stage_in]]) { return float4(input.light,1); }"#;
    let (mut object, camera) = transforms();
    object[39] = 1f32.to_bits();
    let mut lighting = vec![0; 46 * 4];
    for (i, value) in [0.25f32, 0.5, 0.75].into_iter().enumerate() {
        lighting[(42 + i) * 4 + 2] = value.to_bits();
    }
    for z in [0f32, 2f32.powi(-50), 1.] {
        let expected = if z == 0. {
            [0., 0., 0., 1.]
        } else {
            [0.25, 0.5, 0.75, 1.]
        };
        verify(
            &format!("Packed normal lighting z={z}"),
            &json!({
                "vertex":vertex, "fragment":fragment, "fastVertexMath":true,
                "buffers":[vec![0;84],lighting,object,camera],
                "attributes":[([1.,0.,0.,1.].map(f32::to_bits).repeat(3)),
                    ([0.,0.,z,0.].map(f32::to_bits).repeat(3)),vec![0;12]],
                "expected":expected.map(f32::to_bits).repeat(64)
            }),
        )?;
    }
    Ok(())
}

#[test]
#[ignore = "requires a local Fountain of Youth shader pack and Metal"]
fn packed_player() -> Result<()> {
    let data = PathBuf::from(
        env::var_os("PLAYER_PACK")
            .context("set PLAYER_PACK to the shaderpack or converted Data directory")?,
    )
    .canonicalize()?;
    let mut programs = BTreeMap::new();
    let snapshot = unity_serialized::snapshot(
        &data,
        Some("UnityPortIdenticalColorTargets"),
        |stage, key, src| {
            if stage != unity_shader_plan::Stage::Compute {
                programs
                    .entry(key)
                    .or_insert(std::str::from_utf8(src)?.to_owned());
            }
            Ok(())
        },
    )?;
    let (object, camera) = transforms();
    let input = image(8, 1);
    let z = depth(8);
    let one = 1f32.to_bits();
    let mut post = vec![0; 33 * 4];
    post[26 * 4] = one;
    let mut counts = BTreeMap::new();
    // The compiled digests differ by backend. Pin the source placements in 27436499.
    let table = |file: &str, id, count| {
        snapshot
            .programs
            .get(file)
            .and_then(|o| o.get(&id))
            .filter(|v| v.len() == count)
            .with_context(|| format!("expected {count} programs at {file} #{id}"))
    };
    let wood = table("sharedassets0.assets", 914, 1031)?;
    let palms = table("resources.assets", 8696, 900)?;
    title_depth("StandardDoubleSided", &programs[&wood[97]], false)?;
    title_depth("Islander/Vegetation V2", &programs[&palms[37]], true)?;
    let mountains = table("resources.assets", 8709, 100)?;
    normal_lighting(&programs[&mountains[1]])?;
    let trees = table("resources.assets", 8624, 1992)?;
    let grass = table("sharedassets6.assets", 1163, 600)?;
    let mut shadows = BTreeMap::from([
        ("Nature/SpeedTree8", (trees[1697], trees[1824])),
        ("Islander/Vegetation Leafy Grass", (grass[570], grass[594])),
    ]);
    for req in snapshot.pipelines.requests()? {
        if shadows.get(req.0) == Some(&req.programs()) {
            let (vs, fs) = req.programs();
            for (base, start) in [(0, 0), (5, 3)] {
                vegetation(req.0, &programs[&vs], &programs[&fs], base, start)?;
            }
            shadows.remove(req.0);
        }
        let mut job = match req.0 {
            "Unlit/Color" => {
                let mut color = [0; 12];
                color[8..].copy_from_slice(&[0.125, 0.5, 0.25, 0.].map(f32::to_bits));
                json!({"buffers":[object,camera],"color":color,
                    "expected":([color[8],color[9],color[10],one].repeat(64))})
            }
            "Hidden/BlitCopyWithDepth" => {
                let mut params = [0; 16];
                params[8..10].fill(one);
                params[12..].copy_from_slice(&[0.5, 2., 0.25, 1.].map(f32::to_bits));
                let expected = input
                    .iter()
                    .enumerate()
                    .map(|(i, &v)| (f32::from_bits(v) * [0.5, 2., 0.25, 1.][i % 4]).to_bits())
                    .collect::<Vec<_>>();
                json!({"buffers":[params,object,camera],"uv":true,"color":params,"samplers":2,
                    "textures":{"0":{"size":[8,8,1],"channels":1,"data":z},"1":{"size":[8,8,1],"channels":4,"data":input}},
                    "expected":expected, "depth":z})
            }
            "Crest/Copy Depth Buffer Into Cache" => {
                let expected = z
                    .iter()
                    .flat_map(|&v| [(6. - 4. * f32::from_bits(v)).to_bits(), 0, 0, one])
                    .collect::<Vec<_>>();
                json!({"uv":true,"buffers":[object,camera],"color":([10.,2.,0.,0.,1.,2.,0.,0.].map(f32::to_bits)),
                    "textures":{"0":{"size":[8,8,1],"channels":1,"data":z}},"samplers":1,"expected":expected})
            }
            "Hidden/PostProcessing/Copy" => {
                json!({"buffers":[post],"input":input,"expected":input})
            }
            "Hidden/PostProcessing/TemporalAntialiasing" => {
                // Zero history weight and no sharpening preserve the current image.
                let blank = json!({"size":[8,8,1],"channels":4,"data":vec![0;256]});
                json!({"buffers":[post],"color":post,"input":input,"samplers":3,
                    "textures":{"1":blank,"2":blank,"3":blank},"expected":input,
                    "sameColor":req.color_count()==2})
            }
            _ => continue,
        };
        let (vs, fs) = req.programs();
        job["vertex"] = json!(programs[&vs]);
        job["fragment"] = json!(programs[&fs]);
        let n = counts.entry(req.0).or_insert(0);
        *n += 1;
        verify(&format!("Packed {} {n}", req.0), &job)?;
    }
    ensure!(
        shadows.is_empty()
            && counts.len() == 5
            && counts["Hidden/PostProcessing/TemporalAntialiasing"] == 4
            && counts["Hidden/PostProcessing/Copy"] == 2,
        "unexpected packed variants {counts:?}"
    );
    Ok(())
}
