//! Pack graphics programs with the exact parameter table of each use.
use super::{GraphicsPlan, Variants};
use crate::{
    blob::{FRAGMENT, Program, Table, VERTEX},
    params::{Parameters, UAV},
    schema::{SerializedProgram, Shader},
};
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};
use unity_shader_plan::{GraphicsReflection, Product, Reflection};

struct Remap<'a> {
    variants: &'a Variants,
    parameters: BTreeMap<(usize, usize), usize>,
    compact: BTreeMap<usize, u32>,
}

impl Remap<'_> {
    fn append(&self, stage: &mut SerializedProgram, kind: u32) -> Result<()> {
        ensure!(
            stage.player_sub_programs.len() == stage.parameter_blob_indices.len(),
            "inconsistent shader tiers"
        );
        for (entries, indices) in stage
            .player_sub_programs
            .iter_mut()
            .zip(&mut stage.parameter_blob_indices)
        {
            ensure!(
                entries.len() == indices.len(),
                "inconsistent shader references"
            );
            for i in 0..entries.len() {
                let mut row = entries[i].clone();
                let program = row.blob_index as usize;
                let params = indices[i] as usize;
                let dest = self
                    .variants
                    .uses
                    .get(&(program, params))
                    .context("missing Metal variant")?;
                let q = self
                    .parameters
                    .get(&(params, program))
                    .copied()
                    .unwrap_or(params);
                row.gpu_program_type = kind as i8;
                row.blob_index = *self.compact.get(dest).context("omitted Metal program")?;
                entries.push(row);
                indices.push(*self.compact.get(&q).context("omitted parameter table")?);
            }
        }
        Ok(())
    }
}

impl GraphicsPlan {
    fn rebind(
        &self,
        records: &mut Vec<Vec<u8>>,
        compiled: &BTreeMap<usize, &GraphicsReflection>,
    ) -> Result<BTreeMap<(usize, usize), usize>> {
        let mut tables = BTreeMap::new();
        for (&q, users) in &self.variants.users {
            for &program in users {
                let key = self
                    .variants
                    .uses
                    .get(&(program, q))
                    .context("unknown graphics variant")?;
                let slots = compiled.get(key).context("missing shader reflection")?;
                let raw = self
                    .lowered
                    .get(&program)
                    .and_then(|p| p.parameters.as_ref())
                    .unwrap_or(&records[q]);
                if raw == &records[q] && slots.bindings.iter().all(|&(_, reg, slot)| reg == slot) {
                    continue;
                }
                let mut parameters = Parameters::parse(raw)?;
                parameters.remap(&slots.bindings);
                let packed = parameters.encode()?;
                if packed != records[q] {
                    tables.insert((q, program), records.len());
                    records.push(packed);
                }
            }
        }
        Ok(tables)
    }

    pub fn pack(
        self,
        shader: &mut Shader,
        products: &[&Product],
        color_tag: Option<&str>,
    ) -> Result<()> {
        ensure!(
            self.variants.stages.len() == products.len(),
            "graphics program count changed"
        );
        if self.layout.expanded {
            self.table.replace_expanded_d3d(shader)?;
        }
        let mut records = self.table.records.clone();
        for (&index, bytes) in &self.layout.replacements {
            records[index].clone_from(bytes);
        }
        records.resize_with(records.len() + self.variants.extra, Vec::new);
        let mut compiled = BTreeMap::new();
        for ((&dest, (source, _)), product) in self.variants.stages.iter().zip(products) {
            let Reflection::Graphics(header) = &product.reflection else {
                anyhow::bail!("expected graphics reflection")
            };
            let original = Program::parse(&self.table.records[*source])?;
            for &(kind, reg, slot) in &header.bindings {
                if i32::from(kind) == UAV {
                    ensure!(
                        matches!(original.kind, 17 | 18) && reg == slot && slot < 8,
                        "Unity random-write targets require a matching fragment slot"
                    );
                }
            }
            if self.selection.layers.contains(source) {
                ensure!(
                    product.msl.contains("render_target_array_index"),
                    "missing vertex array layer"
                );
            }
            records[dest] = original.metal(product)?;
            compiled.insert(dest, header);
        }
        let parameters = self.rebind(&mut records, &compiled)?;
        let compact = !self.selection.omitted.is_empty();
        let indices: BTreeSet<_> = if compact {
            compiled
                .keys()
                .chain(self.variants.users.keys())
                .chain(parameters.values())
                .copied()
                .collect()
        } else {
            (0..records.len()).collect()
        };
        let mut remap = Remap {
            variants: &self.variants,
            parameters,
            compact: BTreeMap::new(),
        };
        let mut retained = Vec::with_capacity(indices.len());
        for index in indices {
            remap.compact.insert(index, retained.len().try_into()?);
            retained.push(std::mem::take(&mut records[index]));
        }
        for (si, sub) in shader.parsed_form.sub_shaders.iter_mut().enumerate() {
            for (pi, pass) in sub.passes.iter_mut().enumerate() {
                if self.selection.omitted.contains(&(si, pi)) {
                    continue;
                }
                remap.append(&mut pass.prog_vertex, VERTEX)?;
                remap.append(&mut pass.prog_fragment, FRAGMENT)?;
            }
        }
        let table = Table {
            segmented: self.table.segmented,
            records: retained,
        };
        table.append_metal(shader, !compact && !table.records.is_empty())?;
        if let Some(tag) = color_tag {
            crate::colors::annotate(shader, &table, tag)?;
        }
        Ok(())
    }
}
