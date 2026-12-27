//! Opt-in Unity packages built from verified sources. Only the private staging
//! directory's `Contents` subtree goes into a player.
mod checks;
pub mod coop;
mod scripts;
mod steam;
mod unity;

use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use unity_packager::{Inventory, run};
use walkdir::WalkDir;

/// Exact upstream versions. Omit a package to keep it out of the overlay.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Packages {
    steamworks: Option<String>,
    textmeshpro: Option<String>,
    input_system: Option<String>,
    postprocessing: Option<String>,
}

struct Build<'a> {
    recipes: PathBuf,
    vendor: PathBuf,
    cache: &'a Path,
    runtime: &'a Path,
    data: &'a Path,
    stage: &'a Path,
    managed: PathBuf,
    notices: PathBuf,
    offline: bool,
}

impl Packages {
    pub fn has_steam(&self) -> bool {
        self.steamworks.is_some()
    }

    pub fn has_postprocessing(&self) -> bool {
        self.postprocessing.is_some()
    }

    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(version) = &self.steamworks {
            ensure!(
                version == steam::VERSION,
                "unsupported Steamworks.NET {version}, expected {}",
                steam::VERSION
            );
        }
        unity::validate(self)
    }

    /// Catch incompatible selections before fetching the runtime or source packages.
    pub fn validate_inventory(&self, product: &str, files: &Inventory) -> Result<()> {
        self.validate()?;
        let require = |relative: &str| {
            let name = format!("{product}_Data/{relative}");
            files
                .get(&name)
                .with_context(|| format!("missing package input {name}"))
        };
        for (dll, expected) in unity::originals(self) {
            let (_, actual) = require(&format!("Managed/{dll}"))?;
            ensure!(
                actual.to_string() == expected,
                "incompatible Windows package {dll}"
            );
        }
        if self.has_steam() {
            require(&format!("Managed/{}", steam::assembly().0))?;
            require(steam::WINDOWS_DLL)?;
        }
        Ok(())
    }

    /// Keep the compiler's capability tag in sync with the pinned renderer.
    pub fn shader_profile(&self, root: &Path) -> Result<Option<PathBuf>> {
        self.validate()?;
        if !self.has_postprocessing() {
            return Ok(None);
        }
        let profile = root.join("integrations/packages/postprocessing/profile.json");
        ensure!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(&profile)?)?
                == serde_json::from_str::<serde_json::Value>(include_str!(
                    "../packages/postprocessing/profile.json"
                ))?,
            "shader profile changed since the integrations were built"
        );
        Ok(Some(profile))
    }

    pub fn build(
        &self,
        root: &Path,
        cache: &Path,
        runtime: &Path,
        data: &Path,
        stage: &Path,
        offline: bool,
    ) -> Result<()> {
        self.validate()?;
        if self.is_empty() {
            return Ok(());
        }
        let stage = std::path::absolute(stage)?;
        let resources = stage.join("Contents/Resources");
        let build = Build {
            recipes: root.join("integrations/packages"),
            vendor: root.join("integrations/vendor"),
            cache,
            runtime,
            data,
            stage: &stage,
            offline,
            managed: resources.join("Data/Managed"),
            notices: resources.join("Notices"),
        };
        fs::create_dir_all(&build.managed)?;
        fs::create_dir_all(&build.notices)?;
        unity::build(self, &build).context("Unity managed packages")?;
        if self.has_steam() {
            steam::build(&build).context("Steamworks.NET")?;
        }
        Ok(())
    }

    pub fn verify_installed(&self, contents: &Path) -> Result<serde_json::Value> {
        self.validate()?;
        let mut report = unity::installed(self, contents)?;
        if self.has_steam() {
            report["steam"] = steam::installed(contents)?;
        }
        Ok(report)
    }

    pub fn assemblies(&self) -> BTreeMap<String, String> {
        unity::assemblies(self)
            .chain(self.has_steam().then(steam::assembly))
            .collect()
    }
}

fn compiler(runtime: &Path) -> Command {
    let mut compiler = Command::new("dotnet");
    compiler
        .args(["--roll-forward", "Major"])
        .arg(runtime.join("roslyn/csc.dll"))
        .args([
            "-nologo",
            "-noconfig",
            "-nostdlib+",
            "-langversion:9.0",
            "-optimize+",
            "-deterministic+",
        ]);
    compiler
}

impl Build<'_> {
    fn compile(
        &self,
        output: &Path,
        sources: &[PathBuf],
        refs: &[PathBuf],
        symbols: Option<&str>,
        options: &[&str],
    ) -> Result<()> {
        fn option(prefix: &str, path: &Path) -> OsString {
            let mut arg = OsString::from(prefix);
            arg.push(path);
            arg
        }

        let mut compiler = compiler(self.runtime);
        compiler.args(options);
        if let Some(symbols) = symbols {
            compiler
                .arg("-target:library")
                .arg(format!("-define:{symbols}"));
        } else {
            compiler.arg("-target:exe");
        }
        run(compiler
            .arg(option("-out:", output))
            .args(refs.iter().map(|p| option("-r:", p)))
            .args(sources))
        .with_context(|| format!("compiling {}", output.display()))
    }
}

/// Use full relative strings as keys. Git sorts the entire byte sequence, which
/// can differ from Path ordering when one of the source folders shares a prefix.
fn sources(root: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let mut files = BTreeMap::new();
    for entry in WalkDir::new(root) {
        let entry = entry?;
        let path = entry.path();
        ensure!(
            !entry.file_type().is_symlink(),
            "linked package source {}",
            path.display()
        );
        if entry.file_type().is_file() && path.extension().is_some_and(|ext| ext == "cs") {
            let name = path
                .strip_prefix(root)?
                .to_str()
                .context("non-UTF8 package source")?;
            files.insert(name.to_owned(), path.to_owned());
        }
    }
    ensure!(!files.is_empty(), "no C# sources in {}", root.display());
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn no_packages_needs_no_files_or_tools() -> Result<()> {
        let pins: Packages = serde_json::from_value(json!({}))?;
        let root = tempfile::tempdir()?;
        let missing = root.path().join("missing");
        pins.build(&missing, &missing, &missing, &missing, &missing, true)?;
        assert!(pins.is_empty() && pins.assemblies().is_empty());
        assert!(pins.shader_profile(&missing)?.is_none());
        assert_eq!(pins.verify_installed(&missing)?, json!({}));
        assert!(!missing.exists());
        Ok(())
    }

    #[test]
    fn renderer_rejects_a_mismatched_shader_profile() -> Result<()> {
        let pins: Packages = serde_json::from_value(json!({"postprocessing": "3.0.1"}))?;
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .context("missing kit")?;
        let profile = pins.shader_profile(root)?.context("missing profile")?;
        let temp = tempfile::tempdir()?;
        let file = temp.path().join(profile.strip_prefix(root)?);
        fs::create_dir_all(file.parent().context("missing parent")?)?;
        fs::write(file, "{}")?;
        assert!(pins.shader_profile(temp.path()).is_err());
        Ok(())
    }

    #[test]
    fn only_selected_recipes_supply_replacement_assemblies() -> Result<()> {
        for (name, version, assembly) in [
            ("textmeshpro", "3.0.6", "Unity.TextMeshPro.dll"),
            ("input_system", "1.6.3", "Unity.InputSystem.dll"),
            (
                "postprocessing",
                "3.0.1",
                "Unity.Postprocessing.Runtime.dll",
            ),
            ("steamworks", "20.1.0", "com.rlabrecque.steamworks.net.dll"),
        ] {
            let pins: Packages = serde_json::from_value(json!({name: version}))?;
            pins.validate()?;
            assert_eq!(
                pins.assemblies().into_keys().collect::<Vec<_>>(),
                [assembly]
            );
            assert_eq!(pins.has_steam(), name == "steamworks");
            assert_eq!(pins.has_postprocessing(), name == "postprocessing");
            let wrong: Packages = serde_json::from_value(json!({name: "latest"}))?;
            assert!(wrong.validate().is_err());
        }
        assert!(serde_json::from_value::<Packages>(json!({"unknown": "1"})).is_err());
        Ok(())
    }

    #[test]
    fn partial_profile_preserves_unselected_dlls_and_rejects_mismatched_input() -> Result<()> {
        use unity_packager::{Origin, UNITY_2022_3_7F1, expected_assemblies};
        let pins: Packages = serde_json::from_value(json!({"input_system": "1.6.3"}))?;
        let input = "Unity.InputSystem.dll";
        let text = "Unity.TextMeshPro.dll";
        let files = BTreeMap::from([
            (input.to_owned(), "input".into()),
            (text.to_owned(), "text".into()),
        ]);
        let records = expected_assemblies(files, UNITY_2022_3_7F1.inventory, pins.assemblies())?;
        assert_eq!(records[input].source, Origin::Rebuilt);
        assert_eq!(records[text].source, Origin::Original);
        assert_eq!(records[text].sha256, "text");

        let temp = tempfile::tempdir()?;
        let root = temp.path();
        fs::create_dir(root.join("Managed"))?;
        let original = root.join("Managed").join(input);
        fs::write(&original, b"wrong version")?;
        let stage = root.join("stage");
        let error = pins
            .build(root, root, root, root, &stage, true)
            .err()
            .context("accepted a different DLL")?;
        assert!(format!("{error:#}").contains("expected SHA-256"));
        assert_eq!(fs::read(original)?, b"wrong version");
        assert!(
            !stage
                .join("Contents/Resources/Data/Managed")
                .join(input)
                .exists()
        );
        Ok(())
    }

    #[test]
    fn inventory_must_cover_only_the_selected_package_inputs() -> Result<()> {
        let pins: Packages = serde_json::from_value(json!({"textmeshpro": "3.0.6"}))?;
        let (dll, hash) = unity::originals(&pins).next().context("missing recipe")?;
        let name = format!("Example_Data/Managed/{dll}");
        let mut files: Inventory = serde_json::from_value(json!({name.clone(): [1, hash]}))?;
        pins.validate_inventory("Example", &files)?;
        assert!(pins.validate_inventory("Other", &files).is_err());
        files = serde_json::from_value(json!({name: [1, "00".repeat(32)]}))?;
        assert!(pins.validate_inventory("Example", &files).is_err());
        let steam: Packages = serde_json::from_value(json!({"steamworks": "20.1.0"}))?;
        assert!(steam.validate_inventory("Example", &files).is_err());
        let entry = serde_json::from_value(json!([1, hash]))?;
        files.insert(
            "Example_Data/Managed/com.rlabrecque.steamworks.net.dll".into(),
            entry,
        );
        assert!(steam.validate_inventory("Example", &files).is_err());
        files.insert("Example_Data/Plugins/x86_64/steam_api64.dll".into(), entry);
        steam.validate_inventory("Example", &files)?;
        Ok(())
    }
}
