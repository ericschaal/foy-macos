//! Match stage variants by tier and shared keywords, then check their interfaces.
//! Keep descriptor planning independent of the Objective-C device checker.
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use anyhow::{Context, Result, ensure};
use unity_shader_plan::Digest;

use crate::{
    blob::{self, FRAGMENT, Table, VERTEX},
    colors,
    interface::{self, Interface, Slots},
    params::{Names, Parameters},
    passes::{self, Selection},
    schema::{SerializedProgram, Shader},
};

type Keywords = BTreeSet<u16>;
type Pair = (Digest, Digest);

struct Variant<'a> {
    tier: usize,
    keywords: Keywords,
    source: &'a Interface,
}

impl Variant<'_> {
    fn key(&self, shared: &Keywords) -> (usize, Keywords) {
        (self.tier, &self.keywords & shared)
    }
}

struct Stage<'a> {
    variants: Vec<Variant<'a>>,
    keywords: Keywords,
}

struct Descriptor {
    attributes: Slots,
    colors: Slots,
    point: bool,
}

#[derive(Default)]
pub struct Pipelines {
    pairs: BTreeMap<String, BTreeMap<Pair, Descriptor>>,
    widened: BTreeMap<Digest, BTreeSet<u32>>,
    identical: BTreeSet<Digest>,
    pub unmatched: BTreeMap<String, usize>,
}

/// Native check-links request. The order is part of the checker protocol.
#[derive(serde::Serialize)]
pub struct Request<'a>(pub &'a str, Digest, Digest, &'a Slots, Slots, bool);

struct Tables<'a> {
    d3d: &'a Table,
    metal: &'a Table,
    interfaces: &'a BTreeMap<usize, Interface>,
    selection: Selection,
    rgb: BTreeMap<usize, BTreeSet<u32>>,
}

impl<'a> Tables<'a> {
    fn rgb_slots(&mut self, source: usize) -> Result<&BTreeSet<u32>> {
        if let Entry::Vacant(slot) = self.rgb.entry(source) {
            let code = passes::dx_at(self.d3d, source)?;
            let targets = passes::signature(&code, b"OSGN")?
                .into_iter()
                .filter(|f| f.name == "SV_TARGET" && f.mask == 7)
                .map(|f| f.index)
                .collect();
            slot.insert(targets);
        }
        Ok(&self.rgb[&source])
    }

    fn stage(
        &mut self,
        program: &SerializedProgram,
        names: &Names,
        kind: u32,
        omitted: bool,
        catalog: &mut Pipelines,
    ) -> Result<Stage<'a>> {
        let mut variants = Vec::new();
        let mut keywords = Keywords::new();
        let common = Parameters::common(names, &program.common_parameters)?;
        let mut provided = BTreeMap::new();
        let valid = if kind == VERTEX { 15..=16 } else { 17..=18 };
        ensure!(
            program.player_sub_programs.len() == program.parameter_blob_indices.len(),
            "stage tiers differ"
        );
        for (tier, (rows, indices)) in program
            .player_sub_programs
            .iter()
            .zip(&program.parameter_blob_indices)
            .enumerate()
        {
            ensure!(rows.len() == indices.len(), "stage parameter count differs");
            let count = rows
                .iter()
                .take_while(|row| valid.contains(&row.gpu_program_type))
                .count();
            if omitted {
                ensure!(count == rows.len(), "unsupported pass has Metal stages");
                continue;
            }
            ensure!(rows.len() == count * 2, "missing or extra Metal variant");
            for (i, source) in rows[..count].iter().enumerate() {
                let target = &rows[count + i];
                let mut expected = source.clone();
                expected.blob_index = target.blob_index;
                expected.gpu_program_type = kind as i8;
                ensure!(target == &expected, "stage keyword or capability mismatch");
                let before = source.blob_index as usize;
                ensure!(
                    self.d3d.records.get(before).and_then(|b| blob::kind(b))
                        == Some(source.gpu_program_type as u32),
                    "incorrect D3D stage reference"
                );
                let after = target.blob_index as usize;
                let interface = self.interfaces.get(&after).context("missing Metal stage")?;
                ensure!(interface.kind == kind, "stage type mismatch");
                ensure!(
                    !self.selection.layers.contains(&before) || interface.layer,
                    "missing vertex array layer output"
                );
                let params = indices[count + i] as usize;
                if let Entry::Vacant(slot) = provided.entry(params) {
                    let bytes = self
                        .metal
                        .records
                        .get(params)
                        .context("missing Metal parameter table")?;
                    slot.insert(interface::provided(common.clone(), bytes)?);
                }
                let slots = &provided[&params];
                ensure!(
                    interface.required.is_subset(slots),
                    "program {after} is missing bindings {:?}",
                    interface.required.difference(slots).collect::<Vec<_>>()
                );
                if kind == FRAGMENT {
                    let rgb = self.rgb_slots(before)?;
                    if !rgb.is_empty() {
                        let linked = catalog
                            .widened
                            .entry(interface.digest)
                            .or_insert_with(|| rgb.clone());
                        ensure!(linked == rgb, "inconsistent RGB output slots");
                    }
                }
                let keys: Keywords = target.keyword_indices.iter().copied().collect();
                keywords.extend(&keys);
                variants.push(Variant {
                    tier,
                    keywords: keys,
                    source: interface,
                });
            }
        }
        Ok(Stage { variants, keywords })
    }
}

impl Pipelines {
    pub(crate) fn include(
        &mut self,
        shader: &Shader,
        d3d: &Table,
        metal: &Table,
        interfaces: &BTreeMap<usize, Interface>,
        tag: Option<&str>,
    ) -> Result<()> {
        let mut tables = Tables {
            d3d,
            metal,
            interfaces,
            selection: passes::select(shader, d3d)?,
            rgb: BTreeMap::new(),
        };
        let shared_output = colors::verified(shader, metal, tag)?;
        for (si, sub) in shader.parsed_form.sub_shaders.iter().enumerate() {
            for (pi, pass) in sub.passes.iter().enumerate() {
                let omitted = tables.selection.omitted.contains(&(si, pi));
                let names = Names::from_pass(pass)?;
                let vertex = tables.stage(&pass.prog_vertex, &names, VERTEX, omitted, self)?;
                let fragment =
                    tables.stage(&pass.prog_fragment, &names, FRAGMENT, omitted, self)?;
                self.pair(&shader.parsed_form.name, vertex, fragment, shared_output)?;
            }
        }
        Ok(())
    }

    fn pair(
        &mut self,
        name: &str,
        vertex: Stage<'_>,
        fragment: Stage<'_>,
        identical: bool,
    ) -> Result<()> {
        let shared = &vertex.keywords & &fragment.keywords;
        let mut grouped = BTreeMap::new();
        for row in vertex.variants {
            let vs = row.source;
            // Keep one representative per output interface, including point topology.
            grouped
                .entry(row.key(&shared))
                .or_insert_with(BTreeMap::new)
                .insert((&vs.varyings, vs.point), vs);
        }
        for row in fragment.variants {
            let fs = row.source;
            let Some(candidates) = grouped.get(&row.key(&shared)) else {
                ensure!(!identical, "shared output has no matching vertex interface");
                *self.unmatched.entry(name.to_owned()).or_default() += 1;
                continue;
            };
            if identical {
                self.identical.insert(fs.digest);
            }
            let pairs = self.pairs.entry(name.to_owned()).or_default();
            for vs in candidates.values() {
                ensure!(
                    fs.varyings.is_subset(&vs.varyings),
                    "incompatible varyings in {name}"
                );
                pairs
                    .entry((vs.digest, fs.digest))
                    .or_insert_with(|| Descriptor {
                        attributes: vs.attributes.clone(),
                        colors: fs.colors.clone(),
                        point: vs.point,
                    });
            }
        }
        Ok(())
    }

    pub fn requests(&self) -> Result<Vec<Request<'_>>> {
        let mut requests = Vec::new();
        for (name, pairs) in &self.pairs {
            for (&(vs, fs), d) in pairs {
                let mut add =
                    |colors| requests.push(Request(name, vs, fs, &d.attributes, colors, d.point));
                add(d.colors.clone());
                if self.identical.contains(&fs) {
                    ensure!(
                        d.colors == [("float4".to_owned(), 0), ("float4".to_owned(), 1)],
                        "invalid shared color output layout"
                    );
                    add(d.colors[..1].to_vec());
                }
                if let Some(rgb) = self.widened.get(&fs) {
                    for format in ["rgb11", "rgba8", "bgra8"] {
                        let mut colors = d.colors.clone();
                        for (ty, slot) in &mut colors {
                            if rgb.contains(&u32::from(*slot)) {
                                *ty = format.to_owned();
                            }
                        }
                        add(colors);
                    }
                }
            }
        }
        Ok(requests)
    }
}
