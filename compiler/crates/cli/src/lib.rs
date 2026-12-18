//! Shared compiler API. The CLI and the application packager use the same
//! planner, native tools, cache validation, and shader readback.
pub mod bundle;
mod cache;
pub mod driver;
pub mod gpu;
pub mod paths;
pub mod planning;
mod tools;
mod translation;

pub use tools::{Backend, Toolchain, run as run_bounded};
pub use translation::translate as translate_dxbc;
