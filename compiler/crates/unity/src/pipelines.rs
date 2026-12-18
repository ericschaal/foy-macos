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

struct Variant<T> {
    tier: usize,
    keywords: Keywords,
    source: T,
}

impl<T> Variant<T> {
    fn key(&self, shared: &Keywords) -> (usize, Keywords) {
        (self.tier, &self.keywords & shared)
    }
}

struct Stage<T> {
    variants: Vec<Variant<T>>,
    keywords: Keywords,
}

impl<T: Copy> Stage<T> {
    fn match_fragments<K: Ord>(
        self,
        fragment: Self,
        identity: impl Fn(T) -> K,
        mut visit: impl FnMut(T, Option<&BTreeMap<K, T>>) -> Result<()>,
    ) -> Result<()> {
        let shared = &self.keywords & &fragment.keywords;
        let mut grouped = BTreeMap::new();
        for row in self.variants {
            grouped
                .entry(row.key(&shared))
                .or_insert_with(BTreeMap::new)
                .insert(identity(row.source), row.source);
        }
        for row in fragment.variants {
            visit(row.source, grouped.get(&row.key(&shared)))?;
        }
        Ok(())
    }
}

// Survey original DXBC pairs without requiring a converted Metal player.
// Tier and shared keywords are scoped to one pass, never the entire shader.
pub(crate) fn source_pairs(
    pass: &crate::schema::SerializedPass,
    programs: &[Option<(u32, Digest)>],
    pairs: &mut BTreeSet<Pair>,
) -> Result<()> {
    if pass.program_mask != passes::GRAPHICS {
        return Ok(());
    }
    let stage = |program: &SerializedProgram, kinds: std::ops::RangeInclusive<u32>| -> Result<_> {
        let mut keywords = Keywords::new();
        let mut variants = Vec::new();
        for entry in passes::entries(program)? {
            let &(kind, source) = programs
                .get(entry.program)
                .and_then(Option::as_ref)
                .context("missing D3D stage in pass")?;
            ensure!(kinds.contains(&kind), "D3D stage mismatch in pass");
            keywords.extend(&entry.keywords);
            variants.push(Variant {
                tier: entry.tier,
                keywords: entry.keywords.into_iter().collect(),
                source,
            });
        }
        Ok(Stage { variants, keywords })
    };
    let vs = stage(&pass.prog_vertex, 15..=16)?;
    let fs = stage(&pass.prog_fragment, 17..=18)?;
    vs.match_fragments(
        fs,
        |digest| digest,
        |fragment, candidates| {
            if let Some(matches) = candidates {
                pairs.extend(matches.keys().map(|&vertex| (vertex, fragment)));
            }
            Ok(())
        },
    )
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

impl Request<'_> {
    pub fn programs(&self) -> Pair {
        (self.1, self.2)
    }

    pub fn color_count(&self) -> usize {
        self.4.len()
    }
}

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
    ) -> Result<Stage<&'a Interface>> {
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
        vertex: Stage<&Interface>,
        fragment: Stage<&Interface>,
        identical: bool,
    ) -> Result<()> {
        // A single representative per output interface suffices for the ABI audit.
        vertex.match_fragments(
            fragment,
            |vs| (&vs.varyings, vs.point),
            |fs, candidates| {
                let Some(candidates) = candidates else {
                    ensure!(!identical, "shared output has no matching vertex interface");
                    *self.unmatched.entry(name.to_owned()).or_default() += 1;
                    return Ok(());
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
                Ok(())
            },
        )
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
