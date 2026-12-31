//! Independent FoY scripts loaded before the first scene.
use std::{collections::BTreeMap, fs, path::Path};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use unity_packager::{run, verify};

const SCRIPTS: &str = "ScriptingAssemblies.json";
const HOOKS: &str = "RuntimeInitializeOnLoads.json";

#[derive(Clone, Copy)]
pub struct Patch {
    pub dll: &'static str,
    class: &'static str,
    sources: &'static [&'static str],
}

pub const COOP: Patch = Patch {
    dll: "FoyCoop.dll",
    class: "ReceivePump",
    sources: &[
        "coop/ReceivePump.cs",
        "coop/SceneSender.cs",
        "coop/RestCheck.cs",
        "coop/BedExit.cs",
        "coop/JoinPacing.cs",
        "coop/PendingSupports.cs",
        "coop/ScenePacket.cs",
        "coop/SceneQueue.cs",
        "coop/SceneStream.cs",
    ],
};

pub const AUTO_LIGHTS: Patch = Patch {
    dll: "FoyAutoLights.dll",
    class: "AutoLights",
    sources: &["lights/AutoLights.cs"],
};

// Recreate the exact startup files from the verified Windows input during readback.
pub fn startup(data: &Path, patches: &[Patch]) -> Result<BTreeMap<&'static str, Vec<u8>>> {
    if patches.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut scripts: Value = serde_json::from_slice(&fs::read(data.join(SCRIPTS))?)?;
    let mut hooks: Value = serde_json::from_slice(&fs::read(data.join(HOOKS))?)?;
    let root = hooks
        .get_mut("root")
        .and_then(Value::as_array_mut)
        .context("missing startup callbacks")?;
    for patch in patches {
        let name = patch.dll.trim_end_matches(".dll");
        let names = scripts
            .get_mut("names")
            .and_then(Value::as_array_mut)
            .context("missing script names")?;
        ensure!(
            !names.iter().any(|n| n == patch.dll)
                && !root.iter().any(|h| h["assemblyName"] == name),
            "duplicate {name} registration"
        );
        names.push(json!(patch.dll));
        let count = names.len();
        let types = scripts
            .get_mut("types")
            .and_then(Value::as_array_mut)
            .context("missing script types")?;
        types.push(json!(16));
        ensure!(count == types.len(), "unexpected script inventory");
        root.push(json!({
            "assemblyName":name, "nameSpace":name, "className":patch.class,
            "methodName":"Boot", "loadTypes":1, "isUnityClass":false
        }));
    }
    Ok(BTreeMap::from([
        (SCRIPTS, serde_json::to_vec(&scripts)?),
        (HOOKS, serde_json::to_vec(&hooks)?),
    ]))
}

impl Patch {
    pub fn build(self, root: &Path, runtime: &Path, data: &Path, sha256: &str) -> Result<()> {
        let managed = data.join("Managed");
        let dll = managed.join(self.dll);
        ensure!(
            !dll.try_exists()?,
            "the player already supplies {}",
            self.dll
        );
        let files = startup(data, &[self])?;
        let mut command = super::compiler(runtime);
        command
            .current_dir(&managed)
            .args(["-warnaserror+", "-target:library"])
            .arg(format!("-out:{}", self.dll));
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
        let src = root.join("integrations/packages");
        run(command.args(self.sources.iter().map(|file| src.join(file))))?;
        verify(&dll, sha256)?;
        for (name, bytes) in files {
            fs::write(data.join(name), bytes)?;
        }
        Ok(())
    }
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
        assert!(startup(data, &[])?.is_empty());
        let solo = startup(data, &[AUTO_LIGHTS])?;
        let hooks: Value = serde_json::from_slice(&solo[HOOKS])?;
        assert_eq!(
            hooks["root"][1],
            json!({
                "assemblyName":"FoyAutoLights", "nameSpace":"FoyAutoLights", "className":"AutoLights",
                "methodName":"Boot", "loadTypes":1, "isUnityClass":false
            })
        );
        let added = startup(data, &[COOP, AUTO_LIGHTS])?;
        let scripts: Value = serde_json::from_slice(&added[SCRIPTS])?;
        let hooks: Value = serde_json::from_slice(&added[HOOKS])?;
        assert_eq!(
            scripts,
            json!({"names":["Game.dll",COOP.dll,AUTO_LIGHTS.dll],"types":[16,16,16]})
        );
        assert_eq!(hooks["root"][0], json!({"assemblyName":"Game"}));
        assert_eq!(hooks["root"][1]["className"], "ReceivePump");
        assert_eq!(hooks["root"][2]["className"], "AutoLights");
        assert_eq!(hooks["root"][2]["methodName"], "Boot");
        let coop = startup(data, &[COOP])?;
        for (name, bytes) in coop {
            fs::write(data.join(name), bytes)?;
        }
        assert_eq!(startup(data, &[AUTO_LIGHTS])?, added);
        assert!(startup(data, &[COOP]).is_err());
        fs::write(data.join(HOOKS), &added[HOOKS])?;
        assert!(startup(data, &[AUTO_LIGHTS]).is_err());
        fs::write(data.join(HOOKS), r#"{"root":[]}"#)?;
        fs::write(data.join(SCRIPTS), r#"{"names":["Game.dll"],"types":[]}"#)?;
        assert!(startup(data, &[AUTO_LIGHTS]).is_err());
        Ok(())
    }
}
