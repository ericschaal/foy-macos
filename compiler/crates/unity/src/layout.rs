//! Plan scalar relocations across both stages and every variant of one pass.
//! The Windows tables keep their original offsets. Replacements belong to Metal.
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet, HashMap, btree_map::Entry as MapEntry};
use unity_shader_plan::{InstanceArray, Relocation};

use crate::{
    blob::Table,
    params::{BUFFER, CONSTANT, Field, Group, Names, Parameters, SAMPLER, TEXTURE},
    passes::{Entry, Selection, entries},
    schema::{SerializedProgram, Shader},
};

#[derive(Default)]
pub struct Layout {
    pub moves: BTreeMap<usize, Vec<Relocation>>,
    pub instances: BTreeMap<usize, Vec<InstanceArray>>,
    pub replacements: BTreeMap<usize, Vec<u8>>,
    pub expanded: bool,
}

pub(crate) fn custom(name: &str) -> bool {
    !name.is_empty()
        && !name
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("Unity"))
}

pub(crate) fn trailing_scalars<'a>(
    fields: impl Iterator<Item = &'a Field> + Clone,
) -> Vec<&'a Field> {
    let ends: BTreeSet<_> = fields
        .clone()
        .filter(|p| p.cols == 3 && p.rows == 1 && p.array == 0)
        .map(|p| i64::from(p.offset) + 12)
        .collect();
    fields
        .filter(|p| {
            p.rows == 1 && p.cols == 1 && p.array == 0 && ends.contains(&i64::from(p.offset))
        })
        .collect()
}

#[derive(Default)]
struct RegisterSet {
    used: BTreeSet<u16>,
    assigned: BTreeMap<String, u16>,
}

impl RegisterSet {
    fn reserve(&mut self, group: &Group) -> Result<()> {
        for p in &group.fields {
            ensure!(
                p.offset >= 0
                    && p.offset % 4 == 0
                    && p.array >= 0
                    && (1..=4).contains(&p.rows)
                    && (1..=4).contains(&p.cols),
                "invalid layout for {}",
                p.name
            );
            let len = if p.array > 0 || p.matrix != 0 {
                i64::from(p.array.max(1)) * i64::from(p.rows) * 16
            } else if p.cols == 3 {
                16
            } else {
                i64::from(p.cols) * 4
            };
            let end = (i64::from(p.offset) + len + 15) / 16;
            ensure!(
                end <= 4096,
                "constant {} exceeds D3D register capacity",
                p.name
            );
            self.used.extend((p.offset / 16) as u16..end as u16);
        }
        for st in &group.structs {
            ensure!(
                st.offset >= 0 && st.size >= 0 && st.array >= 0,
                "invalid structured parameter"
            );
            let start = st.offset / 16;
            let end =
                i64::from(start) + (i64::from(st.size) + 15) / 16 * i64::from(st.array.max(1));
            ensure!(
                end <= 4096,
                "struct {} exceeds D3D register capacity",
                st.name
            );
            self.used.extend(start as u16..end as u16);
        }
        Ok(())
    }

    fn destination(&mut self, name: &str) -> Result<u16> {
        if let Some(&slot) = self.assigned.get(name) {
            return Ok(slot);
        }
        let slot = (0..4096)
            .find(|r| !self.used.contains(r))
            .context("no free constant registers")?;
        self.used.insert(slot);
        self.assigned.insert(name.into(), slot);
        Ok(slot)
    }
}

fn constant_slot(shared: &Parameters, local: &Parameters, name: &str) -> Result<u8> {
    let all = shared
        .bindings
        .iter()
        .chain(&local.bindings)
        .filter(|b| b.kind == CONSTANT);
    let mut same = all.clone().filter(|b| b.name == name);
    let first = same
        .next()
        .with_context(|| format!("missing binding for {name}"))?;
    ensure!(
        (0..14).contains(&first.index)
            && same.next().is_none()
            && !all
                .clone()
                .any(|b| b.index == first.index && b.name != name),
        "ambiguous binding for {name}"
    );
    Ok(first.index as u8)
}

// UnityInstancing.cginc declares two records to force dynamic indexing.
// Only the matching Unity structure is resized by the player for each draw.
fn instance_arrays(shared: &Parameters, local: &Parameters) -> Result<Vec<InstanceArray>> {
    let groups = shared.groups.iter().chain(&local.groups);
    let mut arrays = Vec::new();
    for group in groups
        .clone()
        .filter(|g| g.name.starts_with("UnityInstancing_"))
    {
        let [record] = group.structs.as_slice() else {
            continue;
        };
        if record.array != 2 || !group.fields.is_empty() {
            continue;
        }
        ensure!(
            record.offset == 0
                && (16..=32768).contains(&record.size)
                && record.size % 16 == 0
                && group.size == record.size * 2,
            "invalid flexible instance array {}",
            group.name
        );
        ensure!(
            groups.clone().any(|g| g.name == "UnityDrawCallInfo"
                && g.fields.iter().any(|p| p.name == "unity_BaseInstanceID"
                    && p.offset == 0
                    && p.cols == 1
                    && p.rows == 1)),
            "missing Unity base instance"
        );
        arrays.push(InstanceArray(
            constant_slot(shared, local, &group.name)?,
            constant_slot(shared, local, "UnityDrawCallInfo")?,
            (record.size / 16).try_into()?,
        ));
    }
    arrays.sort_unstable();
    Ok(arrays)
}

#[derive(Default)]
struct PassLayout {
    registers: BTreeMap<String, RegisterSet>,
    expand: BTreeSet<String>,
}

impl PassLayout {
    fn reserve(&mut self, params: &Parameters) -> Result<()> {
        let mut names = BTreeSet::new();
        for group in params.groups.iter().filter(|g| custom(&g.name)) {
            ensure!(
                names.insert(&group.name),
                "duplicate constant group {}",
                group.name
            );
            self.registers
                .entry(group.name.clone())
                .or_default()
                .reserve(group)?;
        }
        Ok(())
    }

    fn include(&mut self, shared: &Parameters, variant: &Parameters) -> Result<()> {
        self.reserve(variant)?;
        for common in shared.groups.iter().filter(|g| custom(&g.name)) {
            let local = variant.groups.iter().find(|g| g.name == common.name);
            let fields = common
                .fields
                .iter()
                .chain(local.into_iter().flat_map(|g| &g.fields));
            let scalars = trailing_scalars(fields);
            if common.fields.iter().any(|p| {
                p.rows == 1
                    && p.array == 0
                    && matches!(p.cols, 1 | 3)
                    && scalars
                        .iter()
                        .any(|s| s.offset == p.offset + if p.cols == 3 { 12 } else { 0 })
            }) {
                self.expand.insert(common.name.clone());
            }
        }
        Ok(())
    }

    fn relocate(
        &mut self,
        source: &Parameters,
        shared: &Parameters,
    ) -> Result<(Vec<Relocation>, Option<Vec<u8>>)> {
        let mut moves = Vec::new();
        let mut updated = source.clone();
        updated.bindings.retain(|b| b.kind != SAMPLER);
        for (group, destination) in source.groups.iter().zip(&mut updated.groups) {
            if !custom(&group.name) {
                continue;
            }
            let victims = trailing_scalars(group.fields.iter());
            if victims.is_empty() {
                continue;
            }
            let slot = constant_slot(shared, source, &group.name)?;
            let set = self
                .registers
                .get_mut(&group.name)
                .context("unplanned constant group")?;
            for field in victims {
                ensure!(
                    field.offset >= 0 && i64::from(field.offset) + 4 <= i64::from(group.size),
                    "constant outside declared size"
                );
                let target = set.destination(&field.name)?;
                let register = u16::try_from(field.offset / 16)?;
                let lane = u8::try_from((field.offset / 4) % 4)?;
                moves.push(Relocation(slot, register, lane, target));
                let mut found = destination
                    .fields
                    .iter_mut()
                    .filter(|p| p.name == field.name);
                let param = found.next().context("missing constant")?;
                ensure!(found.next().is_none(), "duplicate constant {}", field.name);
                param.offset = i32::from(target) * 16;
                destination.size = destination.size.max(param.offset + 16);
            }
        }
        moves.sort_unstable();
        let replacement = if &updated == source {
            None
        } else {
            Some(updated.encode()?)
        };
        Ok((moves, replacement))
    }
}

struct StageLayout {
    shared: Parameters,
    entries: Vec<Entry>,
}

#[derive(Default)]
struct Planner {
    instancing: bool,
    parsed: BTreeMap<usize, Parameters>,
    additions: HashMap<Vec<u8>, usize>,
    layout: Layout,
}

impl Planner {
    fn inspect(
        &mut self,
        stage: &SerializedProgram,
        pass: &mut PassLayout,
        names: &Names,
        table: &Table,
    ) -> Result<StageLayout> {
        let entries = entries(stage)?;
        let shared = Parameters::common(names, &stage.common_parameters)?;
        if !entries.is_empty() {
            pass.reserve(&shared)?;
        }
        for e in &entries {
            ensure!(
                e.program != e.parameters && e.program < table.records.len(),
                "invalid shader program index"
            );
            let source = table
                .records
                .get(e.parameters)
                .context("invalid parameter index")?;
            if let MapEntry::Vacant(slot) = self.parsed.entry(e.parameters) {
                slot.insert(Parameters::parse(source)?);
            }
            pass.include(&shared, &self.parsed[&e.parameters])?;
        }
        Ok(StageLayout { shared, entries })
    }

    fn apply(
        &mut self,
        table: &mut Table,
        pass: &mut PassLayout,
        stage: &mut SerializedProgram,
        plan: StageLayout,
        names: &Names,
    ) -> Result<()> {
        if plan.entries.is_empty() {
            return Ok(());
        }
        let shared = &mut stage.common_parameters;
        let has_inline = !shared.samplers.is_empty()
            || plan.entries.iter().any(|e| {
                self.parsed[&e.parameters]
                    .bindings
                    .iter()
                    .any(|b| b.kind == SAMPLER)
            });
        let expand_bindings = has_inline || !shared.buffer_params.is_empty();
        let moved: Vec<_> = plan
            .shared
            .bindings
            .iter()
            .filter(|b| expand_bindings && matches!(b.kind, TEXTURE | BUFFER | SAMPLER))
            .collect();
        if !moved.is_empty() {
            shared.buffer_params.clear();
            shared.texture_params.clear();
            shared.samplers.clear();
        }
        let groups: Vec<_> = plan
            .shared
            .groups
            .iter()
            .filter(|g| pass.expand.contains(&g.name))
            .collect();
        for cb in &mut shared.constant_buffers {
            if pass.expand.contains(names.get(cb.name_index)?) {
                ensure!(
                    cb.is_partial_cb && cb.struct_params.is_empty(),
                    "unsupported shared constant buffer"
                );
                cb.vector_params.clear();
                cb.matrix_params.clear();
            }
        }
        for entry in plan.entries {
            let mut q = entry.parameters;
            let mut local = self.parsed[&q].clone();
            if !groups.is_empty() || !moved.is_empty() {
                local.bindings.extend(moved.iter().copied().cloned());
                for common in &groups {
                    let group = local
                        .groups
                        .iter_mut()
                        .find(|g| g.name == common.name)
                        .context("no matching variant group")?;
                    group.fields.extend(common.fields.iter().cloned());
                    let names: BTreeSet<_> = group.fields.iter().map(|p| &p.name).collect();
                    ensure!(
                        names.len() == group.fields.len(),
                        "duplicate shared field in {}",
                        common.name
                    );
                    group.fields.sort_by_key(|p| p.offset);
                    group.size = group.size.max(common.size);
                }
                let raw = local.encode()?;
                q = *self.additions.entry(raw).or_insert_with_key(|data| {
                    table.records.push(data.clone());
                    table.records.len() - 1
                });
                stage.parameter_blob_indices[entry.tier][entry.index] = q.try_into()?;
            }
            let (moves, updated) = pass.relocate(&local, &plan.shared)?;
            if self.instancing {
                let arrays = instance_arrays(&plan.shared, &local)?;
                match self.layout.instances.entry(entry.program) {
                    MapEntry::Vacant(slot) => {
                        slot.insert(arrays);
                    }
                    MapEntry::Occupied(slot) => ensure!(
                        *slot.get() == arrays,
                        "shared program has different instance arrays"
                    ),
                }
            }
            if let Some(old) = self.layout.moves.insert(entry.program, moves.clone()) {
                ensure!(
                    old == moves,
                    "shared program {} has incompatible constant mappings",
                    entry.program
                );
            }
            if let Some(raw) = updated {
                let old = self
                    .layout
                    .replacements
                    .entry(q)
                    .or_insert_with(|| raw.clone());
                ensure!(*old == raw, "inconsistent layouts for table {q}");
            }
        }
        Ok(())
    }
}

pub fn prepare(
    shader: &mut Shader,
    table: &mut Table,
    selection: &Selection,
    instancing: bool,
) -> Result<Layout> {
    let mut planner = Planner {
        instancing,
        ..Default::default()
    };
    for (si, sub) in shader.parsed_form.sub_shaders.iter_mut().enumerate() {
        for (pi, render_pass) in sub.passes.iter_mut().enumerate() {
            if selection.omitted.contains(&(si, pi)) {
                continue;
            }
            let names = Names::from_pass(render_pass)?;
            let mut pass = PassLayout::default();
            let vertex = planner.inspect(&render_pass.prog_vertex, &mut pass, &names, table)?;
            let fragment = planner.inspect(&render_pass.prog_fragment, &mut pass, &names, table)?;
            planner.apply(
                table,
                &mut pass,
                &mut render_pass.prog_vertex,
                vertex,
                &names,
            )?;
            planner.apply(
                table,
                &mut pass,
                &mut render_pass.prog_fragment,
                fragment,
                &names,
            )?;
        }
    }
    for (q, mut p) in planner.parsed {
        if let MapEntry::Vacant(slot) = planner.layout.replacements.entry(q)
            && p.bindings.iter().any(|b| b.kind == SAMPLER)
        {
            p.bindings.retain(|b| b.kind != SAMPLER);
            slot.insert(p.encode()?);
        }
    }
    planner.layout.expanded = !planner.additions.is_empty();
    Ok(planner.layout)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flexible_arrays_need_unity_metadata_and_the_draw_binding() -> Result<()> {
        use crate::params::{Binding, Structure};
        let binding = |name: &str, index| Binding {
            name: name.into(),
            kind: CONSTANT,
            index,
            ..Default::default()
        };
        let mut p = Parameters::default();
        let base = Field {
            name: "unity_BaseInstanceID".into(),
            ty: 0,
            rows: 1,
            cols: 1,
            matrix: 0,
            array: 0,
            offset: 0,
        };
        p.groups.push(Group {
            name: "UnityDrawCallInfo".into(),
            size: 16,
            fields: vec![base],
            ..Default::default()
        });
        let mut local = Parameters::default();
        let record = Structure {
            name: "PropsArray".into(),
            array: 2,
            size: 80,
            offset: 0,
            members: vec![],
        };
        local.groups.push(Group {
            name: "Fixed".into(),
            size: 160,
            structs: vec![record],
            ..Default::default()
        });
        assert!(instance_arrays(&p, &local)?.is_empty());
        local.groups[0].name = "UnityInstancing_Props".into();
        local.bindings.push(binding("UnityInstancing_Props", 2));
        assert!(instance_arrays(&p, &local).is_err());
        p.bindings.push(binding("UnityDrawCallInfo", 1));
        assert_eq!(instance_arrays(&p, &local)?, [InstanceArray(2, 1, 5)]);
        local.groups[0].structs[0].size = 79;
        assert!(instance_arrays(&p, &local).is_err());
        Ok(())
    }

    #[test]
    fn register_ownership_is_per_pass() -> Result<()> {
        let field = |name: &str, offset, cols| Field {
            name: name.into(),
            ty: 0,
            rows: 1,
            cols,
            matrix: 0,
            array: 0,
            offset,
        };
        let group = Group {
            name: "Material".into(),
            size: 32,
            fields: vec![field("v", 0, 3), field("x", 12, 1), field("y", 16, 1)],
            ..Group::default()
        };
        let mut registers = RegisterSet::default();
        registers.reserve(&group)?;
        assert_eq!(
            trailing_scalars(group.fields.iter()),
            vec![&group.fields[1]]
        );
        assert_eq!(registers.destination("x")?, 2);
        assert_eq!(registers.destination("x")?, 2);
        assert_eq!(registers.destination("other")?, 3);
        Ok(())
    }
}
