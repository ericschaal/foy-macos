//! Title decisions are data. Only vetted integrations and a pinned player can be selected.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    num::NonZeroUsize,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use unity_integrations::{Packages, foy};
pub use unity_packager::UNITY_2022_3_7F1 as RUNTIME;
use unity_packager::{Assembly, Installation, Inventory, Origin, expected_assemblies};
use unity_port_runtime::{Player, options::Settings};

pub const COMPILER_TOOLS: &str = "compiler/target/release";
pub const FOY_BUILD: &str = "27697416";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub id: String,
    pub product: String,
    pub executable: String,
    pub identifier: String,
    pub unity: String,
    pub build: String,
    pub steam_id: Option<String>,
    pub inventory: PathBuf,
    pub inventory_sha256: String,
    #[serde(skip)]
    pub files: Inventory,
    #[serde(skip)]
    pub managed: BTreeMap<String, Assembly>,
    #[serde(default)]
    pub packages: Packages,
    #[serde(default)]
    pub windows_plugins: Vec<String>,
    #[serde(default)]
    pub shader_backend: unity_packager::ShaderBackend,
    #[serde(default)]
    pub patches: Patches,
    #[serde(default)]
    pub runtime: bool,
    #[serde(default)]
    pub defaults: Defaults,
    #[serde(default)]
    pub gpu_instancer: bool,
    #[serde(default)]
    pub crest: bool,
    pub coop: Option<Coop>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Patches {
    pub auto_lights: bool,
    pub coop: bool,
    pub roof_valleys: bool,
    pub saw_rack: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Memory {
    #[default]
    Game,
    Compact,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Defaults {
    pub jobs: Option<NonZeroUsize>,
    pub memory: Memory,
    pub launcher: bool,
    pub metalfx: bool,
    pub prewarm: bool,
    pub hang_reports: bool,
}

impl Defaults {
    pub fn settings(&self) -> Settings {
        let mut settings = Settings::default();
        settings.metalfx = self.metalfx;
        settings.prewarm = self.prewarm;
        settings.hang_reports = self.hang_reports;
        settings
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coop {
    pub resource: String,
    pub version: String,
    pub assemblies: Vec<String>,
    pub receive_patch_sha256: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WindowsBuild {
    #[serde(alias = "steam_build")]
    build: String,
    files: Inventory,
}

fn leaf(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
}

fn identifier(value: &str) -> bool {
    value.split('.').all(|segment| {
        !segment.is_empty()
            && segment
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
    })
}

impl Profile {
    pub fn draft(path: &Path) -> Result<Self> {
        ensure!(
            path.symlink_metadata()?.is_file(),
            "expected a regular title profile"
        );
        let text = fs::read_to_string(path)?;
        let mut profile: Self =
            toml::from_str(&text).with_context(|| format!("reading {}", path.display()))?;
        profile.validate()?;
        let root = path
            .canonicalize()?
            .parent()
            .context("missing title folder")?
            .to_owned();
        profile.inventory = root.join(&profile.inventory);
        Ok(profile)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let mut profile = Self::draft(path)?;
        let lock = &profile.inventory;
        ensure!(
            lock.canonicalize()? == *lock && lock.is_file(),
            "expected an unlinked title inventory"
        );
        let bytes = fs::read(lock)?;
        ensure!(
            hex::encode(Sha256::digest(&bytes)) == profile.inventory_sha256,
            "inventory checksum mismatch for {}",
            lock.display()
        );
        let inventory: WindowsBuild = serde_json::from_slice(&bytes)?;
        ensure!(
            inventory.build == profile.build,
            "wrong Windows build in inventory"
        );
        profile.files = inventory.files;
        profile.validate_files()?;
        Ok(profile)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            !self.id.is_empty()
                && self.id.len() <= 64
                && self
                    .id
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'),
            "invalid title ID"
        );
        ensure!(
            self.unity == "2022.3.7f1",
            "unsupported Unity player {}",
            self.unity
        );
        ensure!(
            leaf(&self.product) && leaf(&self.executable) && identifier(&self.identifier),
            "invalid product, executable or bundle identifier"
        );
        ensure!(
            !self.build.is_empty()
                && self
                    .build
                    .split('.')
                    .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
            "invalid Windows build number"
        );
        ensure!(
            !self.inventory.as_os_str().is_empty()
                && self
                    .inventory
                    .components()
                    .all(|c| matches!(c, Component::Normal(_))),
            "inventory must be relative to the title folder"
        );
        self.packages.validate()?;
        ensure!(
            self.packages.has_steam() == self.steam_id.is_some(),
            "select Steamworks.NET and a Steam ID together"
        );
        if self.steam_id.is_some() {
            self.player()?.validate()?;
        }
        ensure!(
            !self.runtime || self.packages.has_steam() && self.packages.has_postprocessing(),
            "native runtime requires Steamworks.NET and postprocessing"
        );
        ensure!(
            self.runtime
                || !(self.defaults.launcher
                    || self.defaults.metalfx
                    || self.defaults.prewarm
                    || self.defaults.hang_reports),
            "launcher, MetalFX, warmup and hang report defaults require the native runtime"
        );
        if self.patches.coop {
            self.receive_patch()?;
        }
        if self.patches.auto_lights || self.patches.roof_valleys || self.patches.saw_rack {
            ensure!(
                self.steam_id.as_deref() == Some("1967630") && self.build == FOY_BUILD,
                "FoY patches require Fountain of Youth build {FOY_BUILD}"
            );
        }
        if let Some(coop) = &self.coop {
            ensure!(
                leaf(&coop.resource)
                    && !coop.version.trim().is_empty()
                    && !coop.assemblies.is_empty()
                    && coop
                        .assemblies
                        .iter()
                        .all(|s| leaf(s) && s.ends_with(".dll"))
                    && coop.assemblies.iter().collect::<BTreeSet<_>>().len()
                        == coop.assemblies.len(),
                "invalid co-op resource, version or protected assemblies"
            );
        }
        Ok(())
    }

    fn validate_files(&mut self) -> Result<()> {
        let data = format!("{}_Data/", self.product);
        ensure!(
            self.files.contains_key(&format!("{}.exe", self.product))
                && self
                    .files
                    .contains_key(&format!("{data}globalgamemanagers")),
            "inventory does not describe this player"
        );
        self.packages
            .validate_inventory(&self.product, &self.files)?;
        let prefix = format!("{data}Plugins/");
        let mut plugins: Vec<_> = self
            .files
            .keys()
            .filter_map(|path| path.strip_prefix(&prefix)?.rsplit('/').next())
            .collect();
        plugins.sort_unstable();
        self.windows_plugins.sort_unstable();
        ensure!(
            plugins == self.windows_plugins,
            "review the Windows plug-ins omitted by this port: {plugins:?}"
        );
        let prefix = format!("{data}Managed/");
        let mut originals = BTreeMap::new();
        for (path, (_, digest)) in &self.files {
            if let Some(name) = path.strip_prefix(&prefix) {
                ensure!(
                    leaf(name) && name.ends_with(".dll"),
                    "unexpected managed input {path}"
                );
                originals.insert(name.to_owned(), digest.to_string());
            }
        }
        ensure!(
            !originals.is_empty(),
            "expected a Unity Mono assembly inventory"
        );
        self.managed =
            expected_assemblies(originals, RUNTIME.inventory, self.packages.assemblies())?;
        if self.patches.saw_rack {
            crate::saw_rack::assembly(self)?;
        }
        if self.patches.auto_lights {
            self.auto_lights_patch()?;
        }
        if let Some(coop) = &self.coop {
            if let Some(hash) = &coop.receive_patch_sha256 {
                ensure!(
                    hex::decode(hash).is_ok_and(|bytes| bytes.len() == 32)
                        && !self.managed.contains_key(foy::COOP.dll),
                    "invalid co-op patch pin or conflicting player assembly"
                );
            }
            for name in &coop.assemblies {
                ensure!(
                    self.managed
                        .get(name)
                        .is_some_and(|a| a.source == Origin::Original),
                    "missing or replaced network-critical assembly {name}"
                );
            }
        }
        Ok(())
    }

    pub fn auto_lights_patch(&self) -> Result<Assembly> {
        ensure!(
            self.patches.auto_lights && !self.managed.contains_key(foy::AUTO_LIGHTS.dll),
            "unexpected automatic lights patch or conflicting player assembly"
        );
        Ok(Assembly {
            source: Origin::Rebuilt,
            sha256: "224eec7f9906241d1c6f18f791a84f60fef1a2314d2dc9d97d8ab0a7a2a081cd".into(),
        })
    }

    pub fn receive_patch(&self) -> Result<Assembly> {
        let sha256 = self
            .coop
            .as_ref()
            .and_then(|c| c.receive_patch_sha256.clone())
            .context("patches.coop requires receive_patch_sha256 under [coop]")?;
        Ok(Assembly {
            source: Origin::Rebuilt,
            sha256,
        })
    }

    pub fn app(&self) -> String {
        format!("{}.app", self.product)
    }

    pub fn build_field(&self) -> &'static str {
        if self.steam_id.is_some() {
            "steam_build"
        } else {
            "build"
        }
    }

    pub fn converter(&self) -> String {
        format!("{}-mac", self.id)
    }

    pub fn player(&self) -> Result<Player<'_>> {
        Ok(Player {
            product: &self.product,
            executable: &self.executable,
            identifier: &self.identifier,
            steam_id: self.steam_id.as_deref().context("missing Steam ID")?,
        })
    }

    pub fn inspect(&self, input: &Path, full: bool) -> Result<Installation> {
        let source = Installation::inspect(input, &self.product, &self.files, full)?;
        if let Some(id) = &self.steam_id {
            let acf = source.root.join(format!("steamapps/appmanifest_{id}.acf"));
            if acf.try_exists()? || acf.is_symlink() {
                ensure!(
                    acf.canonicalize()? == acf
                        && acf.is_file()
                        && acf.metadata()?.len() <= 1_048_576,
                    "linked or invalid Steam manifest"
                );
                check_manifest(&fs::read_to_string(acf)?, id, &self.build)?;
            }
        }
        Ok(source)
    }
}

fn check_manifest(acf: &str, id: &str, build: &str) -> Result<()> {
    for (field, expected) in [("appid", id), ("buildid", build)] {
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
pub fn test_profile() -> Profile {
    toml::from_str(
        r#"
        id = "example"
        product = "Example Island"
        executable = "Sample"
        identifier = "local.test.island"
        steam_id = "42"
        unity = "2022.3.7f1"
        build = "123"
        inventory = "inventory.json"
        inventory_sha256 = "unused"
        runtime = true
        [packages]
        steamworks = "20.1.0"
        postprocessing = "3.0.1"
    "#,
    )
    .unwrap_or_else(|error| panic!("invalid test profile: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_controls_build_and_initial_player_settings() -> Result<()> {
        let mut p = test_profile();
        assert_eq!(p.defaults.memory, Memory::Game);
        assert_eq!(p.defaults.settings(), Settings::default());
        assert!(
            !p.patches.auto_lights
                && !p.patches.coop
                && !p.patches.roof_valleys
                && !p.patches.saw_rack
        );
        p.defaults = toml::from_str(
            r#"
            jobs = 2
            memory = "compact"
            launcher = true
            metalfx = true
            prewarm = true
            hang_reports = true
        "#,
        )?;
        p.validate()?;
        assert_eq!(p.defaults.jobs, NonZeroUsize::new(2));
        assert_eq!(p.defaults.memory, Memory::Compact);
        let settings = p.defaults.settings();
        assert!(
            p.defaults.launcher && settings.metalfx && settings.prewarm && settings.hang_reports
        );
        Ok(())
    }

    #[test]
    fn rejects_ambiguous_build_ids() {
        let manifest = "\"appid\"\t\"42\"\n\"buildid\"\t\"123\"";
        assert!(check_manifest(manifest, "42", "123").is_ok());
        assert!(check_manifest(&format!("{manifest}\n\"buildid\" \"0\""), "42", "123").is_err());
    }

    #[test]
    fn protected_assemblies_must_survive_the_platform_switch() -> Result<()> {
        let mut p = test_profile();
        p.steam_id = None;
        p.runtime = false;
        p.packages = Packages::default();
        p.files = serde_json::from_value(serde_json::json!({
            "Example Island.exe":[1,"00".repeat(32)],
            "Example Island_Data/globalgamemanagers":[1,"01".repeat(32)]
        }))?;
        assert!(p.validate_files().is_err());
        for name in ["Network.dll", "UnityEngine.CoreModule.dll"] {
            p.files.insert(
                format!("Example Island_Data/Managed/{name}"),
                serde_json::from_value(serde_json::json!([1, "ab".repeat(32)]))?,
            );
        }
        let protect = |name: &str| {
            Some(Coop {
                resource: "version".into(),
                version: "v1".into(),
                assemblies: vec![name.into()],
                receive_patch_sha256: None,
            })
        };
        p.coop = protect("Network.dll");
        p.validate_files()?;
        p.coop = protect("UnityEngine.CoreModule.dll");
        assert!(
            p.validate_files()
                .is_err_and(|e| e.to_string().contains("network-critical"))
        );
        Ok(())
    }

    #[test]
    fn validates_profile_paths_and_feature_dependencies() -> Result<()> {
        test_profile().validate()?;
        let mut p = test_profile();
        p.patches.roof_valleys = true;
        assert!(p.validate().is_err());
        let mut p = test_profile();
        p.executable = "../other".into();
        assert!(p.validate().is_err());
        let mut p = test_profile();
        p.inventory = "/tmp/wrong".into();
        assert!(p.validate().is_err());
        let mut p = test_profile();
        p.id = "../title".into();
        assert!(p.validate().is_err());
        let mut p = test_profile();
        p.packages = Packages::default();
        p.steam_id = None;
        assert!(p.validate().is_err());
        p.runtime = false;
        p.validate()?;
        p.defaults.launcher = true;
        assert!(p.validate().is_err());
        p.defaults.launcher = false;
        p.patches.coop = true;
        assert!(p.validate().is_err());
        Ok(())
    }
}
