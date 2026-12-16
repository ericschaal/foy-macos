use std::{fs, io::Read, path::Path};

use anyhow::{Context, Result, ensure};
use byteorder::{BE, ByteOrder};
use rabex::{objects::ClassId, typetree::TypeTreeNode};

use crate::{
    archive::{Archive, Schemas},
    schema::MESH_HASH,
};

use super::Report;

/// Discover loose player assets including scenes, managers and both built-in
/// resources. Bundles require their own asset graph and cannot be skipped.
pub fn serialized_files(data: &Path) -> Result<Vec<String>> {
    fn visit(data: &Path, folder: &Path, files: &mut Vec<String>) -> Result<()> {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let path = entry.path();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .context("invalid Unity filename")?;
            if name.starts_with('.') || folder == data && matches!(name, "Managed" | "Plugins") {
                continue;
            }
            let kind = entry.file_type()?;
            if kind.is_dir() {
                visit(data, &path, files)?;
                continue;
            }
            ensure!(
                kind.is_file(),
                "expected a regular file at {}",
                path.display()
            );
            if name.ends_with(".resS") || name.ends_with(".resource") {
                continue;
            }
            let relative = path
                .strip_prefix(data)?
                .to_str()
                .context("invalid Unity path")?;
            let mut file = fs::File::open(&path)?;
            let len = file.metadata()?.len();
            let mut header = [0; 48];
            file.read_exact(&mut header[..len.min(48) as usize])?;
            ensure!(
                !header.starts_with(b"UnityFS")
                    && !header.starts_with(b"UnityWeb")
                    && !header.starts_with(b"UnityRaw"),
                "bundle needs a separate mesh inventory in {relative}"
            );
            if BE::read_u32(&header[8..]) == 22 {
                ensure!(
                    len >= 48 && BE::read_u64(&header[24..]) == len,
                    "invalid serialized file size in {relative}"
                );
                files.push(relative.to_owned());
            } else {
                let level = name.strip_prefix("level").unwrap_or(name);
                ensure!(
                    !name.ends_with(".assets")
                        && (level.is_empty() || !level.bytes().all(|b| b.is_ascii_digit())),
                    "expected Unity serialized format 22 in {relative}"
                );
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    visit(data, data, &mut files)?;
    files.sort();
    Ok(files)
}

pub(super) struct Consumer {
    pub name: String,
    pub fields: Vec<Vec<String>>,
}

fn mesh_fields(node: &TypeTreeNode, path: &mut Vec<String>, fields: &mut Vec<Vec<String>>) {
    if node.m_Type == "PPtr<Mesh>" {
        fields.push(path.clone());
        return;
    }
    for child in &node.children {
        path.push(child.m_Name.clone());
        mesh_fields(child, path, fields);
        path.pop();
    }
}

/// Consult the actual type tree once per type in each file. In particular we
/// do not assume that every native mesh pointer lives in a renderer.
pub(super) fn consumers(
    archive: &Archive,
    schemas: &Schemas,
    report: &mut Report,
) -> Result<Vec<Option<Consumer>>> {
    let file = &archive.file;
    let version = file
        .m_UnityVersion
        .as_ref()
        .context("missing Unity version")?;
    ensure!(
        (version.major, version.minor) == (2022, 3),
        "unsupported Unity mesh layout {version}"
    );
    let mut result = Vec::with_capacity(file.m_Types.len());
    for (index, ty) in file.m_Types.iter().enumerate() {
        let kind = ty.m_ClassID;
        if kind == ClassId::MonoBehaviour {
            result.push(None);
            continue;
        }
        let node = file.get_typetree_for_type_id(index.try_into()?, kind, schemas)?;
        let direct = node.contains_type("PPtr<Mesh>");
        if direct
            || matches!(
                kind,
                ClassId::Mesh
                    | ClassId::Cloth
                    | ClassId::GameObject
                    | ClassId::Transform
                    | ClassId::RectTransform
            )
        {
            ensure!(
                ty.m_OldTypeHash == node.hash(),
                "unsupported native layout for {kind:?}"
            );
        }
        if kind == ClassId::Mesh {
            ensure!(ty.m_OldTypeHash == MESH_HASH, "unsupported Mesh schema");
        }
        if !direct && kind != ClassId::Cloth {
            result.push(None);
            continue;
        }
        let name = node.m_Type.clone();
        let mut fields = Vec::new();
        mesh_fields(&node, &mut Vec::new(), &mut fields);
        if !fields.is_empty() {
            let previous = report
                .schemas
                .entry(name.clone())
                .or_insert_with(|| fields.clone());
            ensure!(previous == &fields, "conflicting {name} layouts");
        }
        result.push(Some(Consumer { name, fields }));
    }
    Ok(result)
}
