//! Only complete, recognizable legacy assembler outputs are disposable. The
//! signing inventory can veto a file, but cannot supply a path for deletion.
use std::{collections::BTreeSet, fs, io::Cursor, path::Path};

use anyhow::{Context, Result, ensure};
use plist::Value;
use serde::Deserialize;
use walkdir::WalkDir;

use crate::{
    publish::APP,
    source::{BUILD, EXECUTABLE, IDENTIFIER, PRODUCT, STEAM_ID},
};

use super::files::{Entry, Inventory, directory, read};

#[derive(Deserialize)]
struct Manifest {
    game: String,
    arch: String,
    diagnostic: bool,
    steam_build: String,
    bundle_identifier: String,
}

fn identifier(value: &str, diagnostic: bool) -> bool {
    if !diagnostic {
        return value == IDENTIFIER;
    }
    let Some(suffix) = value
        .strip_prefix(IDENTIFIER)
        .and_then(|s| s.strip_prefix(".test"))
    else {
        return false;
    };
    suffix.is_empty()
        || suffix.strip_prefix('.').is_some_and(|id| {
            id.len() == 12
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

fn plist(path: &Path) -> Result<Value> {
    let bytes = read(path)?;
    if bytes.starts_with(b"bplist00") {
        Ok(Value::from_reader(Cursor::new(bytes))?)
    } else {
        Ok(Value::from_reader_xml(bytes.as_slice())?)
    }
}

fn signed_inventory(contents: &Path) -> Result<BTreeSet<String>> {
    let seal = plist(&contents.join("_CodeSignature/CodeResources"))?;
    let files = seal
        .as_dictionary()
        .and_then(|seal| seal.get("files2"))
        .and_then(Value::as_dictionary)
        .context("missing signature inventory")?;
    let mut allowed: BTreeSet<_> = files.keys().cloned().collect();
    ensure!(
        allowed
            .iter()
            .all(|name| name.split('/').all(|part| !matches!(part, "" | "." | ".."))),
        "invalid signature path"
    );
    allowed.extend([
        "Info.plist".into(),
        format!("MacOS/{EXECUTABLE}"),
        "_CodeSignature/CodeResources".into(),
    ]);
    const PLUGIN: &str = "PlugIns/steam_api.bundle";
    if allowed.contains(PLUGIN) {
        for file in [
            "Info.plist",
            "MacOS/libsteam_api.dylib",
            "_CodeSignature/CodeResources",
        ] {
            allowed.insert(format!("{PLUGIN}/Contents/{file}"));
        }
    }
    Ok(allowed)
}

pub(super) fn inspect(path: &Path, diagnostic: bool) -> Result<Inventory> {
    let (device, _) = directory(path)?;
    let mut entries = Inventory::new();
    for item in WalkDir::new(path).follow_root_links(false) {
        let target = item?.into_path();
        let entry = Entry::from(&target.symlink_metadata()?)?;
        ensure!(entry.id.0 == device, "mounted build entry");
        if entry.directory {
            ensure!(
                fs::read_dir(&target)?.next().transpose()?.is_some(),
                "empty build directory"
            );
        }
        entries.insert(target, entry);
    }
    let contents = path.join(APP).join("Contents");
    let data = contents.join("Resources/Data");
    let manifest = path.join("manifest.json");
    let steam = path.join("steam_appid.txt");
    let bytes = read(&manifest)?;
    ensure!(
        bytes.iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'{'),
        "expected a manifest object"
    );
    let report: Manifest = serde_json::from_slice(&bytes)?;
    let plist = plist(&contents.join("Info.plist"))?;
    let info = plist.as_dictionary().context("missing app metadata")?;
    let value = |key| info.get(key).and_then(Value::as_string);
    let valid_file = |item: &Path| entries.get(item).is_some_and(|entry| !entry.directory);
    let identity = if diagnostic {
        ["FOY Diagnostics", "FOY Network Test"]
    } else {
        ["Odinsoft", PRODUCT]
    };
    ensure!(
        report.game == PRODUCT
            && report.arch == "arm64"
            && report.steam_build == BUILD
            && report.diagnostic == diagnostic
            && identifier(&report.bundle_identifier, diagnostic)
            && value("CFBundleIdentifier") == Some(report.bundle_identifier.as_str())
            && value("CFBundleName") == Some(PRODUCT)
            && value("CFBundleVersion") == Some(BUILD)
            && value("CFBundleExecutable") == Some(EXECUTABLE)
            && valid_file(&contents.join("MacOS").join(EXECUTABLE))
            && valid_file(&data.join("globalgamemanagers"))
            && valid_file(&data.join("Managed/Assembly-CSharp.dll"))
            && entries.contains_key(&data.join("Managed/FoyDiagnostics.dll")) == diagnostic
            && (!diagnostic || valid_file(&data.join("Managed/FoyDiagnostics.dll")))
            && std::str::from_utf8(&read(&data.join("app.info"))?)?
                .lines()
                .eq(identity),
        "unrecognized local build"
    );
    if !diagnostic || entries.contains_key(&steam) {
        ensure!(
            std::str::from_utf8(&read(&steam)?)?.trim() == STEAM_ID,
            "wrong Steam app ID"
        );
    }
    let allowed = signed_inventory(&contents)?;
    for (entry, meta) in &entries {
        if meta.directory || entry == &manifest || entry == &steam {
            continue;
        }
        let name = entry
            .strip_prefix(&contents)?
            .to_str()
            .context("non-UTF8 build path")?;
        let extension = entry
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or_default();
        ensure!(
            allowed.contains(name)
                && !["sav", "log", "png", "html"]
                    .iter()
                    .any(|ext| ext.eq_ignore_ascii_case(extension)),
            "unexpected build file"
        );
    }
    Ok(entries)
}
