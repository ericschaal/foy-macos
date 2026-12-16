use std::{fs, path::Path};

use anyhow::{Result, ensure};
use serde::Deserialize;
pub use unity_packager::UNITY_2022_3_7F1 as RUNTIME;
use unity_packager::{Installation, Inventory};

pub const ADAPTER: &str = "titles/foy";
pub const COMPILER_TOOLS: &str = "compiler/target/release";
pub const PRODUCT: &str = "Survival Fountain of Youth";
pub const EXECUTABLE: &str = "FountainOfYouth";
pub const IDENTIFIER: &str = "local.foy.prototype";
pub const STEAM_ID: &str = "1967630";
pub const BUILD: &str = "26728037";
pub const PHOTON: &str = "Coop_1842";
pub const UNITY: &str = "2022.3.7f1";
pub const LOCK: &[u8] = include_bytes!("../checksums/windows-26728037.json");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SteamBuild {
    steam_build: String,
    files: Inventory,
}

pub fn inventory() -> Result<Inventory> {
    let lock: SteamBuild = serde_json::from_slice(LOCK)?;
    ensure!(lock.steam_build == BUILD, "wrong Steam build in inventory");
    Ok(lock.files)
}

pub fn inspect(input: &Path, full: bool) -> Result<Installation> {
    let source = Installation::inspect(input, PRODUCT, &inventory()?, full)?;
    let acf = source
        .root
        .join(format!("steamapps/appmanifest_{STEAM_ID}.acf"));
    if acf.try_exists()? || acf.is_symlink() {
        ensure!(
            acf.canonicalize()? == acf && acf.is_file() && acf.metadata()?.len() <= 1_048_576,
            "linked or invalid Steam manifest"
        );
        check_manifest(&fs::read_to_string(acf)?)?;
    }
    Ok(source)
}

fn check_manifest(acf: &str) -> Result<()> {
    for (field, expected) in [("appid", STEAM_ID), ("buildid", BUILD)] {
        let found = acf
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                (fields.next()?.trim_matches('"') == field)
                    .then(|| fields.next().unwrap_or("").trim_matches('"'))
            })
            .collect::<Vec<_>>();
        ensure!(found == [expected], "expected Steam {field} {expected}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_ambiguous_build_ids() {
        let manifest = format!("\"appid\"\t\"{STEAM_ID}\"\n\"buildid\"\t\"{BUILD}\"");
        assert!(check_manifest(&manifest).is_ok());
        assert!(check_manifest(&format!("{manifest}\n\"buildid\" \"0\"")).is_err());
    }
}
