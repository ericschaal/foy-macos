//! Recognize only output owned by this converter or the earlier FOY builds.
use std::{fs::File, io::Read, os::unix::fs::MetadataExt, path::Path};

use anyhow::{Context, Result, ensure};
use rustix::fs::{Mode, OFlags, open};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use unity_packager::verify_signature;

use super::{
    APP, ID_FILE, JOURNAL, LAUNCHER, MANIFEST, MEMBERS, RECEIPT, REQUIRED, directory_id, present,
};
use crate::{
    options::Settings,
    source::{EXECUTABLE, IDENTIFIER, PRODUCT, STEAM_ID},
};

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Launcher {
    None,
    Embedded,
    Separate,
}

impl Launcher {
    pub fn enabled(self) -> bool {
        self != Self::None
    }

    fn detect(plist: &plist::Dictionary, embedded: Option<bool>, separate: bool) -> Result<Self> {
        let declared = plist
            .get(crate::launcher::EMBEDDED_KEY)
            .map(|v| v.as_boolean().context("invalid launcher flag"))
            .transpose()?;
        ensure!(
            declared == embedded,
            "launcher differs from the signed player"
        );
        // Only earlier releases lack the flag. Never adopt a second bundle
        // that is unrelated to a new single-app installation.
        match (embedded, separate) {
            (None, true) => Ok(Self::Separate),
            (Some(true), false) => Ok(Self::Embedded),
            (None | Some(false), false) => Ok(Self::None),
            (Some(_), true) => anyhow::bail!("unexpected second launcher beside this player"),
        }
    }
}

#[derive(Debug)]
pub struct Installed {
    pub launcher: Launcher,
    pub controls: Vec<String>,
    pub legacy: bool,
    pub memory: String,
    pub settings: Settings,
}

#[derive(Deserialize)]
struct Report {
    game: String,
    diagnostic: bool,
    bundle_identifier: String,
    arch: String,
    converter: Option<String>,
    schema: Option<u32>,
    memory: Option<String>,
    embedded_launcher: Option<bool>,
    fixes: Option<Fixes>,
    #[serde(default)]
    settings: Value,
}

#[derive(Deserialize)]
struct Fixes {
    version: u8,
    aa: bool,
    controls: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct Receipt {
    format: u8,
    manifest_sha256: Option<String>,
}

pub fn installed(dir: &Path, signed: bool) -> Result<Option<Installed>> {
    if !present(dir)? {
        return Ok(None);
    }
    directory_id(dir)?;
    ensure!(
        !present(&dir.join(JOURNAL))?,
        "unfinished installation in {}. Run 'foy recover' on this output",
        dir.display()
    );
    let mut names = Vec::new();
    for name in MEMBERS {
        if present(&dir.join(name))? {
            names.push(name);
        }
    }
    if names.is_empty() {
        return Ok(None);
    }
    ensure!(
        REQUIRED.iter().all(|name| names.contains(name)),
        "incomplete conversion in {}. Restore the original app, {ID_FILE} and {MANIFEST}",
        dir.display()
    );
    let app_id = regular(&dir.join(ID_FILE), 64)?;
    ensure!(
        app_id.trim_ascii() == STEAM_ID.as_bytes(),
        "expected Steam app {STEAM_ID} in {ID_FILE}"
    );
    let manifest = regular(&dir.join(MANIFEST), 2 * 1024 * 1024)?;
    let report: Report = object(&manifest).context("invalid FOY manifest")?;
    ensure!(
        report.game == PRODUCT
            && !report.diagnostic
            && report.bundle_identifier == IDENTIFIER
            && report.arch == "arm64",
        "unrecognized game in {}",
        dir.display()
    );
    ensure!(
        matches!(
            (report.converter.as_deref(), report.schema),
            (None, None) | (Some("foy-mac"), Some(1))
        ),
        "unsupported converter or manifest schema"
    );
    if names.contains(&RECEIPT) {
        let receipt: Receipt = object(&regular(&dir.join(RECEIPT), 2 * 1024 * 1024)?)?;
        ensure!(receipt.format == 1, "unsupported {RECEIPT}");
        ensure!(
            report.converter.is_none() || receipt.manifest_sha256.is_some(),
            "missing manifest digest in {RECEIPT}"
        );
        if let Some(hash) = receipt.manifest_sha256 {
            ensure!(
                hash == hex::encode(Sha256::digest(&manifest)),
                "{MANIFEST} differs from {RECEIPT}"
            );
        }
    }

    let player = bundle(&dir.join(APP), IDENTIFIER, EXECUTABLE, signed)?;
    let launcher = Launcher::detect(&player, report.embedded_launcher, names.contains(&LAUNCHER))?;
    if launcher == Launcher::Separate {
        bundle(
            &dir.join(LAUNCHER),
            "local.foy.launcher",
            "FOYLauncher",
            signed,
        )?;
    }
    let (controls, legacy) = if let Some(fixes) = report.fixes {
        ensure!(fixes.version == 1, "unsupported launcher options version");
        match fixes.controls {
            Some(controls) => {
                ensure!(
                    fixes.aa == controls.iter().any(|c| c == "aa"),
                    "inconsistent AA controls"
                );
                (controls, false)
            }
            None if fixes.aa => (vec!["aa".into()], true),
            None => (Vec::new(), false),
        }
    } else {
        (Vec::new(), false)
    };
    let memory = report.memory.unwrap_or_else(|| {
        if report.settings["QualitySettings"]
            .get("streamingMipmapsMemoryBudget")
            .is_some()
        {
            "compact".to_owned()
        } else {
            "game".to_owned()
        }
    });
    ensure!(
        matches!(memory.as_str(), "compact" | "game"),
        "invalid memory policy"
    );
    Ok(Some(Installed {
        launcher,
        controls,
        legacy,
        memory,
        settings: Settings::load(dir, legacy)?,
    }))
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
