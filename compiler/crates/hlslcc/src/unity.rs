//! Compatibility entry points. Convert Unity's packed values to a Metal
//! pipeline layout before decoding the shader.
use crate::{Shader, layout::*, translate_with_layout};
use anyhow::{Result, bail, ensure};
use std::collections::BTreeMap;

#[derive(Clone, Default)]
pub struct UnityLayout {
    pub moves: BTreeMap<(u32, u32, u8), u32>,
    pub samplers: BTreeMap<u32, u32>,
    /// Flexible instance cbuffer to (UnityDrawCallInfo slot, rows per record).
    pub instances: BTreeMap<u32, (u32, u32)>,
}

fn sampler(state: u32) -> Result<InlineSampler> {
    ensure!(state < 512, "invalid inline sampler state");
    let filter = match state & 3 {
        0 => Filter::Nearest,
        1 => Filter::Bilinear,
        2 => Filter::Trilinear,
        _ => bail!("invalid sampler filter"),
    };
    let address = |shift: u32| -> Result<_> {
        Ok(match (state >> shift) & 3 {
            0 => AddressMode::Repeat,
            1 => AddressMode::ClampToEdge,
            2 => AddressMode::MirroredRepeat,
            _ => bail!("invalid sampler address"),
        })
    };
    Ok(InlineSampler {
        filter,
        address: [address(2)?, address(4)?, address(6)?],
        compare_greater_equal: state & 256 != 0,
    })
}

fn samplers(states: BTreeMap<u32, u32>) -> Result<SamplerSlots> {
    states
        .into_iter()
        .map(|(i, s)| Ok((i, sampler(s)?)))
        .collect::<Result<_>>()
        .map(SamplerSlots::Compact)
}

/// Unity binds random-write targets directly and supplies no view-size table.
pub fn translate_unity_graphics(bytes: &[u8], layout: UnityLayout) -> Result<Option<Shader>> {
    translate_with_layout(
        bytes,
        MetalLayout {
            stage: StageLayout::Graphics(GraphicsLayout {
                moves: layout.moves,
                instances: layout.instances,
                relative_instance_if: Some("UNITY_SUPPORT_INDIRECT_BUFFERS"),
                fused_mad: true,
                guard_zero_normals: true,
            }),
            buffers: BufferSlots::CallerChecked,
            textures: TextureSlots::FixedWrites,
            samplers: samplers(layout.samplers)?,
        },
    )
}

/// Unity serializes the original dispatch geometry and remaps compute textures.
pub fn translate_unity_compute(bytes: &[u8], states: BTreeMap<u32, u32>) -> Result<Option<Shader>> {
    translate_with_layout(
        bytes,
        MetalLayout {
            stage: StageLayout::FixedKernel,
            buffers: BufferSlots::CallerChecked,
            textures: TextureSlots::WritableFirst,
            samplers: samplers(states)?,
        },
    )
}
