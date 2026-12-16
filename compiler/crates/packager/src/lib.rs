//! Package verified Unity Mono installations for Apple silicon.
mod files;
mod signing;
mod runtime;
mod source;

pub use files::{copy, copy_tree, fetch, output, run, sha256, verify};
pub use runtime::Runtime;
pub use signing::{sign, verify_signature};
pub use source::{Installation, Inventory, SourceReport};
