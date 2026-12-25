//! Treat the executable's source and reflection as a single compiler product.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thiserror::Error;

use crate::{Digest, Job, Stage};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphicsReflection {
    pub bindings: Vec<(u8, u8, u8)>,
    pub point_size: bool,
}

/// HLSLcc stores the data slot in the low word. A nonzero high word is the
/// append/consume counter slot plus one (vendor/hlslcc/src/toMetal.cpp).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BufferSlots(pub u32);

impl BufferSlots {
    pub fn pack(data: u8, counter: Option<u8>) -> Result<Self, ProductError> {
        let high = counter.map_or(0, |slot| u32::from(slot) + 1);
        let slots = Self((high << 16) | u32::from(data));
        slots.split()?;
        Ok(slots)
    }

    pub fn split(self) -> Result<(u8, Option<u8>), ProductError> {
        let data = self.0 & 0xffff;
        let counter = (self.0 >> 16).checked_sub(1);
        if data >= 128 || counter.is_some_and(|s| s >= 128 || s == data) {
            return Err(ProductError::Buffer(self.0));
        }
        Ok((data as u8, counter.map(|s| s as u8)))
    }
}

/// The native compute translator reports a tagged stream, consumed by Unity's
/// buffer-layout and kernel adapters. Preserve the native wire names exactly.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum ComputeBinding {
    Input {
        name: String,
        index: i32,
    },
    Cbdecl {
        name: String,
        size: u32,
        count: u32,
    },
    Const {
        name: String,
        offset: i32,
        #[serde(rename = "type")]
        data_type: i32,
        rows: i32,
        cols: i32,
        #[serde(rename = "isMatrix")]
        is_matrix: bool,
        #[serde(rename = "arraySize")]
        array_size: i32,
        used: bool,
    },
    Cbuffer {
        name: String,
        index: u8,
    },
    Texture {
        name: String,
        index: u8,
        sampler: i32,
        ms: bool,
        dim: i32,
        uav: bool,
    },
    Buffer {
        name: String,
        index: BufferSlots,
        uav: bool,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Reflection {
    Graphics(GraphicsReflection),
    Compute(Vec<ComputeBinding>),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Product {
    pub msl: String,
    pub reflection: Reflection,
}

#[derive(Debug, Error)]
pub enum ProductError {
    #[error("invalid packed compute buffer slots {0:#x}")]
    Buffer(u32),
    #[error("shader stage, entry point and reflection do not agree")]
    Stage,
    #[error("duplicate or invalid resource binding at register {0}")]
    Binding(u8),
    #[error("inline sampler s{0} retained a runtime slot")]
    Sampler(u8),
}

impl Stage {
    /// Metal function name emitted by the Unity packer, before driver specialization.
    pub fn metal_entry(self, source: Digest) -> String {
        let prefix = match self {
            Stage::Compute => return "computeMain".into(),
            Stage::Vertex => 'v',
            Stage::Fragment => 'f',
        };
        format!("{prefix}{}", &source.to_string()[..10])
    }
}

impl Product {
    pub fn validate(&self, job: &Job) -> Result<(), ProductError> {
        if self.msl.contains('\0') {
            return Err(ProductError::Stage);
        }
        let mut used = BTreeSet::new();
        match (&self.reflection, job.stage) {
            (Reflection::Compute(rows), Stage::Compute) if self.msl.contains("computeMain") => {
                for row in rows {
                    let (space, slot) = match *row {
                        ComputeBinding::Cbuffer { index, .. } => (0, index),
                        ComputeBinding::Buffer { index, uav, .. } => {
                            let (slot, counter) = index.split()?;
                            if let Some(extra) = counter
                                && (!uav || !used.insert((0, extra)))
                            {
                                return Err(ProductError::Binding(extra));
                            }
                            (0, slot)
                        }
                        ComputeBinding::Texture { index, .. } => (1, index),
                        _ => continue,
                    };
                    if slot >= 128 || !used.insert((space, slot)) {
                        return Err(ProductError::Binding(slot));
                    }
                }
            }
            (Reflection::Graphics(header), Stage::Vertex | Stage::Fragment)
                if self.msl.matches("xlatMtlMain(").count() == 1
                    && !(header.point_size && job.stage == Stage::Fragment) =>
            {
                for &(kind, reg, slot) in &header.bindings {
                    if kind >= 5 || reg >= 128 || slot >= 128 || !used.insert((kind, reg)) {
                        return Err(ProductError::Binding(reg));
                    }
                    if kind == 4 && job.samplers.iter().any(|sampler| sampler.0 == reg) {
                        return Err(ProductError::Sampler(reg));
                    }
                }
            }
            _ => return Err(ProductError::Stage),
        }
        Ok(())
    }

    /// Predict the byte sequence Unity will actually store. The independent
    /// asset reader checks these digests in destination order after packing.
    pub fn packed_digest(&self, stage: Stage) -> Digest {
        Digest::of(self.packed_source(stage).as_bytes())
    }

    pub fn packed_source(&self, stage: Stage) -> String {
        match stage {
            Stage::Compute => {
                let mut packed = String::new();
                for line in self.msl.lines().map(str::trim).filter(|l| !l.is_empty()) {
                    packed.push_str(line);
                    packed.push('\n');
                }
                packed
            }
            Stage::Vertex | Stage::Fragment => {
                let symbol = stage.metal_entry(Digest::of(self.msl.as_bytes()));
                format!("#define xlatMtlMain {symbol}\n{}", self.msl)
            }
        }
    }
}
