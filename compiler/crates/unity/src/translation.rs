//! Adapt a prepared Unity job to a typed Metal layout. Only this layer
//! interprets Unity sampler words, indirect draw flags and resource tags.
use crate::{Bytecode, params};
use anyhow::{Result, bail, ensure};
use hlslcc::{Resource, Shader, layout::*, translate_with_layout};
use std::collections::BTreeMap;
use unity_shader_plan::{GraphicsReflection, Job, Product, Reflection, Stage};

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
pub fn translate_graphics(bytes: &[u8], layout: UnityLayout) -> Result<Option<Shader>> {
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
            bound_textures: true,
            samplers: samplers(layout.samplers)?,
        },
    )
}

/// Unity serializes the original dispatch geometry and remaps compute textures.
pub fn translate_compute(bytes: &[u8], states: BTreeMap<u32, u32>) -> Result<Option<Shader>> {
    translate_with_layout(
        bytes,
        MetalLayout {
            stage: StageLayout::FixedKernel,
            buffers: BufferSlots::CallerChecked,
            textures: TextureSlots::WritableFirst,
            bound_textures: true,
            samplers: samplers(states)?,
        },
    )
}

/// Translate a prepared graphics job from the player or a verified offline replay.
pub fn rust_graphics(job: &Job, code: &[u8]) -> Result<Option<Product>> {
    let layout = UnityLayout {
        moves: job
            .moves
            .iter()
            .map(|m| ((m.0.into(), m.1.into(), m.2), m.3.into()))
            .collect(),
        samplers: job.samplers.iter().map(|s| (s.0.into(), s.1)).collect(),
        instances: job
            .instances
            .iter()
            .map(|a| (a.0.into(), (a.1.into(), a.2.into())))
            .collect(),
    };
    ensure!(
        layout.moves.len() == job.moves.len()
            && layout.samplers.len() == job.samplers.len()
            && layout.instances.len() == job.instances.len(),
        "duplicate Unity graphics layout entries"
    );
    let Some(shader) = translate_graphics(code, layout)? else {
        return Ok(None);
    };
    ensure!(
        matches!(
            (job.stage, shader.stage),
            (Stage::Vertex, hlslcc::Stage::Vertex) | (Stage::Fragment, hlslcc::Stage::Fragment)
        ),
        "graphics stage disagrees with bytecode"
    );
    ensure!(
        shader.vertex_prepass.is_none() && shader.vertex_capture.is_none(),
        "Unity requires a single graphics draw"
    );
    ensure!(
        shader.atomic_textures.is_empty(),
        "Unity cannot bind atomic textures in a graphics draw"
    );
    let mut bindings = Vec::new();
    for (resource, slot) in shader.bindings.typed() {
        let (kind, reg) = match resource {
            Resource::Texture(i) => (params::TEXTURE, i),
            Resource::Constant(i) => (params::CONSTANT, i),
            Resource::Buffer(i) => (params::BUFFER, i),
            Resource::WritableBuffer(i) | Resource::WritableTexture(i) => (params::UAV, i),
            Resource::Sampler(i) => (params::SAMPLER, i),
            Resource::Counter(_)
            | Resource::ViewSizes
            | Resource::ViewTable
            | Resource::SamplePositions(_)
            | Resource::VertexOutput
            | Resource::VertexCount => {
                bail!("unexpected graphics binding {resource}")
            }
        };
        bindings.push((kind.try_into()?, reg.try_into()?, slot.try_into()?));
    }
    bindings.sort_unstable();
    Ok(Some(Product {
        msl: shader.msl,
        reflection: Reflection::Graphics(GraphicsReflection {
            bindings,
            point_size: shader.point_size,
        }),
    }))
}

impl Bytecode {
    /// Translate a prepared job, returning None only when the host cannot
    /// provide the view lengths needed for a byte-address buffer.
    pub fn translate_rust(&self, job: &Job) -> Result<Option<Product>> {
        let code = self.get(job.bytecode)?;
        if job.stage != Stage::Compute {
            return rust_graphics(job, code);
        }
        let layout = self.compute_layout(job.bytecode)?;
        let Some(shader) = translate_compute(code, layout.inline.clone())? else {
            return Ok(None);
        };
        ensure!(
            shader.metal_threads.is_none() && shader.atomic_textures.is_empty(),
            "unsupported Unity dispatch or texture requirements"
        );
        layout
            .bind(
                shader.msl,
                shader.bindings.typed().collect(),
                &shader.constants,
            )
            .map(Some)
    }
}
