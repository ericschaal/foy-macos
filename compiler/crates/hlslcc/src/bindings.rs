//! A t or u register alone cannot distinguish a texture from a device buffer.
//! Keep that information until the host has built its resource tables.
use serde::Serialize;
use std::{collections::BTreeMap, fmt, ops::Index};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Resource {
    Constant(u32),
    Buffer(u32),
    Texture(u32),
    WritableBuffer(u32),
    WritableTexture(u32),
    Counter(u32),
    /// One normalized Metal float2 per sample of texture tN, in sample order.
    SamplePositions(u32),
    VertexOutput,
    VertexCount,
    Sampler(u32),
    ViewSizes,
    ViewTable,
}

impl fmt::Display for Resource {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Constant(i) => write!(out, "b{i}"),
            Self::Buffer(i) | Self::Texture(i) => write!(out, "t{i}"),
            Self::WritableBuffer(i) | Self::WritableTexture(i) => write!(out, "u{i}"),
            Self::Counter(i) => write!(out, "u{i}_counter"),
            Self::SamplePositions(i) => write!(out, "t{i}_positions"),
            Self::VertexOutput => out.write_str("vertex_output"),
            Self::VertexCount => out.write_str("vertex_count"),
            Self::Sampler(i) => write!(out, "s{i}"),
            Self::ViewSizes => out.write_str("sizes"),
            Self::ViewTable => out.write_str("views"),
        }
    }
}

// Keep the public name-to-slot JSON and its deterministic lexical order.
#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Binding {
    #[serde(skip)]
    resource: Resource,
    slot: u32,
}

#[derive(Debug, Default, Serialize)]
#[serde(transparent)]
pub struct Bindings(BTreeMap<String, Binding>);

impl Bindings {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn insert(&mut self, resource: Resource, slot: u32) -> anyhow::Result<()> {
        let previous = self
            .0
            .insert(resource.to_string(), Binding { resource, slot });
        anyhow::ensure!(previous.is_none(), "duplicate Metal argument {resource}");
        Ok(())
    }

    pub fn typed(&self) -> impl Iterator<Item = (Resource, u32)> + '_ {
        self.0.values().map(|b| (b.resource, b.slot))
    }

    pub fn get(&self, name: &str) -> Option<&u32> {
        self.0.get(name).map(|b| &b.slot)
    }

    pub fn contains_key(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }
}

impl Index<&str> for Bindings {
    type Output = u32;

    fn index(&self, name: &str) -> &u32 {
        &self.0[name].slot
    }
}
