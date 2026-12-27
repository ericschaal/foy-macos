//! Pinned Unity Package Manager sources and version-specific changes.
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use unity_packager::{copy, fetch, run, sha256, sign, verify, verify_signature};

use super::{
    Build, Packages, checks,
    scripts::{Script, Scripts},
    sources,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Text,
    Input,
    Post,
}

struct Package {
    kind: Kind,
    folder: &'static str,
    name: &'static str,
    version: &'static str,
    archive_sha: &'static str,
    source: &'static str,
    namespace: &'static str,
    assembly: &'static str,
    windows_sha: &'static str,
    mac_sha: &'static str,
    license: &'static str,
    symbols: &'static str,
    patches: &'static [&'static str],
    additions: &'static [&'static str],
}

// Exact output pins lock the previously audited API, IL, and MonoScript tables.
// Any edits to patches, definitions or ordering require another package review.
const TEXT: Package = Package {
    kind: Kind::Text,
    folder: "text",
    name: "com.unity.textmeshpro",
    version: "3.0.6",
    archive_sha: "1ce172027b906a30be33cefe7b2ee46e1c8d35f729359b8b9785fc120d57b637",
    source: "Scripts/Runtime",
    namespace: "TMPro|",
    assembly: "Unity.TextMeshPro.dll",
    windows_sha: "0ad11f1aace6c067aec59b299a917e9551e057dd955acb69ec07457ff6ad5932",
    mac_sha: "59d04fb78888d12455559594d44a128c4a21f7ddfa466779fd38d1f95c3ec1e5",
    license: "TextMeshPro.md",
    symbols: "UNITY_2018_2_OR_NEWER,UNITY_2018_3_OR_NEWER,UNITY_2018_4_OR_NEWER,\
              UNITY_2019_1_OR_NEWER,UNITY_2019_3_OR_NEWER,UNITY_2019_4_OR_NEWER,\
              UNITY_2020_2_OR_NEWER,ENABLE_INPUT_SYSTEM",
    patches: &["active-quads.patch"],
    additions: &["ActiveQuadIndices.cs"],
};

const INPUT: Package = Package {
    kind: Kind::Input,
    folder: "input",
    name: "com.unity.inputsystem",
    version: "1.6.3",
    archive_sha: "dede58a7e193961117c84eb7a8a2cd159723dfac353289fb80a59f07275d3f3a",
    source: "InputSystem",
    namespace: "UnityEngine.InputSystem|",
    assembly: "Unity.InputSystem.dll",
    windows_sha: "ea919fe48b3645605ecfde34b8aeeae7b5d3b17d5742c70eda3aa35afcec2ada",
    mac_sha: "88f7c0252e39b6e42f255f693f5a27e6d7be7018d542d2797618925b87853c66",
    license: "InputSystem.md",
    symbols: "UNITY_2020_2_OR_NEWER,UNITY_2021_1_OR_NEWER,UNITY_2021_2_OR_NEWER,UNITY_2022_3_OR_NEWER,\
              UNITY_64,UNITY_STANDALONE,ENABLE_INPUT_SYSTEM,ENABLE_VR,UNITY_INPUT_SYSTEM_ENABLE_VR,\
              UNITY_INPUT_SYSTEM_ENABLE_XR,UNITY_INPUT_SYSTEM_ENABLE_PHYSICS,UNITY_INPUT_SYSTEM_ENABLE_PHYSICS2D,\
              UNITY_INPUT_SYSTEM_ENABLE_UI,UNITY_STANDALONE_OSX",
    patches: &["xbox-paths.patch"],
    additions: &[],
};

const METALFX: &str = "PlugIns/UnityPortMetalFX.bundle";

const POST: Package = Package {
    kind: Kind::Post,
    folder: "postprocessing",
    name: "com.unity.postprocessing",
    version: "3.0.1",
    archive_sha: "15c7fbc933f14ebc1b04b3eb2e7c77f9089f92d5a01a7ce01a4a614950fa1fb1",
    source: "PostProcessing/Runtime",
    namespace: "UnityEngine.Rendering.PostProcessing|",
    assembly: "Unity.Postprocessing.Runtime.dll",
    windows_sha: "0a41d4ecf8a7d47a2c3e97591bfb4bd91152c31f0cc8862c99ac8f00608da5ac",
    mac_sha: "85b5e6bae64f8db4662043f47c39ee3ae710baf6cd4bbd080075d6985a65d0b2",
    license: "PostProcessing.md",
    symbols: "EXTERNAL_AMBIENT_OCCLUSION,UNITY_2017_3_OR_NEWER,UNITY_2018_1_OR_NEWER,UNITY_2018_2_OR_NEWER,\
              UNITY_2018_3_OR_NEWER,UNITY_2019_1_OR_NEWER,UNITY_2019_2_OR_NEWER,UNITY_2019_3_OR_NEWER,\
              UNITY_2020_1_OR_NEWER,UNITY_STANDALONE,UNITY_STANDALONE_OSX,ENABLE_VR,ENABLE_VR_MODULE,ENABLE_XR_MODULE",
    patches: &["project.patch", "layer.patch"],
    additions: &[
        "LayerPolicy.cs",
        "Warmup.cs",
        "Spatial.cs",
        "SelectionTargets.cs",
    ],
};

fn selected(pins: &Packages) -> impl Iterator<Item = (&'static Package, &str)> {
    [
        (&TEXT, pins.textmeshpro.as_deref()),
        (&INPUT, pins.input_system.as_deref()),
        (&POST, pins.postprocessing.as_deref()),
    ]
    .into_iter()
    .filter_map(|(package, pin)| Some((package, pin?)))
}

pub(super) fn validate(pins: &Packages) -> Result<()> {
    for (package, pin) in selected(pins) {
        ensure!(
            pin == package.version,
            "unsupported {} {pin}, expected {}",
            package.name,
            package.version
        );
    }
    Ok(())
}

pub(super) fn assemblies(pins: &Packages) -> impl Iterator<Item = (String, String)> {
    selected(pins).map(|(p, _)| (p.assembly.to_owned(), p.mac_sha.to_owned()))
}

pub(super) fn originals(pins: &Packages) -> impl Iterator<Item = (&'static str, &'static str)> {
    selected(pins).map(|(p, _)| (p.assembly, p.windows_sha))
}

pub(super) fn build(pins: &Packages, build: &Build<'_>) -> Result<()> {
    for (package, _) in selected(pins) {
        package
            .build(build)
            .with_context(|| format!("{} {}", package.name, package.version))?;
    }
    Ok(())
}

pub(super) fn installed(pins: &Packages, contents: &Path) -> Result<serde_json::Value> {
    let mut result = serde_json::Map::new();
    for (package, _) in selected(pins) {
        verify(
            &contents
                .join("Resources/Data/Managed")
                .join(package.assembly),
            package.mac_sha,
        )?;
        result.insert(
            package.folder.to_owned(),
            serde_json::json!({
                "package": package.name, "release": package.version, "sha256": package.mac_sha,
                "original_sha256": package.windows_sha,
            }),
        );
        if package.kind == Kind::Post {
            let plugin = contents.join(METALFX);
            ensure!(
                plugin.symlink_metadata()?.is_file(),
                "invalid MetalFX plug-in"
            );
            verify_signature(&plugin)?;
            result[package.folder]["metalfx_sha256"] = sha256(&plugin)?.into();
        }
    }
    Ok(result.into())
}

fn metal_compiler() -> Command {
    let mut cmd = Command::new("/usr/bin/xcrun");
    cmd.args([
        "--sdk",
        "macosx",
        "clang",
        "-target",
        "arm64-apple-macos11.0",
        "-O2",
        "-fobjc-arc",
        "-Wall",
        "-Wextra",
        "-Werror",
    ])
    .args([
        "-framework",
        "Foundation",
        "-framework",
        "Metal",
        "-weak_framework",
        "MetalFX",
    ]);
    cmd
}

fn build_metalfx(build: &Build<'_>) -> Result<()> {
    let contents = build.stage.join("Contents");
    fs::create_dir_all(contents.join("PlugIns"))?;
    let plugin = contents.join(METALFX);
    run(metal_compiler()
        .arg("-bundle")
        .arg(build.recipes.join("postprocessing/MetalFX.m"))
        .arg("-o")
        .arg(&plugin))?;
    sign(&plugin)
}

impl Package {
    fn build(&self, build: &Build<'_>) -> Result<()> {
        let original = build.data.join("Managed").join(self.assembly);
        verify(&original, self.windows_sha)?;
        let work = build.stage.join(self.folder);
        fs::create_dir(&work)?;
        let source = self.extract(build, &work)?;
        let mut files = sources(&source)?;
        match self.kind {
            Kind::Text => files.retain(|name, _| !name.contains('/')),
            // InputForUI has its own assembly definition.
            Kind::Input => files.retain(|name, _| !name.starts_with("Plugins/InputForUI/")),
            Kind::Post => {
                for file in files.values() {
                    let content = fs::read_to_string(file)?;
                    if content.contains("\r\n") {
                        fs::write(file, content.replace("\r\n", "\n"))?;
                    }
                }
            }
        }

        let base = if self.kind == Kind::Post {
            r"\Packages"
        } else {
            r"\Library\PackageCache"
        };
        let prefix = format!(
            r"{base}\{}@{}\{}\",
            self.name,
            self.version,
            self.source.replace('/', "\\")
        );
        let mut scripts = Scripts::read(&original, &prefix, self.namespace)?;
        let metadata = work.join("MonoScripts.g.cs");
        let mut inputs = self.order(&mut scripts.files, files, metadata.clone())?;
        scripts.write(&metadata, &prefix)?;
        let refs = self.references(build, &scripts);
        let local = build.recipes.join(self.folder);
        for patch in self.patches {
            run(Command::new("/usr/bin/patch")
                .current_dir(&source)
                .args(["-f", "-p1", "-F0", "-i"])
                .arg(local.join(patch)))?;
        }
        inputs.extend(self.additions.iter().map(|name| local.join(name)));
        let options: &[&str] = match self.kind {
            Kind::Text => &[],
            Kind::Input => &["-unsafe+"],
            Kind::Post => &["-nowarn:0169,0618"],
        };
        let output = build.managed.join(self.assembly);
        build.compile(&output, &inputs, &refs, Some(self.symbols), options)?;
        verify(&output, self.mac_sha)?;
        checks::run(build, self.kind, &work, &source, &refs)?;
        if self.kind == Kind::Post {
            build_metalfx(build)?;
        }
        copy(
            &work.join("package/LICENSE.md"),
            &build.notices.join(self.license),
        )
    }

    fn extract(&self, build: &Build<'_>, work: &Path) -> Result<PathBuf> {
        let name = self.name;
        let archive = format!("{name}-{}.tgz", self.version);
        let url = format!("https://download.packages.unity.com/{name}/-/{archive}");
        let path = build.cache.join(self.folder).join(archive);
        fetch(&path, &url, self.archive_sha, build.offline)?;
        let source = format!("package/{}", self.source);
        run(Command::new("/usr/bin/tar")
            .arg("-xf")
            .arg(path)
            .arg("-C")
            .arg(work)
            .args([&source, "package/LICENSE.md", "package/package.json"]))?;
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(work.join("package/package.json"))?)?;
        ensure!(
            manifest["name"] == name && manifest["version"] == self.version,
            "unexpected {name} release"
        );
        Ok(work.join(source))
    }

    fn order(
        &self,
        scripts: &mut Vec<Script>,
        mut files: BTreeMap<String, PathBuf>,
        metadata: PathBuf,
    ) -> Result<Vec<PathBuf>> {
        ensure!(
            scripts.iter().all(|s| files.contains_key(&s.name)),
            "unknown MonoScript source"
        );
        let mut ordered = Vec::new();
        if self.kind == Kind::Text {
            // AssemblyInfo and editor-only files have no player script entries.
            ordered.push(metadata);
            for s in scripts {
                ordered.push(files.remove(&s.name).context("missing text source")?);
            }
            ordered.extend(files.into_values());
        } else {
            if self.kind == Kind::Input {
                mac_controller_scripts(scripts)?;
                ensure!(
                    scripts.iter().all(|s| files.contains_key(&s.name)),
                    "missing controller sources"
                );
            }
            let mut sorted = files.into_iter().collect::<Vec<_>>();
            sorted.sort_by_cached_key(|(name, _)| name.to_ascii_lowercase());
            ordered.extend(sorted.into_iter().map(|(_, p)| p));
            if self.kind == Kind::Input {
                ordered.push(metadata)
            } else {
                ordered.insert(0, metadata)
            }
        }
        Ok(ordered)
    }

    fn references(&self, build: &Build<'_>, scripts: &Scripts) -> Vec<PathBuf> {
        // TextMesh Pro also references modules used only at compile time. Match
        // the pinned source build's reference order for deterministic output.
        let mut names = if self.kind == Kind::Text {
            vec![
                "mscorlib",
                "System",
                "System.Core",
                "UnityEngine.CoreModule",
                "UnityEngine.UI",
                "UnityEngine.TextCoreFontEngineModule",
                "UnityEngine.UIModule",
                "UnityEngine.TextRenderingModule",
                "UnityEngine.IMGUIModule",
                "UnityEngine.InputLegacyModule",
                "UnityEngine.SharedInternalsModule",
            ]
        } else {
            scripts.references.iter().map(String::as_str).collect()
        };
        names.push("netstandard");
        names
            .into_iter()
            .map(|name| {
                if self.kind == Kind::Input && name == "mscorlib" {
                    build.runtime.join("unity-4.8-api/mscorlib.dll")
                } else {
                    build.data.join("Managed").join(format!("{name}.dll"))
                }
            })
            .collect()
    }
}

/// Mirror the platform guards in Input System 1.6.3. The spelling of Gampad
/// is part of the upstream type name in this release.
fn mac_controller_scripts(scripts: &mut Vec<Script>) -> Result<()> {
    let win = scripts
        .iter()
        .position(|s| s.name == "Plugins/XInput/XInputControllerWindows.cs")
        .context("missing Windows controller script")?;
    scripts.remove(win);
    let mac: &[(&str, &[&str])] = &[
        (
            "Plugins/OSX/OSXGameController.cs",
            &[
                "OSX.LowLevel|NimbusPlusHIDInputReport",
                "OSX|NimbusGamepadHid",
            ],
        ),
        ("Plugins/OSX/OSXSupport.cs", &["OSX|OSXSupport"]),
        (
            "Plugins/XInput/XboxGamepadMacOS.cs",
            &[
                "XInput.LowLevel|XInputControllerOSXState",
                "XInput.LowLevel|XInputControllerWirelessOSXState",
                "XInput|XboxGamepadMacOS",
                "XInput|XboxOneGampadMacOSWireless",
            ],
        ),
    ];
    for &(name, declarations) in mac {
        ensure!(
            !scripts.iter().any(|s| s.name == name),
            "unexpected Mac controller script"
        );
        scripts.push(Script {
            name: name.to_owned(),
            types: declarations
                .iter()
                .map(|ty| (0, format!("UnityEngine.InputSystem.{ty}")))
                .collect(),
        });
    }
    scripts.sort_by_cached_key(|s| s.name.to_ascii_lowercase());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a Metal device"]
    fn spatial_scaler_readback() -> Result<()> {
        let work = tempfile::tempdir()?;
        let test = work.path().join("MetalFXTests");
        run(metal_compiler()
            .arg("packages/postprocessing/MetalFXTests.m")
            .arg("-o")
            .arg(&test))?;
        run(Command::new(test).env("MTL_DEBUG_LAYER", "1"))
    }

    #[test]
    fn controller_switch_preserves_unrelated_scripts_and_rejects_double_conversion() -> Result<()> {
        let mut scripts = vec![
            Script {
                name: "Plugins/XInput/XInputControllerWindows.cs".into(),
                types: vec![],
            },
            Script {
                name: "Devices/Pad.cs".into(),
                types: vec![(1, "Input|Pad".into())],
            },
        ];
        mac_controller_scripts(&mut scripts)?;
        assert_eq!(scripts.len(), 4);
        assert_eq!(scripts[0].types, [(1, "Input|Pad".into())]);
        assert!(
            scripts
                .iter()
                .all(|s| !s.name.ends_with("ControllerWindows.cs"))
        );
        assert!(
            scripts
                .iter()
                .flat_map(|s| &s.types)
                .any(|(_, ty)| ty.ends_with("|XboxOneGampadMacOSWireless"))
        );
        assert!(mac_controller_scripts(&mut scripts).is_err());
        Ok(())
    }
}
