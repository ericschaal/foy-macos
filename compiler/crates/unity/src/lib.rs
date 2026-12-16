//! Read and write the Unity shader data used by the compiler.
mod archive;
mod blob;
mod colors;
mod compute;
mod d3d;
mod graphics;
mod interface;
mod layout;
#[cfg(feature = "packaging")]
pub mod mesh;
mod overlay;
mod params;
mod passes;
mod pipelines;
mod point;
mod prepare;
mod readback;
mod volume;
#[cfg(feature = "packaging")]
pub mod warmup;

#[cfg(test)]
mod tests;

pub use archive::{Inspection, inspect};
pub use overlay::write_overlay;
pub use pipelines::{Pipelines, Request};
pub use prepare::{Bytecode, prepare};
pub use readback::{Snapshot, readback, snapshot};

mod schema {
    include!(concat!(env!("OUT_DIR"), "/schema.rs"));
}
