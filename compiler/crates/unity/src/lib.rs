//! Read and write the Unity shader data used by the compiler.
mod archive;
#[cfg(feature = "packaging")]
pub mod audit;
mod blob;
mod compute;
pub mod corpus;
mod d3d;
mod graphics;
#[cfg(feature = "packaging")]
pub mod instancer;
mod interface;
mod layout;
#[cfg(feature = "packaging")]
pub mod managed;
#[cfg(feature = "packaging")]
pub mod mesh;
mod overlay;
mod params;
mod passes;
mod pipelines;
mod point;
mod prepare;
mod readback;
#[cfg(feature = "packaging")]
pub mod settings;
pub mod translation;
mod volume;
#[cfg(feature = "packaging")]
pub mod warmup;

#[cfg(test)]
mod tests;

#[cfg(feature = "packaging")]
pub use archive::check_builtin_ids;
pub use archive::{Inspection, inspect};
pub use compute::ComputeLayout;
pub use interface::Parser as MetalInterfaceParser;
#[cfg(feature = "packaging")]
pub use overlay::replace as replace_objects;
pub use overlay::write_overlay;
pub use pipelines::{Pipelines, Request};
pub use prepare::{Bytecode, prepare, prepare_with_instancing};
pub use readback::{Snapshot, named_snapshot, readback, snapshot};

mod schema {
    include!(concat!(env!("OUT_DIR"), "/schema.rs"));
}
