//! Preserve Unity's MonoScriptInfoGenerator records while rebuilding a package.
//! Only static field data and assembly references are read from the Windows DLL.
use std::{collections::BTreeSet, fs, path::Path};

use anyhow::{Context, Result, ensure};
use dotnetdll::prelude::{
    BaseType, Layout, MemberType, ReadOptions, Resolution, TypeSource, UserType,
};
use sha2::{Digest, Sha256};

#[derive(Debug, PartialEq)]
pub(super) struct Script {
    pub name: String,
    pub types: Vec<(u8, String)>,
}

pub(super) struct Scripts {
    pub files: Vec<Script>,
    pub references: Vec<String>,
}

impl Scripts {
    pub fn read(assembly: &Path, prefix: &str, namespace: &str) -> Result<Self> {
        let bytes = fs::read(assembly)?;
        let options = ReadOptions::default()
            .with_skip_method_bodies(true)
            .with_lazy_attributes(true);
        let dll = Resolution::parse(&bytes, options)?;
        let arrays = static_arrays(&dll)?;
        let paths = unique(&arrays, prefix)?;
        let types = unique(&arrays, namespace)?;
        let files = decode(paths, types, prefix)?;
        let references = dll
            .assembly_references
            .into_iter()
            .map(|r| r.name.into_owned())
            .collect();
        Ok(Self { files, references })
    }

    pub fn write(&self, output: &Path, prefix: &str) -> Result<()> {
        fn array(bytes: Vec<u8>) -> String {
            bytes
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(",")
        }
        let (paths, types) = encode(&self.files, prefix)?;
        let count: usize = self.files.iter().map(|s| s.types.len()).sum();
        let source = include_str!("MonoScripts.cs.in")
            .replace("@PATHS@", &array(paths))
            .replace("@TYPES@", &array(types))
            .replace("@FILE_COUNT@", &self.files.len().to_string())
            .replace("@TYPE_COUNT@", &count.to_string());
        fs::write(output, source)?;
        Ok(())
    }
}

/// A FieldRVA points into a section. Trim it to the declared layout size,
/// then authenticate the bytes against Roslyn's SHA-256 field name.
fn static_arrays<'a>(dll: &'a Resolution<'_>) -> Result<Vec<&'a [u8]>> {
    let mut arrays = Vec::new();
    for field in dll.type_definitions.iter().flat_map(|t| &t.fields) {
        let (Some(value), MemberType::Base(ty)) = (&field.initial_value, &field.return_type) else {
            continue;
        };
        let BaseType::Type {
            source: TypeSource::User(UserType::Definition(index)),
            ..
        } = ty.as_ref()
        else {
            continue;
        };
        let size = match dll[*index].flags.layout {
            Layout::Explicit(Some(layout)) => layout.class_size,
            Layout::Sequential(Some(layout)) => layout.class_size,
            _ => continue,
        };
        let data = value.get(..size).context("truncated static field")?;
        if hex::encode_upper(Sha256::digest(data)) == field.name {
            arrays.push(data);
        }
    }
    Ok(arrays)
}

fn unique<'a>(arrays: &[&'a [u8]], marker: &str) -> Result<&'a [u8]> {
    let mut found = arrays
        .iter()
        .copied()
        .filter(|data| data.windows(marker.len()).any(|s| s == marker.as_bytes()));
    let result = found
        .next()
        .with_context(|| format!("missing MonoScript table for {marker}"))?;
    ensure!(
        found.next().is_none(),
        "multiple MonoScript tables for {marker}"
    );
    Ok(result)
}

fn decode(mut paths: &[u8], mut types: &[u8], prefix: &str) -> Result<Vec<Script>> {
    fn number(data: &mut &[u8]) -> Result<usize> {
        let word = data.split_off(..4).context("missing MonoScript length")?;
        Ok(u32::from_be_bytes(word.try_into()?) as usize)
    }

    fn string<'a>(data: &mut &'a [u8]) -> Result<&'a str> {
        let length = number(data)?;
        Ok(std::str::from_utf8(
            data.split_off(..length)
                .context("truncated MonoScript string")?,
        )?)
    }

    let mut files = Vec::new();
    let mut seen = BTreeSet::new();
    while !paths.is_empty() {
        let count = number(&mut paths)?;
        let path = string(&mut paths)?
            .strip_prefix(prefix)
            .context("unexpected MonoScript package")?;
        ensure!(seen.insert(path), "duplicate MonoScript path {path}");
        let mut script = Script {
            name: path.replace('\\', "/"),
            types: Vec::new(),
        };
        for _ in 0..count {
            let flag = *types.split_off_first().context("missing MonoScript flag")?;
            let ty = string(&mut types)?;
            ensure!(flag <= 1 && ty.contains('|'), "invalid MonoScript type");
            script.types.push((flag, ty.to_owned()));
        }
        files.push(script);
    }
    ensure!(
        !files.is_empty() && types.is_empty(),
        "MonoScript type count mismatch"
    );
    Ok(files)
}

fn encode(files: &[Script], prefix: &str) -> Result<(Vec<u8>, Vec<u8>)> {
    fn write(buf: &mut Vec<u8>, value: &str) -> Result<()> {
        buf.extend(u32::try_from(value.len())?.to_be_bytes());
        buf.extend(value.as_bytes());
        Ok(())
    }
    let mut paths = Vec::new();
    let mut types = Vec::new();
    for file in files {
        paths.extend(u32::try_from(file.types.len())?.to_be_bytes());
        write(
            &mut paths,
            &format!("{prefix}{}", file.name.replace('/', "\\")),
        )?;
        for (flag, ty) in &file.types {
            types.push(*flag);
            write(&mut types, ty)?;
        }
    }
    Ok((paths, types))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_preserve_names_and_reject_mismatched_metadata() -> Result<()> {
        let files = [Script {
            name: "Utils/Helpers.cs".into(),
            types: vec![(0, "Core|A".into()), (1, "Core|B".into())],
        }];
        let (paths, types) = encode(&files, "\\Package\\")?;
        assert_eq!(decode(&paths, &types, "\\Package\\")?, files);
        assert!(decode(&paths, &types, "\\Wrong\\").is_err());
        assert!(decode(&paths, &types[..types.len() - 1], "\\Package\\").is_err());
        assert!(decode(&paths, &types.repeat(2), "\\Package\\").is_err());
        assert!(decode(&paths.repeat(2), &types.repeat(2), "\\Package\\").is_err());
        Ok(())
    }
}
