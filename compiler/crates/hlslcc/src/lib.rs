//! Experimental SM4/5 to Metal compiler. Accepts stripped DXBC.
//! D3D register numbers identify resources independently of reflection names.
mod alu;
mod bindings;
mod decode;
mod graphics;
mod liveness;
mod metal;
mod values;

use anyhow::Result;
use serde::Serialize;
use std::collections::BTreeMap;

pub use bindings::{Bindings, Resource};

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

/// Graphics binding changes made by the Unity asset packer. Keys are DXBC
/// registers. A relocated scalar occupies the x lane of its new row.
#[derive(Clone, Default)]
pub struct UnityLayout {
    pub moves: BTreeMap<(u32, u32, u8), u32>,
    pub samplers: BTreeMap<u32, u32>,
    /// Flexible instance cbuffer to (UnityDrawCallInfo slot, rows per record).
    pub instances: BTreeMap<u32, (u32, u32)>,
}

#[derive(Debug, Serialize)]
pub struct Shader {
    pub stage: Stage,
    /// Run this vertex entry with rasterization disabled before xlatMtlMain,
    /// using the same draw, vertex inputs and resource bindings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vertex_prepass: Option<&'static str>,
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
    /// D3D register to Metal slot. For structured buffers, sizes[slot] is the view length in bytes.
    /// An append/consume UAV uN also needs a separate 32-bit buffer at uN_counter.
    pub bindings: Bindings,
    pub msl: String,
}

/// Translate one DXBC stage. Unsupported instructions fail the whole translation.
pub fn translate(bytes: &[u8]) -> Result<Shader> {
    let (stage, program, interface) = decode::decode(bytes, None)?;
    metal::emit(stage, program, interface)
}

/// Emit Unity's named stage interfaces and resource slots. As in native Unity
/// Metal shaders, the caller must keep accesses within each bound buffer.
pub fn translate_unity_graphics(bytes: &[u8], layout: UnityLayout) -> Result<Option<Shader>> {
    translate_unity(bytes, layout, false)
}

/// Keep Unity's original dispatch geometry and bind its inline samplers.
pub fn translate_unity_compute(
    bytes: &[u8],
    samplers: BTreeMap<u32, u32>,
) -> Result<Option<Shader>> {
    translate_unity(
        bytes,
        UnityLayout {
            samplers,
            ..Default::default()
        },
        true,
    )
}

fn translate_unity(bytes: &[u8], layout: UnityLayout, compute: bool) -> Result<Option<Shader>> {
    use dxbc::shex::InstructionKind as Kind;
    let (stage, program, interface) = decode::decode(bytes, Some(layout))?;
    anyhow::ensure!(
        (stage == Stage::Compute) == compute,
        "unexpected Unity shader stage"
    );
    // Byte-address views still require a byte length from the caller.
    if program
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
