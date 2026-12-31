//! Optional FoY 27436499 patch. Only HOUSE_T1_WEAPON_RACK uses ContentFilter.Handheld.
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Write,
    path::Path,
};

use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
use unity_packager::{Assembly, Origin};
use unity_serialized::{managed, replace_objects};

use crate::profile::Profile;

pub const DLL: &str = "Assembly-CSharp.dll";
pub const FILE: &str = "resources.assets";
const ORIGINAL: &str = "ecdad44bdb2fe99c46f510ffb4374f6cd95e8b12267477eb381412278adf5b7b";
const PATCHED: &str = "b88b7c8a3dad99ca37c3495a3b0b971446c2f01a77c4ab0c2ea14a93b5f2842a";

pub fn assembly(profile: &Profile) -> Result<Assembly> {
    ensure!(
        profile.patches.saw_rack
            && profile.steam_id.as_deref() == Some("1967630")
            && profile.build == "27436499"
            && profile
                .managed
                .get(DLL)
                .is_some_and(|dll| dll.source == Origin::Original && dll.sha256 == ORIGINAL),
        "patches.saw_rack requires the original Fountain of Youth build 27436499 gameplay assembly"
    );
    Ok(Assembly {
        source: Origin::Rebuilt,
        sha256: PATCHED.into(),
    })
}

pub fn build(source: &Path, packages: &Path) -> Result<()> {
    let mut image = fs::read(source.join("Managed").join(DLL))?;
    ensure!(
        hex::encode(Sha256::digest(&image)) == ORIGINAL,
        "unexpected FoY gameplay assembly"
    );
    // ResourcesContainer.GetFreeSpace (MethodDef 0x3a08). Keep every other method,
    // metadata token and save type intact by fitting the change in this method.
    const IL: usize = 0x11a1b4;
    let code = &mut image[IL..IL + 320];
    let saw = [
        0x03, // ldarg.1
        0x6f, 0xf6, 0x20, 0x00, 0x06, // callvirt ItemInfo.get_MainToolClass
        0x72, 0x38, 0x21, 0x03, 0x70, // ldstr "Saw"
        0x28, 0x2f, 0x03, 0x00, 0x0a, // call string.op_Inequality
        0x2c, 0x2d, // brfalse.s to the normal capacity check
    ];
    // Only the handheld branch falls through the new check. Keep book and
    // unfiltered containers on their original paths.
    code[0x1f] += 18;
    code[0x21] += 18;
    // Retarget branches past the shortened quantity and weight calculations.
    code[0x59] -= 4;
    code[0x60] -= 15;
    code[0xf1] -= 11;
    code[0x11c] -= 8;
    let updated = [
        &code[..0x22],
        &saw,
        &code[0x22..0xc9],
        &[0x09], // ldloc.3 before counting slots avoids a store/reload of local 4
        &code[0xc9..0xe2],
        &code[0xe7..0xf8],
        &[0x16, 0x6b], // ldc.i4.0, conv.r4 instead of ldc.r4 0
        &code[0xfd..0x11d],
        &code[0x125..317], // share the existing int.MaxValue result
    ]
    .concat();
    code.copy_from_slice(&updated);
    // Use the three padding bytes before the exception table and move both
    // offsets of the unchanged stack enumerator's try/finally.
    image[IL - 8..IL - 4].copy_from_slice(&320u32.to_le_bytes());
    image[IL + 320 + 6] += 18;
    image[IL + 320 + 9] += 18;
    ensure!(
        hex::encode(Sha256::digest(&image)) == PATCHED,
        "unexpected saw rack assembly output"
    );
    let managed = packages.join("Contents/Resources/Data/Managed");
    fs::create_dir_all(&managed)?;
    File::create_new(managed.join(DLL))?.write_all(&image)?;
    Ok(())
}

// ViewComponent.ContainerViewPosition and ContainerViewRotation are negated by
// the rack. Keep the blades upright and point the copper handle away from the wall.
const VIEWS: [i64; 4] = [99524, 99525, 99526, 99527];
const POSES: [[f32; 6]; 4] = [
    [0., -0.42, -0.095, 0., 0., -90.],  // stone
    [0., -0.58, -0.405, 0., 180., 90.], // copper
    [0., -0.46, -0.090, 0., 0., -90.],  // obsidian
    [0., -0.44, -0.035, 0., 0., 90.],   // iron
];

fn views(data: &Path) -> Result<BTreeMap<i64, Vec<u8>>> {
    let mut records = managed::components(&data.join(FILE), &VIEWS)?;
    let mut hash = Sha256::new();
    for (bytes, pose) in records.values_mut().zip(POSES) {
        ensure!(bytes.len() == 96, "unexpected saw view layout");
        hash.update(&*bytes);
        bytes[72..].copy_from_slice(pose.map(f32::to_le_bytes).as_flattened());
    }
    ensure!(
        hex::encode(hash.finalize())
            == "f1d2be53d872f9761c9311a92115816a9cab61ca99c6061047fd407c2d25528e",
        "unexpected FoY saw views"
    );
    Ok(records)
}

pub fn apply(data: &Path) -> Result<()> {
    replace_objects(&data.join(FILE), &views(data)?)
}

pub fn verify(source: &Path, data: &Path) -> Result<()> {
    ensure!(
        managed::components(&data.join(FILE), &VIEWS)? == views(source)?,
        "FoY saw rack display differs from the build report"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
