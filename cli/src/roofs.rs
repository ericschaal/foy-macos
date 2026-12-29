//! FoY build 27436499. Both 45° roof tiers share the same placement box.
use std::{collections::BTreeMap, path::Path};

use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
use unity_serialized::{managed, replace_objects};

pub const FILE: &str = "resources.assets";
// HOUSE_T1_ROOF_45 and HOUSE_T2_ROOF_45, in that order.
const BOUNDS: [i64; 2] = [92162, 85863];
const ORIGINAL: [&str; 2] = [
    "38a5473bfa9bebb0791017893af97c29c61c20a4410e1219db4bae06ff4d6af6",
    "7e66716d3c607190948bea62f1be0ffa56c01cfdc7df3c17002c2bf6880969f4",
];
// Model.Entities.AABB stores Min and Max in XYZ order after a 32-byte header.
const MIN_Z: std::ops::Range<usize> = 40..44;
const STOCK: f32 = -2.15;
// An unfinished opposite slope needs 15.7 cm more clearance. Allow 2.3 cm for snap drift.
const VALLEY: f32 = -1.97;

fn bounds(data: &Path, patched: bool) -> Result<BTreeMap<i64, Vec<u8>>> {
    let mut records = managed::components(&data.join(FILE), &BOUNDS)?;
    for (id, hash) in BOUNDS.into_iter().zip(ORIGINAL) {
        let bytes = &records[&id];
        ensure!(
            bytes.len() == 56
                && bytes[MIN_Z] == STOCK.to_le_bytes()
                && hex::encode(Sha256::digest(bytes)) == hash,
            "unexpected FoY roof placement bounds {id}"
        );
    }
    if patched {
        for bytes in records.values_mut() {
            bytes[MIN_Z].copy_from_slice(&VALLEY.to_le_bytes());
        }
    }
    Ok(records)
}

pub fn apply(data: &Path) -> Result<()> {
    replace_objects(&data.join(FILE), &bounds(data, true)?)
}

pub fn verify(source: &Path, data: &Path, patched: bool) -> Result<()> {
    ensure!(
        managed::components(&data.join(FILE), &BOUNDS)? == bounds(source, patched)?,
        "FoY roof placement bounds differ from the build report"
    );
    Ok(())
}

#[test]
#[ignore = "requires a verified Windows install"]
fn roof_valleys_preserve_the_ridge_and_reject_unexpected_inputs() -> Result<()> {
    use std::{fs, path::PathBuf};
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let windows =
        root.join(std::env::var_os("UNITY_PORT_GAME_DIR").unwrap_or_else(|| "game".into()));
    let source = windows.join("Survival Fountain of Youth_Data");
    let staged = tempfile::tempdir()?;
    let asset = staged.path().join(FILE);
    fs::copy(source.join(FILE), &asset)?;
    let before = bounds(&source, false)?;
    verify(&source, staged.path(), false)?;
    assert!(verify(&source, staged.path(), true).is_err());
    apply(staged.path())?;
    verify(&source, staged.path(), true)?;
    assert!(verify(&source, staged.path(), false).is_err());
    let after = managed::components(&asset, &BOUNDS)?;
    for (id, mut bytes) in after {
        let low = f32::from_le_bytes(bytes[MIN_Z].try_into()?);
        // Project the authored bounds origin (y=0.37, z=-1) onto the 45° slope.
        let from_socket = (4.0 + 0.37 - 1.0) / 2.0_f32.sqrt() + low;
        assert!((0.40..0.42).contains(&from_socket));
        bytes[MIN_Z].copy_from_slice(&STOCK.to_le_bytes());
        assert_eq!(bytes, before[&id]);
    }
    assert!(apply(staged.path()).is_err());
    Ok(())
}
