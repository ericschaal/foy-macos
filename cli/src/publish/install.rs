//! Recognize only conversions belonging to the selected profile.
use std::{fs::File, io::Read, os::unix::fs::MetadataExt, path::Path};

use anyhow::{Context, Result, ensure};
use rustix::fs::{Mode, OFlags, open};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use unity_packager::verify_signature;
use unity_port_runtime::{
    launcher,
    options::{CONTROLS, Settings, VERSION},
};

use super::{FILE, ID_FILE, Inventory, JOURNAL, Layout, MANIFEST, directory_id, present};
use crate::profile::Profile;

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Launcher {
    None,
    Embedded,
}
impl Launcher {
    pub fn enabled(self) -> bool {
        self == Self::Embedded
    }
}

#[derive(Debug)]
pub struct Installed {
    pub launcher: Launcher,
    pub memory: String,
    pub settings: Settings,
    pub legacy_settings: bool,
}

#[derive(Deserialize)]
struct Report {
    game: String,
    diagnostic: bool,
    bundle_identifier: String,
    arch: String,
    converter: String,
    schema: u32,
    memory: String,
    embedded_launcher: Option<bool>,
    fixes: Option<Fixes>,
}

#[derive(Deserialize)]
struct Fixes {
    version: u8,
    aa: Option<bool>,
    controls: Vec<String>,
}

#[derive(Deserialize)]
struct Receipt {
    format: u8,
    verified: bool,
    manifest_sha256: String,
}

pub(super) enum Verification {
    Staged,
    Installed { signed: bool },
}

pub fn installed(dir: &Path, signed: bool, profile: &Profile) -> Result<Option<Installed>> {
    inspect(dir, profile, Verification::Installed { signed })
}

// Verification creates the receipt. Only the private stage can enter the
// verifier without one. Publishing always rechecks the completed installation.
pub fn staged(dir: &Path, profile: &Profile) -> Result<Installed> {
    inspect(dir, profile, Verification::Staged)?.context("missing staged app")
}

fn inspect(dir: &Path, profile: &Profile, verification: Verification) -> Result<Option<Installed>> {
    if !present(dir)? {
        return Ok(None);
    }
    directory_id(dir)?;
    ensure!(
        !present(&dir.join(JOURNAL))?,
        "unfinished installation in {}. Run recover on this output",
        dir.display()
    );
    let layout = Layout::new(profile);
    let files = layout.inventory(dir)?;
    if files.is_empty() {
        return Ok(None);
    }
    identify(&layout, &files, |_| dir, verification).map(Some)
}

// Interrupted installs can split a single version across two directories.
pub(super) fn identify<'a>(
    layout: &Layout<'_>,
    files: &Inventory,
    directory: impl Fn(&str) -> &'a Path,
    verification: Verification,
) -> Result<Installed> {
    let profile = layout.profile;
    let member = |name: &str| -> Result<_> {
        ensure!(
            files.contains_key(name),
            "incomplete conversion. Missing {name}"
        );
        Ok(directory(name).join(name))
    };
    if let Some(steam_id) = &profile.steam_id {
        let app_id = regular(&member(ID_FILE)?, 64)?;
        ensure!(
            app_id.trim_ascii() == steam_id.as_bytes(),
            "expected Steam app {steam_id} in {ID_FILE}"
        );
    }
    let manifest = regular(&member(MANIFEST)?, 2 * 1024 * 1024)?;
    let report: Report = object(&manifest).context("invalid conversion manifest")?;
    ensure!(
        report.game == profile.product
            && !report.diagnostic
            && report.bundle_identifier == profile.identifier
            && report.arch == "arm64",
        "unrecognized game in {}",
        directory(MANIFEST).display()
    );
    ensure!(
        report.converter == profile.converter() && report.schema == 1,
        "unsupported converter or manifest schema"
    );
    ensure!(
        matches!(report.memory.as_str(), "compact" | "game"),
        "invalid memory policy"
    );
    let signed = match verification {
        Verification::Staged => {
            ensure!(
                !files.contains_key(&layout.receipt),
                "stage already contains a receipt"
            );
            false
        }
        Verification::Installed { signed } => {
            let name = &layout.receipt;
            let receipt: Receipt = object(&regular(&member(name)?, 2 * 1024 * 1024)?)?;
            ensure!(receipt.format == 1 && receipt.verified, "invalid {name}");
            ensure!(
                receipt.manifest_sha256 == hex::encode(Sha256::digest(&manifest)),
                "{MANIFEST} differs from {name}"
            );
            signed
        }
    };
    let player = bundle(
        &member(&layout.app)?,
        &profile.identifier,
        &profile.executable,
        signed,
    )?;
    let embedded = player
        .get(launcher::EMBEDDED_KEY)
        .map(|v| v.as_boolean().context("invalid launcher flag"))
        .transpose()?;
    ensure!(
        embedded == report.embedded_launcher && embedded.is_some() == profile.runtime,
        "launcher flag differs from the profile or player"
    );
    let mut legacy_settings = false;
    let settings = if profile.runtime {
        let fixes = report.fixes.context("missing runtime controls")?;
        let path = member(FILE)?;
        if fixes.version == 1 && matches!(verification, Verification::Installed { .. }) {
            legacy_settings = true;
            upgrade_settings(&path, fixes)?
        } else {
            ensure!(
                fixes.version == VERSION && fixes.aa.is_none() && fixes.controls == CONTROLS,
                "incomplete or unsupported runtime controls"
            );
            Settings::load(directory(FILE))?
        }
    } else {
        ensure!(report.fixes.is_none(), "unexpected runtime controls");
        Settings::default()
    };
    Ok(Installed {
        launcher: if embedded == Some(true) {
            Launcher::Embedded
        } else {
            Launcher::None
        },
        memory: report.memory,
        settings,
        legacy_settings,
    })
}

// Only reconversion writes the new format, into a separate staged player.
fn upgrade_settings(path: &Path, fixes: Fixes) -> Result<Settings> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Legacy {
        version: u8,
        aa: String,
        #[serde(default)]
        prewarm: bool,
        #[serde(default)]
        hang_reports: bool,
    }

    let controls = |last: &str| {
        fixes.controls
            == [
                "aa",
                "prewarm",
                "prepare-shaders",
                "automatic-prewarm",
                "hang-reports",
                last,
            ]
    };
    let supports_metalfx = controls("metalfx");
    ensure!(
        fixes.aa == Some(true) && (supports_metalfx || controls("taa-shared")),
        "unsupported legacy runtime controls"
    );
    let old: Legacy = object(&regular(path, 4096)?)?;
    let aa = old.aa.as_str();
    ensure!(
        old.version == 1
            && (matches!(aa, "game" | "off" | "fxaa" | "smaa" | "taa" | "taa-shared")
                || (aa == "metalfx" && supports_metalfx)),
        "invalid legacy launcher settings"
    );
    let mut settings = Settings::default();
    settings.metalfx = aa == "metalfx";
    settings.prewarm = old.prewarm;
    settings.hang_reports = old.hang_reports;
    Ok(settings)
}

pub(super) fn object<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    // Positional arrays also deserialize to Rust structs, but only named
    // objects identify an installation or a transaction in this format.
    ensure!(
        bytes.iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'{'),
        "expected a JSON object"
    );
    Ok(serde_json::from_slice(bytes)?)
}

pub(super) fn regular(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = File::from(
        open(
            path,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .with_context(|| format!("opening {}", path.display()))?,
    );
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1 && meta.len() <= limit,
        "unexpected file {}",
        path.display()
    );
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == meta.len(),
        "{} changed while reading",
        path.display()
    );
    Ok(bytes)
}

fn bundle(app: &Path, id: &str, name: &str, signed: bool) -> Result<plist::Dictionary> {
    let contents = app.join("Contents");
    let bin = contents.join("MacOS");
    for dir in [app, &contents, &bin] {
        directory_id(dir)?;
    }
    let plist = plist::Value::from_reader(std::io::Cursor::new(regular(
        &contents.join("Info.plist"),
        1024 * 1024,
    )?))?;
    let info = plist.into_dictionary().context("missing bundle metadata")?;
    let executable = bin.join(name).symlink_metadata()?;
    ensure!(
        info.get("CFBundleIdentifier")
            .and_then(plist::Value::as_string)
            == Some(id)
            && info
                .get("CFBundleExecutable")
                .and_then(plist::Value::as_string)
                == Some(name)
            && executable.is_file()
            && executable.nlink() == 1
            && executable.len() > 0
            && executable.mode() & 0o111 != 0,
        "unrecognized application at {}",
        app.display()
    );
    if signed {
        verify_signature(app)?;
    }
    Ok(info)
}
