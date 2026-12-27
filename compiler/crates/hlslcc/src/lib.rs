//! SM4/5 to Metal compiler. Accepts stripped DXBC.
//! D3D register numbers identify resources independently of reflection names.
mod alu;
mod bindings;
mod decode;
mod graphics;
pub mod layout;
mod liveness;
mod metal;
mod values;

use anyhow::Result;
use serde::Serialize;
use std::collections::BTreeMap;

pub use bindings::{Bindings, Resource};
pub use layout::MetalLayout;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Vertex,
    Fragment,
    #[default]
    Compute,
}

/// Metal vector type and slot in the stage interface.
pub type Slot = (&'static str, u32);
const VERTEX_PREPASS: &str = "xlatMtlPrepass";

#[derive(Debug, Serialize)]
pub struct Shader {
    pub stage: Stage,
    /// Run this vertex entry with rasterization disabled before xlatMtlMain,
    /// using the same draw, vertex inputs and resource bindings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vertex_prepass: Option<&'static str>,
    /// Run xlatMtlMain once with rasterization disabled. The output record
    /// contains these four-lane registers in order, or none for side effects.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vertex_capture: Option<Vec<Slot>>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub point_size: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Logical DXBC threadgroup size. Multiply by dispatch counts for the full grid.
    pub threads: Option<[u32; 3]>,
    /// Optional physical Metal threadgroup size. Preserve the full logical grid.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metal_threads: Option<[u32; 3]>,
    /// Minimum constant buffer length in bytes, indexed by b register.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub constants: BTreeMap<u32, u32>,
    /// Byte stride of each device buffer. Zero denotes a raw byte-address view.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub strides: BTreeMap<String, u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<Slot>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<Slot>,
    /// Metal sampler slots requiring a caller-selected depth comparison function.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub comparison_samplers: Vec<u32>,
    /// Metal texture slots requiring Metal 3.1, shaderAtomic usage and the given R32 format.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub atomic_textures: BTreeMap<u32, &'static str>,
    /// D3D register to Metal slot. When bound, sizes[slot] gives the buffer view length in bytes.
    /// An append/consume UAV uN also needs a separate 32-bit buffer at uN_counter.
    pub bindings: Bindings,
    /// Metal argument IDs inside bindings["views"]. Each ID also indexes sizes.
    #[serde(skip_serializing_if = "Bindings::is_empty")]
    pub buffer_arguments: Bindings,
    pub msl: String,
}

/// Translate one DXBC stage. Unsupported instructions fail the whole translation.
pub fn translate(bytes: &[u8]) -> Result<Shader> {
    let (stage, program, interface) = decode::decode(bytes, MetalLayout::default())?;
    metal::emit(stage, program, interface)
}

/// Translate for an explicit pipeline. Returns None if byte-address views
/// require a length table the caller cannot supply. Other failures are errors.
pub fn translate_with_layout(bytes: &[u8], layout: MetalLayout) -> Result<Option<Shader>> {
    use dxbc::shex::InstructionKind as Kind;
    let (stage, program, interface) = decode::decode(bytes, layout)?;
    if interface.layout.buffers == layout::BufferSlots::CallerChecked
        && program
            .instructions
            .iter()
            .any(|i| matches!(i.kind, Kind::DclUavRaw { .. } | Kind::DclResourceRaw { .. }))
    {
        return Ok(None);
    }
    metal::emit(stage, program, interface).map(Some)
}

#[cfg(test)]
mod tests;
