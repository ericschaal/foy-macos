//! Plan the renderer table before translating any individual program.
mod pack;
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use std::collections::BTreeMap;
use unity_shader_plan::{InlineSampler, InstanceArray, Relocation, Stage};

use crate::{
    blob::{self, D3D11, Table},
    d3d::Container,
    layout::{self, Layout},
    params::Parameters,
    passes::{self, Selection},
    schema::Shader,
};

#[derive(Default, PartialEq, Eq)]
pub struct Lowered {
    pub code: Vec<u8>,
    pub constants: Option<usize>,
    pub parameters: Option<Vec<u8>>,
}

pub struct Input {
    pub stage: Stage,
    pub bytecode: Vec<u8>,
    pub moves: Vec<Relocation>,
    pub samplers: Vec<InlineSampler>,
    pub instances: Vec<InstanceArray>,
}

#[derive(Default)]
struct Variants {
    // Parameter table to users in first-use order.
    users: IndexMap<usize, Vec<usize>>,
    // Program and parameter table to Metal program index.
    uses: BTreeMap<(usize, usize), usize>,
    // Metal program index to original D3D program and inline states.
    stages: BTreeMap<usize, (usize, Vec<InlineSampler>)>,
    extra: usize,
}

impl Variants {
    fn gather(shader: &Shader, table: &Table, selection: &Selection) -> Result<Self> {
        let mut result = Self::default();
        for (si, sub) in shader.parsed_form.sub_shaders.iter().enumerate() {
            for (pi, pass) in sub.passes.iter().enumerate() {
                if selection.omitted.contains(&(si, pi)) {
                    continue;
                }
                for (vertex, stage) in [(true, &pass.prog_vertex), (false, &pass.prog_fragment)] {
                    for entry in passes::entries(stage)? {
                        let program = entry.program;
                        let ty = table.records.get(program).and_then(|b| blob::kind(b));
                        ensure!(
                            matches!((vertex, ty), (true, Some(15 | 16)) | (false, Some(17 | 18)))
                                && !selection.skipped.contains(&program),
                            "bad stage reference {program}"
                        );
                        let group = result.users.entry(entry.parameters).or_default();
                        if !group.contains(&program) {
                            group.push(program);
                        }
                    }
                }
            }
        }
        let mut assigned = BTreeMap::new();
        for (&q, programs) in &result.users {
            let raw = table.records.get(q).context("missing parameter entry")?;
            let samplers = Parameters::parse(raw)?.inline_samplers()?;
            for &program in programs {
                let target = *assigned
                    .entry((program, samplers.clone()))
                    .or_insert_with(|| {
                        let dest = if result.stages.contains_key(&program) {
                            result.extra += 1;
                            table.records.len() + result.extra - 1
                        } else {
                            program
                        };
                        result.stages.insert(dest, (program, samplers.clone()));
                        dest
                    });
                result.uses.insert((program, q), target);
            }
        }
        for (index, raw) in table.records.iter().enumerate() {
            if selection.skipped.contains(&index) {
                continue;
            }
            if matches!(blob::kind(raw), Some(15..=18)) {
                result.stages.entry(index).or_insert((index, Vec::new()));
            } else if matches!(blob::kind(raw), Some(19..=22)) {
                anyhow::bail!("unsupported stage in program {index}");
            }
        }
        Ok(result)
    }
}

pub struct GraphicsPlan {
    table: Table,
    selection: Selection,
    layout: Layout,
    variants: Variants,
    lowered: BTreeMap<usize, Lowered>,
}

impl GraphicsPlan {
    pub fn prepare(shader: &mut Shader, instancing: bool) -> Result<Self> {
        ensure!(shader.platforms == [D3D11], "expected one D3D11 renderer");
        let mut table = Table::read(shader, D3D11)?;
        let selection = passes::select(shader, &table)?;
        let layout = layout::prepare(shader, &mut table, &selection, instancing)?;
        let variants = Variants::gather(shader, &table, &selection)?;
        ensure!(
            !variants.stages.is_empty()
                || (table.records.is_empty()
                    && shader.stage_counts == [1]
                    && shader
                        .parsed_form
                        .sub_shaders
                        .iter()
                        .all(|s| s.passes.is_empty())),
            "shader has passes but no supported graphics programs"
        );
        let mut lowered = crate::point::plan(shader, &table, &layout, &selection)?;
        if let Some((id, program)) = crate::volume::plan(shader, &table)? {
            ensure!(
                lowered.insert(id, program).is_none(),
                "overlapping graphics transformations"
            );
        }
        Ok(Self {
            table,
            selection,
            layout,
            variants,
            lowered,
        })
    }

    pub fn inputs(&self) -> Result<Vec<Input>> {
        self.variants
            .stages
            .values()
            .map(|(index, samplers)| {
                let lowered = self.lowered.get(index);
                let raw = self
                    .table
                    .records
                    .get(*index)
                    .context("program outside shader table")?;
                let actual = lowered.map_or(raw.as_slice(), |s| &s.code);
                let relocate = lowered.map_or(Some(*index), |s| s.constants);
                let moves = relocate
                    .and_then(|id| self.layout.moves.get(&id))
                    .cloned()
                    .unwrap_or_default();
                let stage = if matches!(blob::kind(raw), Some(15 | 16)) {
                    Stage::Vertex
                } else {
                    Stage::Fragment
                };
                let bytecode = Container::parse(actual)?.graphics(&moves, samplers)?;
                Ok(Input {
                    stage,
                    bytecode,
                    moves,
                    samplers: samplers.clone(),
                    instances: relocate
                        .and_then(|id| self.layout.instances.get(&id))
                        .cloned()
                        .unwrap_or_default(),
                })
            })
            .collect()
    }
}
