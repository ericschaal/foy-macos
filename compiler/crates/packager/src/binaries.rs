//! Validate all packaged code, including helpers and nested plug-ins.
use std::{collections::BTreeMap, fs, path::Path};

use anyhow::{Context, Result, ensure};
use object::{
    Architecture, LittleEndian as LE, Object, ObjectKind,
    macho::{LC_CODE_SIGNATURE, PLATFORM_MACOS},
    read::macho::{LoadCommandVariant as Load, MachOFile64},
};
use unity_shader_plan::Digest;
use walkdir::WalkDir;

fn native(data: &[u8]) -> Result<MachOFile64<'_, LE>> {
    let file = MachOFile64::<LE>::parse(data)?;
    ensure!(
        file.architecture() == Architecture::Aarch64,
        "expected arm64 code"
    );
    Ok(file)
}

fn dependency(path: &[u8]) -> Result<()> {
    ensure!(
        path.starts_with(b"/usr/lib/")
            || path.starts_with(b"/System/Library/")
            || path.starts_with(b"@rpath/")
            || path.starts_with(b"@loader_path")
            || path.starts_with(b"@executable_path"),
        "non-portable native dependency {}",
        String::from_utf8_lossy(path)
    );
    Ok(())
}

fn deployment_target(bytes: &[u8], main: bool) -> Result<String> {
    let file = native(bytes)?;
    if main {
        ensure!(
            file.kind() == ObjectKind::Executable,
            "main binary is not executable"
        );
    }
    let mut loads = file.macho_load_commands()?;
    let mut target = None;
    while let Some(cmd) = loads.next()? {
        match cmd.variant()? {
            Load::Dylib(lib) | Load::IdDylib(lib) => dependency(cmd.string(LE, lib.dylib.name)?)?,
            Load::Rpath(path) => dependency(cmd.string(LE, path.path)?)?,
            Load::BuildVersion(version) => {
                let min = version.minos.get(LE);
                ensure!(
                    target.is_none()
                        && version.platform.get(LE) == PLATFORM_MACOS
                        && min != 0
                        && min <= (11 << 16),
                    "expected a macOS 11 compatible deployment target"
                );
                target = Some(format!("{}.{}.{}", min >> 16, min >> 8 & 255, min & 255));
            }
            _ => {}
        }
    }
    target.context("missing deployment target")
}

pub fn audit_binaries(contents: &Path, executable: &str) -> Result<BTreeMap<String, String>> {
    let main = format!("MacOS/{executable}");
    let mut targets = BTreeMap::new();
    for dir in ["MacOS", "Frameworks", "PlugIns", "Helpers"] {
        let path = contents.join(dir);
        if !path.try_exists()? {
            continue;
        }
        for item in WalkDir::new(&path).follow_root_links(false) {
            let item = item?;
            if item.file_type().is_dir() {
                continue;
            }
            let name = item
                .path()
                .strip_prefix(contents)?
                .to_str()
                .context("unexpected code path")?;
            ensure!(item.file_type().is_file(), "linked native code: {name}");
            if name.ends_with("/Info.plist") || name.ends_with("/_CodeSignature/CodeResources") {
                continue;
            }
            let target = deployment_target(&fs::read(item.path())?, name == main)
                .with_context(|| format!("checking {name}"))?;
            targets.insert(name.to_owned(), target);
        }
    }
    ensure!(targets.contains_key(&main), "missing {main}");
    Ok(targets)
}

/// Authenticate a signed third-party arm64 library independently of the ad hoc
/// signature generated on this Mac. Exclude only the final signature and the
/// three lengths the signer updates. Keep code, symbol data and all offsets.
pub fn library_payload(path: &Path) -> Result<String> {
    let mut bytes = fs::read(path)?;
    let file = native(&bytes)?;
    ensure!(
        file.kind() == ObjectKind::Dynamic,
        "expected a dynamic library"
    );
    let mut loads = file.macho_load_commands()?;
    let mut position = std::mem::size_of_val(file.macho_header());
    let mut linkedit = None;
    let mut signature = None;
    while let Some(command) = loads.next()? {
        match command.variant()? {
            Load::Segment64(segment, _) if segment.segname.starts_with(b"__LINKEDIT\0") => {
                let begin = usize::try_from(segment.fileoff.get(LE))?;
                let size = usize::try_from(segment.filesize.get(LE))?;
                ensure!(
                    begin.checked_add(size) == Some(bytes.len()) && linkedit.is_none(),
                    "invalid __LINKEDIT segment"
                );
                linkedit = Some((position, begin));
            }
            Load::LinkeditData(sig) if command.cmd() == LC_CODE_SIGNATURE => {
                let begin = sig.dataoff.get(LE) as usize;
                let size = sig.datasize.get(LE) as usize;
                ensure!(
                    size > 0 && begin.checked_add(size) == Some(bytes.len()) && signature.is_none(),
                    "invalid code signature range"
                );
                signature = Some((position, begin));
            }
            _ => {}
        }
        position += command.cmdsize() as usize;
    }
    let (link, payload) = linkedit.context("missing __LINKEDIT")?;
    let (command, end) = signature.context("missing local signature")?;
    ensure!(
        position <= payload && payload <= end,
        "overlapping Mach-O data"
    );
    bytes[link + 32..link + 40].fill(0); // segment_command_64.vmsize
    bytes[link + 48..link + 56].fill(0); // segment_command_64.filesize
    bytes[command + 12..command + 16].fill(0); // linkedit_data_command.datasize
    Ok(Digest::of(&bytes[..end]).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_build_machine_dependencies() {
        assert!(dependency(b"/Users/example/lib.dylib").is_err());
        assert!(dependency(b"@executable_path/../Frameworks/foo.dylib").is_ok());
        assert!(dependency(b"/usr/lib/libSystem.B.dylib").is_ok());
    }
}
