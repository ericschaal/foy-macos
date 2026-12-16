//! Static assembly of an isolated arm64 application. Title adapters choose
//! packages, optional asset passes and metadata, then sign the final layout.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use plist::Dictionary;
use serde::Serialize;
use walkdir::WalkDir;

use crate::{
    Installation, Runtime, copy, copy_tree, icon, managed, sha256, sign, verify_signature,
};
use unity_mac::bundle::Pack;

const DEFAULTS: &str = "unity default resources";
pub const SHADER_RECEIPT: &str = "UnityShaders.json";

#[derive(Debug, Serialize)]
pub struct Contents {
    pub default_resources: String,
    pub managed: BTreeMap<String, managed::Assembly>,
    pub omitted_windows_plugins: Vec<String>,
}

pub struct Bundle {
    pub app: PathBuf,
    pub contents: PathBuf,
    pub resources: PathBuf,
    pub data: PathBuf,
}

pub struct Identity<'a> {
    pub name: &'a str,
    pub executable: &'a str,
    pub identifier: &'a str,
    pub build: &'a str,
    pub version: &'a str,
}

impl Bundle {
    pub fn at(path: &Path) -> Self {
        let contents = path.join("Contents");
        let resources = contents.join("Resources");
        Self {
            app: path.to_owned(),
            contents,
            data: resources.join("Data"),
            resources,
        }
    }

    /// The caller owns a fresh work directory on the destination volume.
    pub fn stage(
        &self,
        source: &Installation,
        runtime: &Runtime,
        shaders: &Pack,
        packages: &Path,
    ) -> Result<Contents> {
        ensure!(
            source.summary.hashes,
            "source hashes have not been verified"
        );
        ensure!(
            !self.app.starts_with(&source.root) && self.app.is_absolute(),
            "a private application destination is required"
        );
        fs::create_dir(&self.app).with_context(|| format!("creating {}", self.app.display()))?;
        ensure!(
            self.app.canonicalize()? == self.app,
            "linked staging directory"
        );
        fs::create_dir_all(self.contents.join("MacOS"))?;
        let defaults = runtime.player().join("Resources").join(DEFAULTS);
        unity_serialized::check_builtin_ids(
            &source.data.join("Resources").join(DEFAULTS),
            &defaults,
        )?;
        // Unity loads the root copy before InitializeDefaultMaterial and also
        // resolves references to the original path in the Data directory.
        copy(&defaults, &self.resources.join(DEFAULTS))?;
        let omitted = self.stage_assets(source, shaders, &defaults)?;

        let managed = managed::stage(
            &source.data,
            runtime,
            &packages.join("Resources/Data/Managed"),
            &self.data.join("Managed"),
        )?;
        for component in ["PlugIns", "Resources/Notices"] {
            let from = packages.join(component);
            if from.try_exists()? {
                copy_tree(&from, &self.contents.join(component))?;
            }
        }
        let template = runtime.template();
        copy_tree(
            &template.join("Resources/MainMenu.nib"),
            &self.resources.join("MainMenu.nib"),
        )?;
        copy_tree(
            &runtime.payload().join("MonoBleedingEdge"),
            &self.contents.join("MonoBleedingEdge"),
        )?;
        for entry in fs::read_dir(runtime.player().join("Frameworks"))? {
            let file = entry?;
            let destination = self.contents.join("Frameworks").join(file.file_name());
            let from = if file.file_name() == "UnityPlayer.dylib" {
                runtime.patched_player()
            } else {
                file.path()
            };
            copy(&from, &destination)?;
            fs::set_permissions(&destination, fs::Permissions::from_mode(0o755))?;
            sign(&destination)?;
        }
        icon::convert(&source.executable, &self.resources.join("PlayerIcon.icns"))?;
        Ok(Contents {
            default_resources: sha256(&defaults)?,
            managed,
            omitted_windows_plugins: omitted,
        })
    }

    fn stage_assets(
        &self,
        source: &Installation,
        shaders: &Pack,
        defaults: &Path,
    ) -> Result<Vec<String>> {
        let mut pending = shaders
            .files()
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        let mut omitted = Vec::new();
        for entry in WalkDir::new(&source.data) {
            let entry = entry?;
            if entry.file_type().is_dir() || entry.file_name() == ".DS_Store" {
                continue;
            }
            let rel = entry.path().strip_prefix(&source.data)?;
            if rel.starts_with("Managed") {
                continue;
            }
            if rel.starts_with("Plugins") {
                omitted.push(entry.file_name().to_string_lossy().into_owned());
                continue;
            }
            let name = rel.to_str().context("non-UTF8 asset path")?;
            let dest = self.data.join(rel);
            if pending.remove(name) {
                copy(&shaders.output.join(rel), &dest)?;
                crate::verify(&dest, &shaders.files()[name].to_string())?;
            } else if rel == Path::new("Resources/unity default resources") {
                copy(defaults, &dest)?;
            } else {
                copy(entry.path(), &dest)?;
            }
        }
        ensure!(
            pending.is_empty(),
            "missing source for compiled shaders: {pending:?}"
        );
        omitted.sort();
        Ok(omitted)
    }

    /// A custom entry is optional. Without one use the matching vendor binary.
    pub fn finish(
        &self,
        runtime: &Runtime,
        identity: &Identity<'_>,
        extra: Dictionary,
        shaders: Pack,
    ) -> Result<()> {
        let executable = crate::files::relative(identity.executable)?;
        ensure!(
            executable.components().count() == 1,
            "invalid Mac executable name"
        );
        let binary = self.contents.join("MacOS").join(executable);
        if !binary.try_exists()? {
            copy(&runtime.player().join("MacOS/UnityPlayer"), &binary)?;
        }
        ensure!(
            binary.symlink_metadata()?.is_file(),
            "not a regular executable"
        );
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))?;
        let mut info: Dictionary = plist::from_file(runtime.template().join("Info.plist"))?;
        info.extend(extra);
        for (key, value) in [
            ("CFBundleName", identity.name),
            ("CFBundleDisplayName", identity.name),
            ("CFBundleIdentifier", identity.identifier),
            ("CFBundleExecutable", identity.executable),
            ("CFBundleVersion", identity.build),
            ("CFBundleShortVersionString", identity.version),
            ("UnityBuildNumber", &runtime.version),
            ("LSMinimumSystemVersion", "11.0"),
            ("LSApplicationCategoryType", "public.app-category.games"),
        ] {
            info.insert(key.into(), value.into());
        }
        info.insert(
            "CFBundleGetInfoString".into(),
            format!("{} – local Apple silicon conversion", identity.name).into(),
        );
        info.insert("NSAppSleepDisabled".into(), true.into());
        info.insert("NSHighResolutionCapable".into(), true.into());
        plist::to_file_xml(self.contents.join("Info.plist"), &info)?;
        shaders.seal(&self.data, &self.resources.join(SHADER_RECEIPT))?;
        sign(&self.app)?;
        verify_signature(&self.app)
    }
}
