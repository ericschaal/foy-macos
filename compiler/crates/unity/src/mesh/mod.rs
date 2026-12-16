//! Infer CPU mesh access from serialized Unity consumers. Merge requirements
//! by file and local path ID before editing the private player.
mod graph;
mod hierarchy;
mod inventory;
mod scan;
mod storage;

#[cfg(test)]
mod tests;

use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::Serialize;

use crate::archive::Schemas;
pub use graph::{Change, Report};
pub use inventory::serialized_files;

/// Stronger requirements subsume weaker ones. Only scripts need public Mesh API access.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Access {
    #[default]
    Draw,
    Retain,
    Read,
}

/// An additional consumer discovered outside Unity's native type trees.
#[derive(Debug)]
pub struct Requirement {
    pub file: String,
    pub path_id: i64,
    pub reason: String,
    pub access: Access,
}

/// Inspect the verified source and apply required mesh replacements to the staged
/// copy only. Its shader objects may have changed, but all selected mesh records
/// must still match the source byte for byte.
pub fn convert(
    data: &Path,
    destination: &Path,
    managed: impl IntoIterator<Item = Requirement>,
) -> Result<Report> {
    let source = data.canonicalize()?;
    let target = destination.canonicalize()?;
    ensure!(
        source.is_dir()
            && target.is_dir()
            && !target.starts_with(&source)
            && !source.starts_with(&target),
        "expected separate source and staged Unity data directories"
    );
    let schemas = Schemas::embedded();
    let mut graph = scan::analyze(&source, &schemas)?;
    for item in managed {
        graph.record(Some((item.file, item.path_id)), &item.reason, item.access);
    }
    let mut report = graph.finish()?;
    let mut converted = std::collections::BTreeMap::new();
    for (name, edits) in report.edits() {
        ensure!(
            !name.starts_with("Resources/"),
            "a built-in resource needs a mesh conversion in {name}"
        );
        let changes = storage::apply(&source, &target, name, &edits, &schemas)
            .with_context(|| format!("preparing meshes in {name}"))?;
        converted.insert(name.to_owned(), changes);
    }
    report.converted = converted;
    Ok(report)
}
