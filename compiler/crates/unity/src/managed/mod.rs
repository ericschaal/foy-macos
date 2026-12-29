//! Resolve serialized scripts and their field layouts by reading CLI metadata.
//! The reader never executes a game assembly.
mod cil;
mod resolve;
pub use resolve::{Audit, analyze};
use std::{collections::BTreeMap, fs, io, path::Path};

use anyhow::{Context, Result, ensure};
use rabex::{files::serializedfile::ObjectInfo, objects::ClassId, typetree::TypeTreeNode};
use serde::Deserialize;
use unity_typetree_gen::AssemblyTypeTreeGenerator;

use crate::archive::{Archive, Schemas};

const SCRIPT_FILE: &str = "globalgamemanagers.assets";

/// Read the exact serialized components a title has pinned by local path ID.
pub fn components(path: &Path, ids: &[i64]) -> Result<BTreeMap<i64, Vec<u8>>> {
    let archive = Archive::open(path)?;
    let mut records = BTreeMap::new();
    for &id in ids {
        let info = archive
            .file
            .get_object_info(id)
            .with_context(|| format!("missing component {id}"))?;
        ensure!(
            info.m_ClassID == ClassId::MonoBehaviour,
            "expected MonoBehaviour {id}"
        );
        records.insert(id, archive.raw(info)?);
    }
    Ok(records)
}

#[derive(Deserialize)]
struct MonoScript {
    #[serde(rename = "m_AssemblyName")]
    assembly: String,
    #[serde(rename = "m_Namespace")]
    namespace: String,
    #[serde(rename = "m_ClassName")]
    class: String,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Script {
    pub assembly: String,
    pub name: String,
}

fn library(name: &str) -> io::Result<&str> {
    if name.contains(['/', '\\', '\0']) || !name.ends_with(".dll") || name == ".dll" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid .NET assembly name",
        ));
    }
    Ok(name)
}

pub(crate) fn scripts(data: &Path, tpk: &Schemas) -> Result<BTreeMap<i64, Script>> {
    let source = Archive::open(&data.join(SCRIPT_FILE))?;
    let mut scripts = BTreeMap::new();
    for info in source
        .file
        .objects()
        .filter(|o| o.m_ClassID == ClassId::MonoScript)
    {
        let MonoScript {
            mut assembly,
            namespace,
            class,
        } = source.decode(info, tpk)?;
        if assembly.is_empty() || class.is_empty() {
            continue;
        }
        if !assembly.ends_with(".dll") {
            assembly.push_str(".dll");
        }
        library(&assembly)?;
        let name = if namespace.is_empty() {
            class
        } else {
            format!("{namespace}.{class}")
        };
        scripts.insert(info.m_PathID, Script { assembly, name });
    }
    Ok(scripts)
}

/// Use the actual player's native header, including alignment after m_Enabled.
/// A generated C# field layout alone cannot safely locate m_Script.
pub(crate) fn schema(
    data: &Path,
    archive: &Archive,
    obj: &ObjectInfo,
    tpk: &Schemas,
    assembly: &str,
    full_name: &str,
) -> Result<TypeTreeNode> {
    ensure!(
        obj.m_ClassID == ClassId::MonoBehaviour,
        "expected MonoBehaviour for {full_name}"
    );
    let header = archive
        .file
        .get_typetree_for_class(ClassId::MonoBehaviour, tpk)?;
    let fields = header.children.len();
    let version = archive
        .file
        .m_UnityVersion
        .clone()
        .context("missing script Unity version")?;
    let generator =
        AssemblyTypeTreeGenerator::new(version).with_object_header(header.clone().into_owned());
    let root = data.join("Managed");
    let (namespace, class) = full_name.rsplit_once('.').unwrap_or(("", full_name));
    let node = generator
        .generate(
            &|name| {
                let path = root.join(library(name)?);
                if path.canonicalize()? != path || !path.is_file() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "linked assembly",
                    ));
                }
                fs::read(path)
            },
            library(assembly)?,
            namespace,
            class,
        )?
        .with_context(|| format!("no serialized schema for {assembly}:{full_name}"))?;
    ensure!(
        node.children.get(..fields).is_some_and(|prefix| prefix
            .iter()
            .zip(&header.children)
            .all(|(a, b)| a.m_Name == b.m_Name && a.m_Type == b.m_Type)),
        "missing Unity header for {full_name}"
    );
    Ok(node)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_load_managed_siblings() {
        for name in ["", "file", ".dll", "../a.dll", "/b.dll", "a\\b.dll"] {
            assert!(library(name).is_err());
        }
        assert!(library("Script.Runtime.dll").is_ok());
    }
}
