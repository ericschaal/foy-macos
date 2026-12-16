//! Vertex descriptors supported by the player's single-stream Metal warmup path.

use crate::schema::{ChannelInfo, Mesh};

pub(super) struct Layout {
    pub packed: String,
    pub compressed: bool,
}

impl Layout {
    pub fn from_mesh(mesh: Mesh) -> Result<Self, &'static str> {
        let compressed = mesh.mesh_compression != 0;
        let channels = &mesh.vertex_data.channels;
        let multiple = channels
            .iter()
            .any(|c| c.stream != 0 && c.dimension & 15 != 0);
        let reason = if compressed {
            "compressed_mesh"
        } else if multiple {
            "multiple_streams"
        } else {
            "layout"
        };
        if mesh.sub_meshes.is_empty() || mesh.sub_meshes.iter().any(|s| s.topology != 0) {
            return Err(reason);
        }
        let packed = if compressed {
            decompressed(&mesh)
        } else {
            authored(channels)
        }
        .ok_or(reason)?;
        Ok(Self { packed, compressed })
    }
}

fn authored(channels: &[ChannelInfo]) -> Option<String> {
    // VertexAttributeFormat -> component size. ChannelInfo's high nibble is flags.
    const WIDTHS: [u8; 12] = [4, 2, 1, 1, 2, 2, 1, 1, 2, 2, 4, 4];
    let mut packed = Vec::new();
    let mut offset = 0;
    for (attribute, channel) in channels.iter().enumerate() {
        let size = channel.dimension & 15;
        if size == 0 {
            continue;
        }
        let width = size * WIDTHS.get(usize::from(channel.format))?;
        if attribute > 13
            || size > 4
            || channel.stream != 0
            || width % 4 != 0
            || channel.offset != offset
        {
            return None;
        }
        packed.extend([attribute as u8, channel.format, size, channel.stream]);
        offset += width;
    }
    (packed.first() == Some(&0)).then(|| hex::encode(packed))
}

fn decompressed(mesh: &Mesh) -> Option<String> {
    // Unity 2022.3 starts a static decompression with default Float32 channels.
    // Skinned or blend-shape meshes may instead split across several streams.
    let vertex = &mesh.vertex_data;
    if !(1..=3).contains(&mesh.mesh_compression)
        || vertex.vertex_count != 0
        || !vertex.data_size.is_empty()
        || !mesh.index_buffer.is_empty()
        || vertex.channels.len() != 14
        || vertex.channels.iter().any(|c| *c != ChannelInfo::default())
        || mesh.stream_data != Default::default()
        || mesh.shapes != Default::default()
        || !mesh.bind_pose.is_empty()
        || !mesh.bone_name_hashes.is_empty()
        || mesh.root_bone_name_hash != 0
        || !mesh.bones_aabb.is_empty()
        || !mesh.variable_bone_count_weights.data.is_empty()
    {
        return None;
    }
    let packed = &mesh.compressed_mesh;
    // Each UV nibble stores presence in bit 2 and dimension minus one in bits 0..1.
    let uv_sets = match packed.uv_info {
        0x5 => 1,
        0x55 => 2,
        _ => return None,
    };
    let vertices = u64::from(packed.vertices.num_items) / 3;
    let indices = u64::from(packed.triangles.num_items);
    if vertices == 0
        || indices == 0
        || indices % 3 != 0
        || mesh
            .sub_meshes
            .iter()
            .map(|s| u64::from(s.index_count))
            .sum::<u64>()
            != indices
    {
        return None;
    }

    // PackedBitVector and PackedFloatVector share these three wire fields.
    macro_rules! check {
        ($field:ident, $items:expr) => {{
            let row = &packed.$field;
            let n = $items;
            if u64::from(row.num_items) != n
                || (n != 0 && !(1..=32).contains(&row.bit_size))
                || row.data.len() as u64 != (n * u64::from(row.bit_size)).div_ceil(8)
            {
                return None;
            }
        }};
    }
    check!(vertices, vertices * 3);
    check!(normals, vertices * 2);
    check!(normal_signs, vertices);
    check!(tangents, vertices * 2);
    check!(tangent_signs, vertices * 2);
    check!(uv, vertices * uv_sets * 2);
    check!(float_colors, 0);
    check!(weights, 0);
    check!(bone_indices, 0);
    check!(triangles, indices);

    // Position, normal, tangent and one or two UVs. There is no color channel.
    let mut channels = vec![0, 0, 3, 0, 1, 0, 3, 0, 2, 0, 4, 0, 4, 0, 2, 0];
    if uv_sets == 2 {
        channels.extend([5, 0, 2, 0]);
    }
    Some(hex::encode(channels))
}
