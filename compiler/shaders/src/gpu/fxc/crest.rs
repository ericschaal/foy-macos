//! Branch-dependent caustics and shadow history from the pinned Crest passes.
use super::*;

fn solid(color: [f32; 4], layers: usize) -> Value {
    json!({"size":[8,8,layers],"channels":4,"data":color.map(f32::to_bits).repeat(64*layers)})
}

fn stripes(value: f32) -> Value {
    json!({"size":[8,8,1],"channels":1,"data":([value.to_bits(),0].repeat(32))})
}

fn cascades() -> Vec<u32> {
    [0, 0, 0, 1f32.to_bits(), 0, 1f32.to_bits(), 0, 0].repeat(2)
}

fn underwater(curtain: bool, back: bool) -> Value {
    let mut camera = vec![0u32; 36];
    camera[18] = 1f32.to_bits();
    camera[31] = 1f32.to_bits();
    let mut surface = vec![0u32; 36];
    for i in [26, 28, 30, 31, 32] {
        surface[i] = 1f32.to_bits();
    }
    let (_, frame) = transforms();
    let mut sizes = [0u32; 29];
    sizes[14] = 64;
    let light = [0, 1f32.to_bits(), 0, 0];
    let scene = solid([0.125, 0.25, 0.375, 1.], 1);
    let water = solid([0.; 4], 2);
    let normal = solid([0.5, 0.5, 0., 1.], 1);
    let caustics = solid([1.; 4], 1);
    let mut data = if curtain {
        // Isolate this fragment's three varying registers from the simulation
        // textures and wave data required by the curtain mesh generator.
        let vertex = r#"#include <metal_stdlib>
using namespace metal;
struct V { float4 p [[position]]; float4 a [[user(locn2)]]; float4 b [[user(locn3)]]; float4 c [[user(locn4)]]; };
vertex V xlatMtlMain(uint i [[vertex_id]]) {
    float2 uv = float2((i<<1)&2u, i&2u);
    return {float4(uv*2.0f-1.0f,0.5f,1.0f),float4(0,uv,1),float4(uv,0,1),float4(0)};
}"#;
        json!({"vertex":vertex,"samplers":5,
            "fragmentBuffers":{"0":camera,"1":light,"2":frame,"3":vec![0;4],"4":vec![0;4],"5":surface,"14":cascades(),"29":sizes},
            "textures":{"0":scene,"1":water,"2":water,"3":stripes(1.),"4":normal,"5":caustics}})
    } else {
        let (object, frame) = transforms();
        let mut inv = vec![0u32; 64];
        for i in [16, 21, 31] {
            inv[i] = 1f32.to_bits();
        }
        let mut ocean = [0u32; 12];
        ocean[4] = 2f32.to_bits();
        let mut projection = [0u32; 24];
        projection[20] = (-1f32).to_bits();
        let mut data = json!({"buffers":[projection,object,frame],"samplers":3,
            "fragmentBuffers":{"0":inv,"1":camera,"2":light,"3":frame,"4":ocean,"5":surface,"14":cascades(),"29":sizes},
            "textures":{"0":water,"1":water,"2":solid([1.;4],1),"3":normal,"4":caustics}});
        let base = if back { 6 } else { 5 };
        if back {
            data["textures"]["5"] = solid([0.; 4], 1);
        }
        data["textures"][base.to_string()] = scene;
        data["textures"][(base + 1).to_string()] = stripes(-1.);
        data["textures"][(base + 2).to_string()] = solid([0.; 4], 1);
        data
    };
    // Unit caustics double the color only in the active columns. Fog is zero.
    let covered = [0.25f32, 0.5, 0.75, 1.];
    let skipped = [0.125, 0.25, 0.375, if curtain { 1. } else { 0. }];
    data["expected"] = json!(
        [covered, skipped]
            .concat()
            .repeat(32)
            .into_iter()
            .map(f32::to_bits)
            .collect::<Vec<_>>()
    );
    data
}

fn shadow(active: usize) -> Value {
    let mut params = [0f32; 28];
    params[active] = 2.;
    params[2..4].fill(1.);
    params[4] = 1. / 60.;
    params[26..28].copy_from_slice(&[0.5, 1.]);
    let mut lighting = vec![0u32; 104];
    lighting[96] = 0.25f32.to_bits();
    let mut sizes = [0u32; 29];
    sizes[14..16].fill(64);
    // Jitter shifts one channel into the higher cascade, which masks its
    // shadow. The other channel takes the comparison-sampler fallback.
    let mut heights = solid([0.; 4], 2);
    heights["data"] = json!([vec![0; 64 * 4], vec![1f32.to_bits(); 64 * 4]].concat());
    let mut result = [0.75f32; 2];
    result[active] = 0.;
    json!({"channels":2,"buffers":[[0,0.5f32.to_bits(),0,0],vec![0;12]],"samplers":2,"comparison":[0],
        "fragmentBuffers":{"0":vec![0;20],"1":vec![0;84],"2":lighting,"3":vec![0;4],
            "4":params.map(f32::to_bits),"14":cascades(),"15":cascades(),"29":sizes},
        "textures":{"0":{"size":[8,8,1],"channels":1,"depth":true,"data":vec![0.5f32.to_bits();64]},
            "1":solid([0.;4],2),"2":heights,"3":solid([0.;4],2)},
        "expected":result.map(f32::to_bits).repeat(64)})
}

pub(super) fn check(survey: &Survey) -> Result<()> {
    let draw = |id: &str, mut data: Value| -> Result<()> {
        for stage in ["vertex", "fragment"] {
            if data.get(stage).is_none() {
                let code = survey.input(&format!("{id}-{stage}"))?;
                data[stage] = Value::String(hlslcc::translate(&code)?.msl);
            }
        }
        verify(id, &data)
    };
    for line in [49, 65, 79, 104, 130, 155] {
        draw(
            &format!("UnderwaterEffect-L{line}-Ke741f4502dbd"),
            underwater(false, matches!(line, 79 | 104)),
        )?;
    }
    draw(
        "UnderwaterCurtain-L35-K0b81f825f5de",
        underwater(true, false),
    )?;
    for i in 0..2 {
        draw("UpdateShadow-L13", shadow(i))?;
    }
    Ok(())
}
