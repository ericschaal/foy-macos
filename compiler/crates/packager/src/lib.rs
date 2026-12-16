//! Package verified Unity Mono installations for Apple silicon.
mod app;
mod binaries;
mod files;
mod icon;
mod managed;
mod runtime;
mod signing;
mod source;

pub use app::{Bundle, Contents, Identity, SHADER_RECEIPT};
pub use binaries::{audit_binaries, library_payload};
pub use files::{cache_directory, copy, copy_tree, fetch, output, run, sha256, verify};
pub use managed::{Assembly, Origin, expected_assemblies};
pub use runtime::Runtime;
pub use signing::{sign, verify_signature};
pub use source::{Installation, Inventory, SourceReport};
pub use unity_mac::{
    bundle, driver::Compilation, gpu, paths::resolve_output, planning::Source, run_bounded,
};
