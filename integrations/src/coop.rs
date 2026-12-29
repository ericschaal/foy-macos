//! Opt-in co-op synchronization for the Mac player.
use std::{collections::BTreeMap, fs, path::Path};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use unity_packager::{run, verify};

pub const DLL: &str = "FoyCoop.dll";
const SCRIPTS: &str = "ScriptingAssemblies.json";
const HOOKS: &str = "RuntimeInitializeOnLoads.json";

// Recreate the exact startup files from the verified Windows input during readback.
pub fn startup(data: &Path) -> Result<BTreeMap<&'static str, Vec<u8>>> {
    let mut scripts: Value = serde_json::from_slice(&fs::read(data.join(SCRIPTS))?)?;
    let mut hooks: Value = serde_json::from_slice(&fs::read(data.join(HOOKS))?)?;
    let names = scripts["names"]
        .as_array()
        .context("missing script names")?;
    ensure!(
        names.len()
            == scripts["types"]
                .as_array()
                .context("missing script types")?
                .len()
            && !names.iter().any(|name| name == DLL),
        "unexpected co-op script inventory"
    );
    for (field, entry) in [("names", json!(DLL)), ("types", json!(16))] {
        scripts[field]
            .as_array_mut()
            .context("invalid script list")?
            .push(entry);
    }
    let root = hooks["root"]
        .as_array_mut()
        .context("missing startup callbacks")?;
    ensure!(
        !root.iter().any(|h| h["assemblyName"] == "FoyCoop"),
        "duplicate co-op callback"
    );
    root.push(json!({
        "assemblyName":"FoyCoop", "nameSpace":"FoyCoop", "className":"ReceivePump",
        "methodName":"Boot", "loadTypes":1, "isUnityClass":false
    }));
    Ok(BTreeMap::from([
        (SCRIPTS, serde_json::to_vec(&scripts)?),
        (HOOKS, serde_json::to_vec(&hooks)?),
    ]))
}

pub fn build(root: &Path, runtime: &Path, data: &Path, sha256: &str) -> Result<()> {
    let managed = data.join("Managed");
    let dll = managed.join(DLL);
    ensure!(!dll.try_exists()?, "the player already supplies {DLL}");
    let files = startup(data)?;
    let mut command = super::compiler(runtime);
    command
        .current_dir(&managed)
        .args(["-warnaserror+", "-target:library", "-out:FoyCoop.dll"]);
    for name in [
        "mscorlib",
        "System",
        "System.Core",
        "netstandard",
        "UnityEngine.CoreModule",
        "UnityEngine.PhysicsModule",
        "Photon.Realtime",
        "PhotonClient",
        "Assembly-CSharp",
    ] {
        command.arg(format!("-r:{name}.dll"));
    }
    let src = root.join("integrations/packages/coop");
    run(command
        .arg(src.join("ReceivePump.cs"))
        .arg(src.join("SceneSender.cs"))
        .arg(src.join("RestCheck.cs"))
        .arg(src.join("BedExit.cs"))
        .arg(src.join("JoinPacing.cs"))
        .arg(src.join("PendingSupports.cs"))
        .arg(src.join("ScenePacket.cs"))
        .arg(src.join("SceneQueue.cs"))
        .arg(src.join("SceneStream.cs")))?;
    verify(&dll, sha256)?;
    for (name, bytes) in files {
        fs::write(data.join(name), bytes)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_startup_order_and_reject_duplicate_registration() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let data = temp.path();
        fs::write(data.join(SCRIPTS), r#"{"names":["Game.dll"],"types":[16]}"#)?;
        fs::write(data.join(HOOKS), r#"{"root":[{"assemblyName":"Game"}]}"#)?;
        let added = startup(data)?;
        let scripts: Value = serde_json::from_slice(&added[SCRIPTS])?;
        let hooks: Value = serde_json::from_slice(&added[HOOKS])?;
        assert_eq!(scripts, json!({"names":["Game.dll",DLL],"types":[16,16]}));
        assert_eq!(hooks["root"][0], json!({"assemblyName":"Game"}));
        assert_eq!(hooks["root"][1]["methodName"], "Boot");
        fs::write(data.join(HOOKS), &added[HOOKS])?;
        assert!(startup(data).is_err());
        Ok(())
    }
}
