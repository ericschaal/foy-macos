//! Package verified Unity Mono installations for Apple silicon.
//!
//! Staging a title without native plug-ins, given a fully verified installation,
//! matching runtime and private build directory. The caller decides which
//! packages to rebuild and when to publish the result.
//!
//! ```no_run
//! use std::{num::NonZeroUsize, path::Path};
//! use anyhow::{Result, ensure};
//! use unity_packager::{
//!     Bundle, Compilation, Identity, Installation, Runtime, Source, SHADER_RECEIPT,
//!     audit_binaries, bundle,
//! };
//! use unity_serialized::{managed, mesh, settings};
//!
//! fn stage(input: &Installation, player: &Runtime, identity: &Identity<'_>,
//!          work: &Path, tools: &Path, packages: &Path) -> Result<()> {
//!     let compilation = Compilation {
//!         input: Source { source: input.data.clone(), tools: Some(tools.into()) },
//!         jobs: NonZeroUsize::MIN,
//!         cache: Some(work.join("cache")),
//!     };
//!     let pack = bundle::build(&compilation, &work.join("shaders"), None)?;
//!     let app = Bundle::at(&work.join("Player.app"));
//!     let contents = app.stage(input, player, &pack, packages)?;
//!     ensure!(contents.omitted_windows_plugins.is_empty(), "review native plug-ins");
//!     let (reads, _audit) = managed::analyze(&input.data)?;
//!     mesh::convert(&input.data, &app.data, reads)?;
//!     settings::apply(&app.data, false, &[], None)?;
//!     app.finish(player, identity, Default::default(), pack)?;
//!     audit_binaries(&app.contents, identity.executable)?;
//!     bundle::verify_receipt(
//!         &app.data, &app.resources.join(SHADER_RECEIPT), Some(&input.data), None, None,
//!     )?;
//!     Ok(())
//! }
//! ```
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
pub use runtime::{Runtime, UNITY_2022_3_7F1, UnityRelease};
pub use signing::{sign, verify_signature};
pub use source::{Installation, Inventory, SourceReport};
pub use unity_mac::{
    Backend as ShaderBackend, bundle, driver::Compilation, gpu, paths::resolve_output,
    planning::Source, run_bounded,
};
