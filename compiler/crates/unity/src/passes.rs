//! Select a supported pass only when its stages prove equivalent for every
//! tier and keyword combination of a geometry layer-routing pass.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use byteorder::{ByteOrder, LittleEndian as LE};
use dxbc::chunks::signature::parse_signature;

use crate::{
    blob::{self, Table},
    d3d::Container,
    schema::{SerializedPass, SerializedProgram, Shader},
};

pub const GRAPHICS: u32 = 6;
const GEOMETRY: u32 = 8;
const ARRAY_LAYER: u32 = 4;
pub type PassId = (usize, usize);

#[derive(Debug, Clone)]
pub struct Entry {
    pub tier: usize,
    pub index: usize,
    pub program: usize,
    pub parameters: usize,
    pub keywords: Vec<u16>,
}

pub fn entries(stage: &SerializedProgram) -> Result<Vec<Entry>> {
    let mut items = Vec::new();
    ensure!(
        stage.player_sub_programs.len() == stage.parameter_blob_indices.len(),
        "different shader and parameter tier counts"
    );
    for (tier, (rows, params)) in stage
        .player_sub_programs
        .iter()
        .zip(&stage.parameter_blob_indices)
        .enumerate()
    {
        ensure!(
            rows.len() == params.len(),
            "different shader and parameter variant counts"
        );
        for (index, (row, &q)) in rows.iter().zip(params).enumerate() {
            if matches!(row.gpu_program_type, 15..=18) {
                items.push(Entry {
                    tier,
                    index,
                    program: row.blob_index as usize,
                    parameters: q as usize,
                    keywords: row.keyword_indices.clone(),
                });
            }
        }
    }
    Ok(items)
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Semantic {
    pub name: String,
    pub index: u32,
    pub system: u32,
    pub ty: u32,
    pub mask: u8,
}

pub type Field = (Semantic, u32, u8);

pub fn fields(container: &Container<'_>, tag: &[u8; 4]) -> Result<Vec<Field>> {
    let bytes = container.chunk(tag).context("missing D3D signature")?;
    ensure!(
        bytes.len() >= 8 && LE::read_u32(&bytes[4..]) == 8,
        "invalid signature offset"
    );
    let count = LE::read_u32(bytes) as usize;
    ensure!(count <= (bytes.len() - 8) / 24, "truncated D3D signature");
    let fields = parse_signature(std::str::from_utf8(tag)?, bytes);
    ensure!(fields.len() == count, "incomplete signature");
    fields
        .into_iter()
        .map(|f| {
            ensure!(
                !f.semantic_name.is_empty() && (1..=15).contains(&f.mask),
                "invalid signature field"
            );
            let s = Semantic {
                name: f.semantic_name.to_ascii_uppercase(),
                index: f.semantic_index,
                system: f.system_value,
                ty: f.component_type,
                mask: f.mask,
            };
            Ok((s, f.register, f.rw_mask))
        })
        .collect()
}

type Signature = BTreeSet<Semantic>;

pub fn signature(dx: &Container<'_>, tag: &[u8; 4]) -> Result<Signature> {
    Ok(fields(dx, tag)?.into_iter().map(|f| f.0).collect())
}

pub fn dx_at(table: &Table, id: usize) -> Result<Container<'_>> {
    Container::parse(
        table
            .records
            .get(id)
            .context("program index outside shader table")?,
    )
}

struct Interface {
    inputs: Signature,
    outputs: Signature,
    program: usize,
}
type Variants = BTreeMap<(usize, BTreeSet<u16>), Interface>;

fn interfaces(stage: &SerializedProgram, base: i8, table: &Table) -> Result<Variants> {
    let mut variants = Variants::new();
    for (tier, group) in stage.player_sub_programs.iter().enumerate() {
        for row in group
            .iter()
            .filter(|p| (base..=base + 1).contains(&p.gpu_program_type))
        {
            let program = row.blob_index as usize;
            let dx = dx_at(table, program)?;
            ensure!(
                blob::kind(&table.records[program]) == Some(row.gpu_program_type as u32),
                "shader type mismatch"
            );
            let interface = Interface {
                inputs: signature(&dx, b"ISGN")?,
                outputs: signature(&dx, b"OSGN")?,
                program,
            };
            ensure!(
                variants
                    .insert(
                        (tier, row.keyword_indices.iter().copied().collect()),
                        interface
                    )
                    .is_none(),
                "duplicate tier and keyword combination"
            );
        }
    }
    Ok(variants)
}

fn equivalent(
    original: &SerializedPass,
    candidate: &SerializedPass,
    table: &Table,
) -> Result<Option<BTreeSet<usize>>> {
    let mut state = original.state.clone();
    state.gpu_program_id = candidate.state.gpu_program_id;
    if candidate.program_mask != GRAPHICS
        || state != candidate.state
        || original.ty != candidate.ty
        || original.tags != candidate.tags
        || original.name != candidate.name
        || original.use_name != candidate.use_name
        || original.texture_name != candidate.texture_name
    {
        return Ok(None);
    }
    let gs = interfaces(&original.prog_geometry, 19, table)?;
    let vs = interfaces(&original.prog_vertex, 15, table)?;
    let ps = interfaces(&original.prog_fragment, 17, table)?;
    if gs.is_empty() || vs.keys().ne(gs.keys()) || ps.keys().ne(gs.keys()) {
        return Ok(None);
    }
    let direct = interfaces(&candidate.prog_vertex, 15, table)?;
    let frag = interfaces(&candidate.prog_fragment, 17, table)?;
    let mut layers = BTreeSet::new();
    for (key, g) in &gs {
        let (Some(v), Some(p)) = (direct.get(key), frag.get(key)) else {
            return Ok(None);
        };
        let extra = g
            .outputs
            .difference(&g.inputs)
            .map(|s| s.system)
            .collect::<Vec<_>>();
        if extra != [ARRAY_LAYER]
            || !g.inputs.is_subset(&g.outputs)
            || vs[key].inputs != v.inputs
            || vs[key].outputs != g.inputs
            || g.outputs != v.outputs
            || p.inputs != ps[key].inputs
            || p.outputs != ps[key].outputs
            || !p.inputs.is_subset(&g.outputs)
        {
            return Ok(None);
        }
        layers.insert(v.program);
    }
    Ok(Some(layers))
}

#[derive(Default)]
pub struct Selection {
    pub omitted: BTreeSet<PassId>,
    pub skipped: BTreeSet<usize>,
    pub layers: BTreeSet<usize>,
}

pub fn select(shader: &Shader, table: &Table) -> Result<Selection> {
    let subs = &shader.parsed_form.sub_shaders;
    let mut result = Selection::default();
    let mut kept = BTreeSet::new();
    for (si, sub) in subs.iter().enumerate() {
        let mut required = Vec::new();
        for (pi, pass) in sub.passes.iter().enumerate() {
            if pass.program_mask & !GRAPHICS != 0 {
                ensure!(
                    pass.program_mask == GRAPHICS | GEOMETRY,
                    "unsupported stage mask on pass {si}/{pi}"
                );
                required.push((pi, pass));
            }
        }
        if required.is_empty() {
            continue;
        }
        // Unity selects one subshader. All required passes need distinct
        // equivalents within one alternative, in the original order.
        for alt in subs.iter().filter(|a| {
            a.tags == sub.tags
                && a.lod == sub.lod
                && a.passes.iter().all(|p| p.program_mask & !GRAPHICS == 0)
        }) {
            let mut candidates = alt.passes.iter();
            let mut matches = Vec::new();
            for &(pi, pass) in &required {
                for candidate in candidates.by_ref() {
                    if let Some(layers) = equivalent(pass, candidate, table)? {
                        matches.push((pi, layers));
                        break;
                    }
                }
            }
            if matches.len() == required.len() {
                for (pi, layers) in matches {
                    result.omitted.insert((si, pi));
                    result.layers.extend(layers);
                }
                break;
            }
        }
        ensure!(
            required
                .iter()
                .all(|(pi, _)| result.omitted.contains(&(si, *pi))),
            "no equivalent vertex layer pass for geometry subshader {si}"
        );
    }
    if result.omitted.is_empty() {
        return Ok(result);
    }
    for (si, sub) in subs.iter().enumerate() {
        for (pi, p) in sub.passes.iter().enumerate() {
            let dest = if result.omitted.contains(&(si, pi)) {
                &mut result.skipped
            } else {
                &mut kept
            };
            for stage in [&p.prog_vertex, &p.prog_fragment, &p.prog_geometry] {
                dest.extend(
                    stage
                        .player_sub_programs
                        .iter()
                        .flatten()
                        .map(|row| row.blob_index as usize),
                );
            }
        }
    }
    result.skipped.retain(|i| !kept.contains(i));
    Ok(result)
}
