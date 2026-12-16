//! Match only locations in this sample's JIT index. Inspect ECMA-335 metadata
//! from digest-pinned assemblies, without loading or running their code.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::Result;
use dotnetdll::{binary::heap::Reader, dll::DLL};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{publish::APP, source};
#[cfg(test)]
mod tests;

type Guid = [u8; 16];
type Method = (Guid, usize);
type Names = BTreeMap<Method, String>;
type Locations = BTreeMap<u64, Option<Method>>;
type Labels = BTreeMap<u64, String>;

struct Image {
    paths: Vec<PathBuf>,
    size: Option<u64>,
    digest: String,
}

impl Image {
    fn verified(&self) -> Option<Vec<u8>> {
        self.paths.iter().find_map(|path| {
            if path.canonicalize().ok()?.as_path() != path {
                return None;
            }
            let file = super::regular(path).ok()?;
            let size = file.metadata().ok()?.len();
            if !(1..=64 * 1024 * 1024).contains(&size)
                || self.size.is_some_and(|expected| size != expected)
            {
                return None;
            }
            let mut data = Vec::new();
            file.take(size + 1).read_to_end(&mut data).ok()?;
            (data.len() as u64 == size && hex::encode(Sha256::digest(&data)) == self.digest)
                .then_some(data)
        })
    }
}

fn candidates(root: &Path) -> Result<Vec<Image>> {
    let source_dir = format!("{}_Data", source::PRODUCT);
    let managed = Path::new(&source_dir).join("Managed");
    let mut game = std::env::var_os("FOY_GAME_DIR")
        .and_then(|path| std::path::absolute(path).ok())
        .unwrap_or_else(|| root.join("game"));
    if game.file_name().is_some_and(|name| {
        name == source_dir.as_str() || name == format!("{}.exe", source::PRODUCT).as_str()
    }) {
        game.pop();
    }
    let installed = root
        .join("out")
        .join(APP)
        .join("Contents/Resources/Data/Managed");
    let mut images = Vec::new();
    for (name, (size, digest)) in source::inventory()? {
        let path = Path::new(&name);
        if path.parent() == Some(&managed)
            && name.ends_with(".dll")
            && let Some(file) = path.file_name()
        {
            images.push(Image {
                paths: vec![game.join(path), installed.join(file)],
                size: Some(size),
                digest: digest.to_string(),
            });
        }
    }

    // macOS engine and class libraries have independent MVIDs. Only exact
    // release-inventory bytes are eligible, even in an installed app.
    #[derive(Deserialize)]
    struct Runtime {
        files: BTreeMap<String, String>,
    }
    let runtime: Runtime = serde_json::from_slice(include_bytes!(
        "../../../../../checksums/unity-runtime.json"
    ))?;
    let cache = root.join(".build");
    let mut roots = vec![cache.join("runtime")];
    if let Ok(dirs) = std::fs::read_dir(cache.join("unity-mac/runtime")) {
        roots.extend(
            dirs.flatten()
                .filter(|d| {
                    d.file_name()
                        .to_str()
                        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                })
                .map(|d| d.path()),
        );
    }
    for (name, digest) in runtime.files {
        if name.ends_with(".dll")
            && (name.starts_with("monolibs/unityjit-macos/")
                || name
                    .starts_with("module/TargetSupport.pkg.tmp/Payload/Variations/mono/Managed/"))
            && let Some(file) = Path::new(&name).file_name()
        {
            let paths = std::iter::once(installed.join(file))
                .chain(roots.iter().map(|dir| dir.join(&name)))
                .collect();
            images.push(Image {
                paths,
                size: None,
                digest,
            });
        }
    }
    Ok(images)
}

fn safe(name: &str) -> bool {
    (1..=160).contains(&name.len())
        && !name.to_ascii_lowercase().contains("0x")
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.$+<>\x60|=,[]()-".contains(&c))
}

fn methods(
    bytes: &[u8],
    wanted: &BTreeSet<Method>,
    modules: &mut BTreeSet<Guid>,
    names: &mut Names,
) -> Result<()> {
    let image = DLL::parse(bytes)?;
    let (strings, _, guids, _, header) = image.get_all_streams()?;
    let tables = header.tables;
    let [module] = tables.module.as_slice() else {
        return Ok(());
    };
    if module.mvid.0 == 0 {
        return Ok(());
    }
    let guid = guids.at_index(module.mvid)?;
    if !modules.insert(guid) {
        names.retain(|(id, _), _| *id != guid);
        return Ok(());
    }
    // A MethodPtr table would make TypeDef.MethodList indirect.
    if header.valid & (1 << 5) != 0 {
        return Ok(());
    }
    let [assembly] = tables.assembly.as_slice() else {
        return Ok(());
    };
    for &key @ (_, row) in wanted.range((guid, 1)..=(guid, 0xffffff)) {
        let Some(method) = tables.method_def.get(row - 1) else {
            continue;
        };
        let end = tables
            .type_def
            .partition_point(|ty| ty.method_list.0 <= row);
        let Some(owner) = tables.type_def[..end].last() else {
            continue;
        };
        let assembly = strings.at_index(assembly.name)?;
        let owner = strings.at_index(owner.type_name)?;
        let method = strings.at_index(method.name)?;
        if [assembly, owner, method].into_iter().all(safe) {
            names.insert(key, format!("{assembly}!{owner}.{method}"));
        }
    }
    Ok(())
}

fn lookup(images: Vec<Image>, wanted: &BTreeSet<Method>) -> Result<Names> {
    let mut seen = BTreeSet::new();
    let mut modules = BTreeSet::new();
    let mut names = Names::new();
    for image in images {
        if !seen.contains(&image.digest)
            && let Some(data) = image.verified()
        {
            seen.insert(image.digest);
            methods(&data, wanted, &mut modules, &mut names)?;
        }
    }
    Ok(names)
}

struct Index {
    expected: u64,
    count: usize,
    matches: Locations,
}

impl Index {
    fn parse(text: &str, pcs: &BTreeSet<u64>) -> Option<Self> {
        let head = Regex::new(r"\AFOY managed v1 ([0-9]{1,20})\n")
            .ok()?
            .captures(text)?;
        let expected = head[1].parse().ok()?;
        let mut tail = &text[head[0].len()..];
        let range = Regex::new(concat!(
            r"\AJ ([0-9a-f]{1,16}) ([1-9][0-9]{0,9}) ",
            r"([0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}) ([1-9][0-9]{0,7})\n"
        ))
        .ok()?;
        let mut count = 0usize;
        let mut matches = Locations::new();
        while let Some(c) = range.captures(tail) {
            let start = u64::from_str_radix(&c[1], 16).ok()?;
            let size = c[2].parse::<u64>().ok()?;
            let row = c[4].parse::<usize>().ok()?;
            if count >= 65536
                || count as u64 >= expected
                || start == 0
                || size >= 1 << 31
                || row >= 1 << 24
            {
                return None;
            }
            let mut guid = [0; 16];
            hex::decode_to_slice(c[3].replace('-', "").as_bytes(), &mut guid).ok()?;
            // CLI GUID heaps use little-endian fields for the first 8 bytes.
            guid[..4].reverse();
            guid[4..6].reverse();
            guid[6..8].reverse();
            let method = (guid, row);
            for &pc in pcs.range(start..start.checked_add(size)?) {
                let prior = matches.entry(pc).or_insert(Some(method));
                if *prior != Some(method) {
                    *prior = None;
                }
            }
            count += 1;
            tail = &tail[c[0].len()..];
        }
        let end = Regex::new(r"\AFOY managed end ([0-9]{1,5})\n")
            .ok()?
            .captures(tail)?;
        (end[1].parse::<usize>().ok()? == count).then_some(Self {
            expected,
            count,
            matches,
        })
    }
}

pub(super) fn resolve(root: &Path, text: &str, pcs: &BTreeSet<u64>) -> Result<(Value, Labels)> {
    resolve_with(text, pcs, |wanted| lookup(candidates(root)?, wanted))
}

fn resolve_with(
    text: &str,
    pcs: &BTreeSet<u64>,
    load: impl FnOnce(&BTreeSet<Method>) -> Result<Names>,
) -> Result<(Value, Labels)> {
    let empty = |status| {
        Ok((
            json!({"status":status,"ranges":0,"matched":0,"resolved":0}),
            Labels::new(),
        ))
    };
    if !text.starts_with("FOY managed ") {
        return empty("absent");
    }
    if text.starts_with("FOY managed invalidated\n") {
        return empty("invalidated");
    }
    let Some(index) = Index::parse(text, pcs) else {
        return empty("malformed");
    };
    let wanted = index
        .matches
        .values()
        .flatten()
        .copied()
        .filter(|(id, _)| *id != [0; 16])
        .collect::<BTreeSet<_>>();
    let names = if wanted.is_empty() {
        Names::new()
    } else {
        load(&wanted).unwrap_or_default()
    };
    let mut labels = Labels::new();
    let mut matched = 0;
    for (pc, method) in index.matches {
        if let Some(key) = method {
            matched += 1;
            if let Some(name) = names.get(&key) {
                labels.insert(pc, name.clone());
            }
        }
    }
    let status = if index.count as u64 == index.expected {
        "captured"
    } else {
        "partial"
    };
    Ok((
        json!({"status":status,"ranges":index.count,"matched":matched,"resolved":labels.len()}),
        labels,
    ))
}
