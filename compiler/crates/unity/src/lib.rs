//! Read and write the Unity shader data used by the compiler.
mod archive;
mod blob;
mod compute;
mod d3d;
mod graphics;
mod layout;
mod params;
mod passes;
mod point;
mod prepare;
mod readback;
mod volume;

pub use archive::{Inspection, inspect};
pub use prepare::{Bytecode, prepare};
pub use readback::readback;

mod schema {
    include!(concat!(env!("OUT_DIR"), "/schema.rs"));
}
