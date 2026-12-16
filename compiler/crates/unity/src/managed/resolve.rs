//! Resolve only typed references. Arbitrary bytes in a MonoBehaviour are
//! never searched for path IDs or interpreted as mesh references.
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Cursor,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use byteorder::LE;
use rabex::{
    files::serializedfile::ObjectInfo,
    objects::{ClassId, PPtr},
    serde_typetree as tree,
    typetree::TypeTreeNode,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    SCRIPT_FILE, Script,
    cil::{self, Plan},
    schema, scripts,
};
use crate::{
    archive::{Archive, Schemas},
    mesh::{Access, Requirement, serialized_files},
};

#[derive(Debug, Default, Serialize)]
pub struct Audit {
    pub meshes: usize,
    pub inactive: usize,
    pub references: BTreeMap<String, usize>,
    pub uncertain: BTreeMap<String, usize>,
}

#[derive(Deserialize, PartialEq, Eq)]
struct Header {
    #[serde(rename = "m_GameObject")]
    owner: PPtr,
    #[serde(rename = "m_Enabled")]
    enabled: u8,
    #[serde(rename = "m_Script")]
    script: PPtr,
}

#[derive(Deserialize)]
struct GameObject {
    #[serde(rename = "m_Component")]
    components: Vec<Component>,
    #[serde(rename = "m_IsActive")]
    active: bool,
}

#[derive(Deserialize)]
struct Component {
    component: PPtr,
}

#[derive(Deserialize)]
struct Provider {
    #[serde(rename = "m_Mesh")]
    mesh: PPtr,
}

fn basename(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

struct Scene<'a> {
    archive: &'a Archive,
    name: &'a str,
    files: &'a BTreeMap<String, String>,
    tpk: &'a Schemas,
}

impl Scene<'_> {
    fn file(&self, pointer: PPtr) -> Result<&str> {
        if pointer.is_local() {
            return Ok(self.name);
        }
        let external = self
            .archive
            .file
            .get_external(pointer.m_FileID)
            .context("invalid script file ID")?;
        self.files
            .get(&basename(&external.pathName).to_lowercase())
            .map(String::as_str)
            .with_context(|| format!("unknown Unity file {}", external.pathName))
    }

    fn local(&self, ptr: PPtr) -> Result<&ObjectInfo> {
        ensure!(ptr.is_local(), "external GameObject reference");
        self.archive
            .file
            .get_object_info(ptr.m_PathID)
            .context("missing local component")
    }

    fn providers(&self, game_object: &GameObject) -> Result<BTreeMap<String, PPtr>> {
        let mut providers = BTreeMap::new();
        for entry in &game_object.components {
            if entry.component.m_PathID == 0 || !entry.component.is_local() {
                continue;
            }
            let sibling = self.local(entry.component)?;
            let name = format!("{:?}", sibling.m_ClassID);
            if cil::provider(&name) {
                let provider: Provider = self.archive.decode(sibling, self.tpk)?;
                providers.insert(name, provider.mesh);
            }
        }
        Ok(providers)
    }

    fn resolve(
        &self,
        obj: &ObjectInfo,
        node: &TypeTreeNode,
        plan: &Plan,
        audit: &mut Audit,
        reads: &mut BTreeSet<(String, i64, String)>,
    ) -> Result<()> {
        let header: Header = self.archive.decode(obj, self.tpk)?;
        if header.enabled == 0 || header.owner.m_PathID == 0 {
            audit.inactive += 1;
            return Ok(());
        }
        ensure!(
            Some(header.script) == self.archive.file.script_type(obj),
            "script identity mismatch"
        );
        let object: GameObject = self.archive.decode(self.local(header.owner)?, self.tpk)?;
        if !object.active {
            audit.inactive += 1;
            return Ok(());
        }
        let raw = self.archive.raw(obj)?;
        let mut reader = Cursor::new(&raw);
        let record = tree::from_reader::<Value, LE>(&mut reader, node)?;
        ensure!(
            reader.position() == raw.len() as u64 && Header::deserialize(&record)? == header,
            "serialized script does not match the generated schema"
        );
        let providers = self.providers(&object)?;
        for (origin, reason) in &plan.reads {
            let sibling = origin
                .provider
                .as_ref()
                .and_then(|kind| providers.get(kind));
            if origin.provider.is_some() && sibling.is_none() {
                continue;
            }
            let ptr = if let Some(field) = &origin.field {
                if !node.children.iter().any(|f| {
                    f.m_Name == *field && matches!(f.m_Type.as_str(), "PPtr<Mesh>" | "PPtr<$Mesh>")
                }) {
                    *audit
                        .uncertain
                        .entry(format!("{reason} (nonserialized source)"))
                        .or_default() += 1;
                    continue;
                }
                PPtr::deserialize(&record[field])?
            } else {
                *sibling.context("missing provider")?
            };
            if ptr.m_PathID == 0 {
                *audit
                    .uncertain
                    .entry(format!("{reason} (empty source)"))
                    .or_default() += 1;
            } else {
                reads.insert((self.file(ptr)?.to_owned(), ptr.m_PathID, reason.clone()));
                *audit.references.entry(reason.clone()).or_default() += 1;
            }
        }
        Ok(())
    }
}

/// Follow startup calls on serialized, enabled components. Computed or
/// ambiguous sources remain visible in the report without forcing a mesh edit.
pub fn analyze(data: &Path) -> Result<(Vec<Requirement>, Audit)> {
    let data = data.canonicalize()?;
    let tpk = Schemas::embedded();
    let scripts = scripts(&data, &tpk)?;
    let plans = cil::plans(&data, &scripts)?;
    let mut files = BTreeMap::new();
    for file in serialized_files(&data)? {
        let key = basename(&file).to_lowercase();
        ensure!(
            files.insert(key, file).is_none(),
            "ambiguous external asset name"
        );
    }

    let mut audit = Audit::default();
    let mut reads = BTreeSet::new();
    let mut nodes = BTreeMap::<&Script, TypeTreeNode>::new();
    for name in files.values() {
        let archive = Archive::open(&data.join(name))?;
        let scene = Scene {
            archive: &archive,
            name,
            files: &files,
            tpk: &tpk,
        };
        for obj in archive
            .file
            .objects()
            .filter(|o| o.m_ClassID == ClassId::MonoBehaviour)
        {
            let Some(ptr) = archive.file.script_type(obj) else {
                continue;
            };
            if scene.file(ptr)? != SCRIPT_FILE {
                continue;
            }
            let Some(script) = scripts.get(&ptr.m_PathID) else {
                continue;
            };
            let Some(plan) = plans.get(script) else {
                continue;
            };
            for reason in &plan.review {
                *audit
                    .uncertain
                    .entry(format!("{} ({reason})", script.name))
                    .or_default() += 1;
            }
            if plan.reads.is_empty() {
                continue;
            }
            let node = match nodes.entry(script) {
                std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::btree_map::Entry::Vacant(e) => e.insert(schema(
                    &data,
                    &archive,
                    obj,
                    &tpk,
                    &script.assembly,
                    &script.name,
                )?),
            };
            scene
                .resolve(obj, node, plan, &mut audit, &mut reads)
                .with_context(|| format!("{name}#{} ({})", obj.m_PathID, script.name))?;
        }
    }
    audit.meshes = reads
        .iter()
        .map(|(file, id, _)| (file, id))
        .collect::<BTreeSet<_>>()
        .len();
    let requirements = reads
        .into_iter()
        .map(|(file, path_id, reason)| Requirement {
            file,
            path_id,
            reason,
            access: Access::Read,
        })
        .collect();
    Ok((requirements, audit))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a local Mono player via UNITY_MAC_TEST_DATA"]
    fn player_references() -> Result<()> {
        let input =
            std::env::var_os("UNITY_MAC_TEST_DATA").context("missing UNITY_MAC_TEST_DATA")?;
        let (reads, report) = analyze(Path::new(&input))?;
        eprintln!("{report:#?}\n{reads:#?}");
        let distinct = reads
            .iter()
            .map(|r| (&r.file, r.path_id))
            .collect::<BTreeSet<_>>();
        assert_eq!(distinct.len(), report.meshes);
        assert!(report.references.values().sum::<usize>() >= reads.len());
        for item in reads {
            let archive = Archive::open(&Path::new(&input).join(item.file))?;
            let mesh = archive
                .file
                .get_object_info(item.path_id)
                .context("missing mesh")?;
            assert_eq!(mesh.m_ClassID, ClassId::Mesh);
        }
        Ok(())
    }
}
