//! Read and write the Unity shader data used by the compiler.
mod archive;
mod blob;
mod readback;

pub use archive::{Inspection, inspect};
pub use readback::readback;

mod schema {
    include!(concat!(env!("OUT_DIR"), "/schema.rs"));
}
