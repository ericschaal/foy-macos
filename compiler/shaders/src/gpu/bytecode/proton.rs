//! Read back the pinned Proton programs with independently computed results.
use super::*;

pub(super) fn buffers(shaders: &BTreeMap<String, hlslcc::Shader>) -> Result<()> {
    // Bind distinct sizes for every view. Raw lengths are bytes, structured
    // lengths are element counts, and only SRVs report their mip count here.
    let texture = |w: usize, h, d| {
        let data = vec![0; w * h * d];
        json!({"size":[w,h,d],"channels":1,"uint":true,"buffer":h == 1,"data":data,"expected":data})
    };
    let x = u32::MAX;
    let expected = [
        [2, 3, x, 1],
        [3, 4, 2, 1],
        [7, x, x, x],
        [12, x, x, x],
        [5, 4, x, x],
        [5, 2, x, x],
        [2, 4, 3, x],
        [9, x, x, x],
        [16, x, x, x],
        [6, 4, x, x],
    ]
    .concat();
    verify(
        "Proton mixed buffer and texture dimensions",
        &json!({
            "kernel":shaders["null_descriptor_resinfo.h:3"],"groups":[1,1,1],
            "textures":{
                "t0":texture(2,3,1),"t1":texture(3,4,2),"t2":texture(7,1,1),
                "u5":texture(5,2,1),"u6":texture(2,4,3),"u7":texture(9,1,1)
            },
            "records":{
                "t3":{"bytes":12,"data":[0,0,0]},"t4":{"bytes":20,"data":([0;5])},
                "u8":{"bytes":16,"data":([0;4])},"u9":{"bytes":24,"data":([0;6])},
                "u10":{"bytes":160,"data":vec![0;40],"expected":expected}
            }
        }),
    )?;

    let mut test = json!({
        "kernel":shaders["undefined_structured_raw_read_typed.h:3"],"groups":[1,1,1]
    });
    for i in 0..16 {
        let data: Vec<_> = (0..256)
            .map(|j| ((256 * i + j + 1) as f32).to_bits())
            .collect();
        let expected: Vec<_> = (0..256)
            .map(|j| data[j / 4 * 4 + (j % 4).min(i / 4)])
            .collect();
        test["textures"][format!("t{i}")] = json!({
            "size":[64,1,1],"buffer":true,"channels":4,"uint":i%4 < 2,"data":data
        });
        test["records"][format!("u{i}")] =
            json!({"bytes":1024,"data":vec![0;256],"expected":expected});
    }
    verify(
        "Proton sixteen typed inputs and sixteen structured outputs",
        &test,
    )
}
