//! Build a deterministic, scene-ranked Metal warmup catalogue from a Unity
//! player's loose assets. Weights count renderer material slots, not GPU draws.

mod layout;
mod scene;
#[cfg(test)]
mod tests;
mod variants;

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    fs::Permissions,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use tempfile::Builder;
use unity_shader_plan::Digest;

use crate::archive::{Archive, Schemas};
use crate::schema::ObjectReference;
use scene::{Catalog, Scene, Source};
use variants::Variant;

// Bounds of the managed catalogue reader. Scene masks use non-negative Int64s.
const MAX_ROWS: usize = 8192;
const MAX_LINE: usize = 1024;
const MAX_BYTES: usize = 1024 * 1024;

#[derive(Default, Debug, Serialize)]
pub struct Report {
    pub format: u8,
    pub backend: &'static str,
    pub rows: usize,
    pub bytes: usize,
    pub sha256: String,
    pub scenes: usize,
    pub scene_rows: Vec<usize>,
    pub pass_rows: BTreeMap<u8, usize>,
    pub material_combinations: usize,
    pub shader_names: usize,
    /// Ordered triples of resource alias, external asset name and shader path ID.
    #[serde(skip)]
    pub shader_resources: Vec<(String, String, i64)>,
    /// The persisted catalogue uses Unity's one-based external file indices.
    #[serde(rename = "shader_resources")]
    references_by_slot: Vec<ObjectReference>,
    pub mesh_renderers: usize,
    pub other_renderers: BTreeMap<String, usize>,
    pub references: usize,
    pub covered_references: usize,
    pub compressed_references: usize,
    pub compressed_meshes: usize,
    pub disabled_references: usize,
    pub covered_disabled_references: usize,
    pub disabled_only_rows: usize,
    pub skipped: BTreeMap<&'static str, usize>,
}

impl Report {
    fn skip(&mut self, reason: &'static str, count: usize) {
        *self.skipped.entry(reason).or_default() += count;
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Row<'a> {
    source: &'a Source,
    name: &'a str,
    layout: &'a str,
    variant: Variant,
}

#[derive(Default)]
struct Weight {
    active: usize,
    total: usize,
    scenes: u64,
}

type Rows<'a> = BTreeMap<Row<'a>, Weight>;

fn rank<'a>(scenes: &[Scene], catalog: &'a Catalog, report: &mut Report) -> Result<Rows<'a>> {
    let mut rows = Rows::new();
    let mut combinations = BTreeSet::new();
    let mut compressed = BTreeSet::new();
    for (index, scene) in scenes.iter().enumerate() {
        for (slot, &count) in scene {
            let layout = match catalog.meshes.get(&slot.mesh) {
                Some(Ok(layout)) => layout,
                Some(Err(reason)) => {
                    report.skip(reason, count);
                    continue;
                }
                None => {
                    report.skip("missing_mesh", count);
                    continue;
                }
            };
            let shader = catalog
                .materials
                .get(&slot.material)
                .and_then(|(source, material)| {
                    catalog
                        .shaders
                        .get(source)
                        .map(|passes| (source, material, passes))
                });
            let Some((source, material, passes)) = shader else {
                report.skip("missing_shader", count);
                continue;
            };

            // Several passes or tiers can produce the same request. Count a
            // material slot once per unique variant and once towards coverage.
            let variants = passes.variants(material, slot.lighting);
            if variants.is_empty() {
                report.skip("no_variant", count);
                continue;
            }
            report.covered_references += count;
            if !slot.enabled {
                report.covered_disabled_references += count;
            }
            if layout.compressed {
                report.compressed_references += count;
                compressed.insert(&slot.mesh);
            }
            combinations.insert((&slot.material, &layout.packed));
            for variant in variants {
                let row = Row {
                    source,
                    name: &passes.name,
                    layout: &layout.packed,
                    variant,
                };
                let weight = rows.entry(row).or_default();
                if slot.enabled {
                    weight.active += count;
                }
                weight.total += count;
                weight.scenes |= 1 << index;
            }
            ensure!(rows.len() <= MAX_ROWS, "too many Metal warmup rows");
        }
    }
    ensure!(!rows.is_empty(), "no supported Metal warmup rows");
    report.compressed_meshes = compressed.len();
    report.material_combinations = combinations.len();
    Ok(rows)
}

fn slots<'a>(
    externals: impl Iterator<Item = &'a str>,
    sources: BTreeSet<&'a Source>,
    prefix: &str,
    report: &mut Report,
) -> Result<BTreeMap<&'a Source, usize>> {
    // Match the exact one-based external index in globalgamemanagers. Different
    // asset files can define unrelated shaders with the same display name.
    let mut indices = BTreeMap::<String, Vec<usize>>::new();
    for (index, file) in externals.enumerate() {
        indices
            .entry(file.to_lowercase())
            .or_default()
            .push(index + 1);
    }
    let mut ordered = BTreeMap::new();
    for source in sources {
        let ids = indices
            .get(&source.file.to_lowercase())
            .map(Vec::as_slice)
            .unwrap_or_default();
        ensure!(
            ids.len() == 1 && source.id != 0,
            "missing or ambiguous external shader in {}",
            source.file
        );
        ensure!(
            ordered.insert((ids[0], source.id), source).is_none(),
            "ambiguous shader reference"
        );
    }
    let mut slots = BTreeMap::new();
    for (i, ((file_id, path_id), source)) in ordered.into_iter().enumerate() {
        slots.insert(source, i);
        report.references_by_slot.push(ObjectReference {
            file_id: file_id.try_into()?,
            path_id,
        });
        report
            .shader_resources
            .push((format!("{prefix}/{i:04}"), source.file.clone(), source.id));
    }
    Ok(slots)
}

fn encode(
    rows: &Rows<'_>,
    slots: &BTreeMap<&Source, usize>,
    report: &mut Report,
) -> Result<String> {
    let mut sorted = Vec::with_capacity(rows.len());
    for (row, weight) in rows {
        let slot = *slots
            .get(row.source)
            .context("unregistered warmup shader")?;
        sorted.push((row, weight, slot));
    }
    // All enabled draws precede rows reached only through dormant renderers.
    sorted.sort_unstable_by_key(|&(row, weight, slot)| {
        (
            Reverse(weight.active),
            Reverse(weight.total),
            row.variant.mode,
            row.name,
            slot,
            row.layout,
            Reverse(row.variant.keywords.len()),
            &row.variant.keywords,
        )
    });

    let mut output = String::new();
    let mut names = BTreeSet::new();
    report.scene_rows.resize(report.scenes, 0);
    for (row, weight, slot) in sorted {
        let keys = &row.variant.keywords;
        ensure!(
            !row.name.is_empty() && !row.name.chars().any(|c| c < ' '),
            "invalid warmup shader name"
        );
        ensure!(
            keys.iter()
                .all(|key| !key.is_empty() && !key.chars().any(|c| c < ' ' || c.is_whitespace())),
            "invalid warmup keyword"
        );
        let pass = row.variant.mode.number();
        let line = format!(
            "{}\t{pass}\t{}\t{}\t{}\t{slot:04}",
            weight.scenes,
            row.name,
            row.layout,
            keys.join(" ")
        );
        ensure!(
            line.encode_utf16().count() <= MAX_LINE,
            "warmup row exceeds the player limit"
        );
        output.push_str(&line);
        output.push('\n');
        ensure!(
            output.len() <= MAX_BYTES,
            "warmup plan exceeds the player byte limit"
        );

        names.insert(row.name);
        for (index, count) in report.scene_rows.iter_mut().enumerate() {
            *count += usize::from(weight.scenes & (1 << index) != 0);
        }
        *report.pass_rows.entry(pass).or_default() += 1;
        report.disabled_only_rows += usize::from(weight.active == 0);
    }
    report.shader_names = names.len();
    report.rows = rows.len();
    report.bytes = output.len();
    report.sha256 = Digest::of(output.as_bytes()).to_string();
    Ok(output)
}

/// Read staged Metal assets and emit a headerless UTF-8 TSV. The caller must
/// register the returned resource aliases in the staged player's ResourceManager.
pub fn build(data: &Path, destination: &Path, resource_prefix: &str) -> Result<Report> {
    ensure!(
        !resource_prefix.is_empty()
            && resource_prefix
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')),
        "invalid warmup resource prefix"
    );
    let data = data.canonicalize()?;
    let settings = Archive::open(&data.join("globalgamemanagers"))?;
    let schemas = Schemas::embedded();
    let count = scene::count(&settings, &schemas)?;
    let mut report = Report {
        format: 2,
        backend: "metal-async",
        scenes: count,
        ..Report::default()
    };
    let mut scenes = Vec::with_capacity(count);
    for i in 0..count {
        scenes.push(
            scene::scan(&data, i, &schemas, &mut report)
                .with_context(|| format!("scanning level{i}"))?,
        );
    }

    let catalog = Catalog::collect(&data, &scenes, &schemas)?;
    let rows = rank(&scenes, &catalog, &mut report)?;
    let sources = rows.keys().map(|row| row.source).collect();
    let slots = slots(
        settings.file.externals_paths(),
        sources,
        resource_prefix,
        &mut report,
    )?;
    let output = encode(&rows, &slots, &mut report)?;
    let parent = destination
        .parent()
        .context("missing warmup output directory")?;
    let mut file = Builder::new()
        .permissions(Permissions::from_mode(0o644))
        .tempfile_in(parent)?;
    file.write_all(output.as_bytes())?;
    file.persist_noclobber(destination)?;
    Ok(report)
}
