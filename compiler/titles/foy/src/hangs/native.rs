//! Use only local Unity debug images whose arm64 UUID matches the report.
//! Neither a reported binary path nor a PID becomes a command argument.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::Result;
use regex::Regex;
use wait_timeout::ChildExt;
#[cfg(test)]
mod tests;

pub(super) const UNITY: &str = "UnityPlayer.dylib";
pub(super) const MONO: &str = "libmonobdwgc-2.0.dylib";
const DWARF: &str = concat!(
    ".build/runtime/module/TargetSupport.pkg.tmp/Payload/Variations/",
    "macos_arm64_player_nondevelopment_mono/UnityPlayer.dSYM/Contents/Resources/DWARF"
);

type Symbols = (&'static str, BTreeMap<u64, String>);

fn tool(command: &mut Command) -> Option<String> {
    let mut child = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    // Drain while waiting so large symbol names cannot fill the pipe.
    let output = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        output.take(1024 * 1024).read_to_end(&mut bytes).ok()?;
        String::from_utf8(bytes).ok()
    });
    let Ok(Some(status)) = child.wait_timeout(Duration::from_secs(10)) else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    status.success().then(|| reader.join().ok().flatten())?
}

pub(super) fn resolve(
    root: &Path,
    image: &'static str,
    pcs: &BTreeSet<u64>,
    images: &str,
) -> Result<Symbols> {
    lookup(&root.join(DWARF), image, pcs, images, tool)
}

fn lookup(
    directory: &Path,
    image: &str,
    pcs: &BTreeSet<u64>,
    images: &str,
    run: impl Fn(&mut Command) -> Option<String>,
) -> Result<Symbols> {
    let empty = |status| Ok((status, BTreeMap::new()));
    if pcs.is_empty() {
        return empty("no_frames");
    }
    let image_pattern = Regex::new(&format!(
        r"(?m)^ *(0x[0-9a-fA-F]{{1,16}}) +- +(0x[0-9a-fA-F]{{1,16}}) +\+?{} +[^<\n]*<([0-9A-Fa-f-]{{36}})>",
        regex::escape(image)
    ))?;
    let mut matches = image_pattern.captures_iter(images);
    let Some(entry) = matches.next() else {
        return empty("missing_image");
    };
    if matches.next().is_some() {
        return empty("ambiguous_image");
    }
    let path = directory.join(image);
    if !path.is_file() || path.canonicalize().ok().as_ref() != Some(&path) {
        return empty("missing_dsym");
    }
    let Some(ids) = run(Command::new("/usr/bin/xcrun")
        .args(["dwarfdump", "--uuid"])
        .arg(&path))
    else {
        return empty("tool_unavailable");
    };
    let expected = format!("UUID: {} (ARM64) ", entry[3].to_ascii_uppercase());
    if !ids
        .lines()
        .any(|id| id.to_ascii_uppercase().starts_with(&expected))
    {
        return empty("uuid_mismatch");
    }
    let base = u64::from_str_radix(&entry[1][2..], 16)?;
    let high = u64::from_str_radix(&entry[2][2..], 16)?;
    let valid = pcs
        .iter()
        .copied()
        .filter(|pc| (base..=high).contains(pc))
        .collect::<Vec<_>>();
    if valid.is_empty() {
        return empty("outside_image");
    }
    let Some(output) = run(Command::new("/usr/bin/xcrun")
        .args(["atos", "-arch", "arm64", "-o"])
        .arg(&path)
        .arg("-offset")
        .args(valid.iter().map(|pc| format!("{:#x}", pc - base))))
    else {
        return empty("tool_unavailable");
    };
    if output.lines().count() != valid.len() {
        return empty("unexpected_symbol_output");
    }
    let marker = format!(" (in {image})");
    let safe = Regex::new(r"^[a-zA-Z_+\[-][a-zA-Z0-9_:.~+<>&* \[\],-]{0,159}$")?;
    let mut labels = BTreeMap::new();
    for (pc, line) in valid.into_iter().zip(output.lines()) {
        if let Some((prefix, _)) = line.split_once(&marker) {
            let name = prefix.replace("()::", "::");
            let name = name
                .split_once('(')
                .map_or(name.as_str(), |(s, _)| s)
                .trim();
            if safe.is_match(name) && !name.to_ascii_lowercase().contains("0x") {
                labels.insert(pc, name.to_owned());
            }
        }
    }
    let status = if labels.len() == pcs.len() {
        "resolved"
    } else if labels.is_empty() {
        "unknown"
    } else {
        "partial"
    };
    Ok((status, labels))
}
