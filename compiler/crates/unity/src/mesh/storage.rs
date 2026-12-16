//! Round-trip complete generated Mesh records. Unused vertex streams and other
//! objects in a shader overlay are left intact.
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use byteorder::LE;
use rabex::{objects::ClassId, serde_typetree as tree, typetree::TypeTreeNode};
use unity_shader_plan::Digest;

use crate::{
    archive::{Archive, Schemas},
    overlay,
    schema::{MESH_HASH, Mesh, StreamingInfo},
};

use super::{
    Access, Change,
    graph::{Decision, State},
};

impl State {
    fn new(mesh: &Mesh, bytes: &[u8]) -> Self {
        let vertices = match mesh.vertex_data.vertex_count {
            0 => mesh.compressed_mesh.vertices.num_items / 3,
            count => count,
        };
        Self {
            digest: Digest::of(bytes),
            kept: mesh.keep_vertices && mesh.keep_indices,
            readable: mesh.is_readable,
            streamed: mesh.stream_data.size,
            compressed: mesh.mesh_compression != 0,
            vertices,
        }
    }

    pub fn decode(bytes: &[u8], node: &TypeTreeNode) -> Result<Self> {
        Ok(Self::new(
            &tree::from_slice::<Mesh, LE>(bytes, node)?,
            bytes,
        ))
    }
}

/// A loose stream must be an adjacent regular file. Reject archive URIs,
/// subdirectories, traversal, links, short reads and overflowing lengths.
pub(super) fn read_stream(folder: &Path, link: &StreamingInfo) -> Result<Vec<u8>> {
    let name = Path::new(&link.path);
    ensure!(
        name.file_name() == Some(name.as_os_str())
            && !link.path.contains(['\\', ':'])
            && name.extension().is_some_and(|ext| ext == "resS"),
        "unsupported vertex stream path {:?}",
        link.path
    );
    let path = folder.join(name);
    ensure!(
        path.symlink_metadata()?.is_file(),
        "invalid vertex stream {}",
        path.display()
    );
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    ensure!(
        (1..=i32::MAX as u32).contains(&link.size)
            && link
                .offset
                .checked_add(u64::from(link.size))
                .is_some_and(|end| end <= len),
        "invalid mesh byte range in {}",
        link.path
    );
    file.seek(SeekFrom::Start(link.offset))?;
    let mut data = vec![0; link.size as usize];
    file.read_exact(&mut data)?;
    Ok(data)
}

pub(super) fn prepare(
    mesh: &mut Mesh,
    access: Access,
    read: impl FnOnce(&StreamingInfo) -> Result<Vec<u8>>,
) -> Result<()> {
    if access == Access::Draw {
        return Ok(());
    }
    let link = &mut mesh.stream_data;
    let vertices = &mut mesh.vertex_data;
    if link.size != 0 {
        ensure!(
            vertices.data_size.is_empty()
                && mesh.mesh_compression == 0
                && mesh.compressed_mesh.vertices.num_items == 0
                && vertices.vertex_count > 0,
            "ambiguous streamed mesh storage"
        );
        let data = read(link)?;
        ensure!(data.len() == link.size as usize, "short vertex stream");
        vertices.data_size = data;
        *link = StreamingInfo::default();
    } else {
        ensure!(
            link.path.is_empty() && link.offset == 0,
            "dangling vertex stream reference"
        );
    }
    ensure!(
        !vertices.data_size.is_empty() || mesh.compressed_mesh.vertices.num_items != 0,
        "CPU mesh consumer has no vertex data"
    );
    if access == Access::Read {
        mesh.is_readable = true;
    } else if !mesh.is_readable {
        mesh.keep_vertices = true;
        mesh.keep_indices = true;
    }
    Ok(())
}

fn encode(
    raw: &[u8],
    node: &TypeTreeNode,
    edit: &Decision,
    folder: &Path,
) -> Result<(Change, Vec<u8>)> {
    let access = edit.usage.access;
    ensure!(
        Digest::of(raw) == edit.state.digest,
        "mesh changed since analysis"
    );
    let mut mesh = tree::from_slice::<Mesh, LE>(raw, node)?;
    ensure!(
        tree::to_vec::<_, LE>(&mesh, node)? == raw,
        "lossy Mesh round trip"
    );
    let original_flags = (mesh.is_readable, mesh.keep_vertices, mesh.keep_indices);
    let stream = mesh.stream_data.clone();
    prepare(&mut mesh, access, |link| read_stream(folder, link))?;
    let bytes = tree::to_vec::<_, LE>(&mesh, node)?;
    let mut after = tree::from_slice::<Mesh, LE>(&bytes, node)?;
    let state = State::new(&after, &bytes);
    ensure!(state.satisfies(access), "mesh access requirement unmet");
    ensure!(
        after.vertex_data.data_size == mesh.vertex_data.data_size
            && after.stream_data == mesh.stream_data,
        "incorrect inline vertex data"
    );
    let change = Change {
        path_id: edit.path_id,
        access,
        reasons: edit.usage.reasons.clone(),
        source_sha256: edit.state.digest,
        sha256: state.digest,
        inline_bytes: (stream.size > 0).then_some(stream.size),
        vertices_sha256: (stream.size > 0).then(|| Digest::of(&after.vertex_data.data_size)),
    };
    // Undo exactly the allowed fields and require byte equality. This also
    // protects blend shapes, indices and compressed vertex data.
    (after.is_readable, after.keep_vertices, after.keep_indices) = original_flags;
    if stream.size > 0 {
        after.stream_data = stream;
        after.vertex_data.data_size.clear();
    }
    ensure!(
        tree::to_vec::<_, LE>(&after, node)? == raw,
        "unexpected mesh payload change"
    );
    Ok((change, bytes))
}

pub(super) fn apply(
    data: &Path,
    destination: &Path,
    name: &str,
    edits: &[&Decision],
    schemas: &Schemas,
) -> Result<Vec<Change>> {
    let source = data.join(name);
    let folder = source.parent().context("missing mesh directory")?;
    let path = destination.join(name);
    ensure!(
        path.canonicalize()? == path && source.canonicalize()? == source,
        "linked mesh asset"
    );
    let archive = Archive::open(&path)?;
    let mut changes = Vec::new();
    let mut updates = BTreeMap::new();
    for edit in edits {
        let id = edit.path_id;
        let info = archive
            .file
            .get_object_info(id)
            .context("missing staged mesh")?;
        let node = archive.file.get_typetree_for(info, schemas)?;
        let ty = archive
            .file
            .m_Types
            .get(usize::try_from(info.m_TypeID)?)
            .context("missing mesh type")?;
        ensure!(
            info.m_ClassID == ClassId::Mesh
                && ty.m_OldTypeHash == MESH_HASH
                && node.hash() == MESH_HASH,
            "unexpected staged Mesh schema at {id}"
        );
        let (change, bytes) = encode(&archive.raw(info)?, &node, edit, folder)
            .with_context(|| format!("mesh {id}"))?;
        changes.push(change);
        updates.insert(id, bytes);
    }
    overlay::replace(&path, &updates)?;
    Ok(changes)
}
