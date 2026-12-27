//! The pipeline contract supplied by the caller. No asset formats, packed
//! sampler bits or engine metadata cross this boundary.
use crate::Stage;
use anyhow::{Result, ensure};
use std::collections::BTreeMap;

#[derive(Clone, Default)]
pub struct MetalLayout {
    pub stage: StageLayout,
    pub buffers: BufferSlots,
    pub textures: TextureSlots,
    /// The caller binds a valid texture at every size and sample query.
    pub bound_textures: bool,
    pub samplers: SamplerSlots,
}

#[derive(Clone, Default)]
pub enum StageLayout {
    /// Register-based graphics with optional prepass, or a retileable kernel.
    #[default]
    Standalone,
    /// One graphics draw with attributes in declaration order and named varyings.
    Graphics(GraphicsLayout),
    /// Preserve the original dispatch counts and threadgroup dimensions.
    FixedKernel,
}

#[derive(Clone, Default)]
pub struct GraphicsLayout {
    /// (buffer, row, lane) to the x lane of a replacement row.
    pub moves: BTreeMap<(u32, u32, u8), u32>,
    /// Flexible instance cbuffer to (draw parameters, rows per record).
    pub instances: BTreeMap<u32, (u32, u32)>,
    /// Subtract base_instance when this preprocessor symbol is enabled.
    pub relative_instance_if: Option<&'static str>,
    pub fused_mad: bool,
    pub guard_zero_normals: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum BufferSlots {
    /// Device buffers at 14..29 then unused constant slots. Byte lengths in buffer(29).
    /// Oversized standalone kernel layouts use a reflected Metal argument buffer.
    #[default]
    WithSizes,
    /// Pin uN to buffer(N). The caller must guarantee in-bounds structured access.
    CallerChecked,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum TextureSlots {
    /// The standalone API's lexical ordering, with writable views first.
    #[default]
    Lexical,
    WritableFirst,
    /// Pin uN to texture(N), assigning reads to the remaining slots.
    FixedWrites,
}

#[derive(Clone, Default)]
pub enum SamplerSlots {
    #[default]
    Registers,
    /// Embed the specified states and pack all other samplers from zero.
    Compact(BTreeMap<u32, InlineSampler>),
}

#[derive(Clone, Copy)]
pub struct InlineSampler {
    pub filter: Filter,
    pub address: [AddressMode; 3],
    pub compare_greater_equal: bool,
}

#[derive(Clone, Copy)]
pub enum Filter {
    Nearest,
    Bilinear,
    Trilinear,
}

#[derive(Clone, Copy)]
pub enum AddressMode {
    Repeat,
    ClampToEdge,
    MirroredRepeat,
}

impl MetalLayout {
    pub(crate) fn graphics(&self) -> Option<&GraphicsLayout> {
        match &self.stage {
            StageLayout::Graphics(layout) => Some(layout),
            _ => None,
        }
    }

    pub(crate) fn validate(&self, stage: Stage) -> Result<()> {
        match &self.stage {
            StageLayout::Standalone => (),
            StageLayout::FixedKernel => {
                ensure!(stage == Stage::Compute, "expected a compute kernel")
            }
            StageLayout::Graphics(layout) => {
                ensure!(stage != Stage::Compute, "expected a graphics stage");
                if let Some(name) = layout.relative_instance_if {
                    ensure!(
                        !name.is_empty()
                            && !name.as_bytes()[0].is_ascii_digit()
                            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                        "invalid instance mode symbol"
                    );
                }
            }
        }
        Ok(())
    }
}
