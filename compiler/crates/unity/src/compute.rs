//! Construct stripped D3D11 compute reflection from Unity's typed kernel records.
//! Based on the MIT-licensed MetalPort compute adapter (see the workspace README).
mod check;
mod layout;
mod pack;
pub use check::Check;
pub use layout::ComputeLayout;
pub use pack::pack;
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};

use crate::{
    d3d::{ConstantBuffer, Container, Declarations, Reflection, Resource, Variable, sampler_name},
    schema::{
        ComputeShader, ComputeShaderCB, ComputeShaderKernel, ComputeShaderParam,
        ComputeShaderPlatformVariant,
    },
};

pub const D3D11: i32 = 2;
pub const METAL: i32 = 16;

fn uniform(p: &ComputeShaderParam) -> Result<Variable> {
    let rows = p.row_count;
    let cols = p.col_count;
    ensure!(
        (1..=4).contains(&rows) && (1..=4).contains(&cols) && p.array_size <= 65535,
        "unsupported dimensions for {}",
        p.name
    );
    let matrix = rows > 1;
    let size = if matrix {
        (p.array_size.max(1) * cols - 1) * 16 + rows * 4
    } else {
        p.array_size.saturating_sub(1) * 16 + cols * 4
    };
    let ty = match p.ty {
        0 | 3 => 3,
        1 | 4 => 2,
        2 => 1,
        5 => 19,
        _ => anyhow::bail!("unknown shader parameter type {}", p.ty),
    };
    Ok(Variable {
        name: p.name.clone(),
        offset: p.offset,
        size,
        class: if matrix { 3 } else { u16::from(cols > 1) },
        ty,
        rows: rows as u16,
        cols: cols as u16,
        array: p.array_size as u16,
    })
}

fn buffer(name: &str, table: &ComputeShaderCB) -> Result<ConstantBuffer> {
    let mut variables = table
        .params
        .iter()
        .map(uniform)
        .collect::<Result<Vec<_>>>()?;
    variables.sort_by_key(|v| v.offset);
    let mut bytes = u32::try_from(table.byte_size)?;
    for var in &variables {
        bytes = bytes.max(
            var.offset
                .checked_add(var.size)
                .context("constant size overflow")?,
        );
    }
    let bytes = bytes
        .checked_next_multiple_of(16)
        .context("buffer size overflow")?;
    Ok(ConstantBuffer {
        name: name.to_owned(),
        bytes,
        variables,
    })
}

fn texture_dimension(dim: i32) -> Result<u32> {
    Ok(match dim {
        1 | 2 => 4,
        3 => 8,
        4 => 9,
        5 => 5,
        6 => 10,
        _ => anyhow::bail!("unsupported texture dimension {dim}"),
    })
}

fn compile_input(
    platform: &ComputeShaderPlatformVariant,
    kernel: &ComputeShaderKernel,
) -> Result<(Vec<u8>, ComputeLayout)> {
    ensure!(
        kernel.cb_variant_indices.len() == kernel.cbs.len(),
        "constant binding count mismatch"
    );
    ensure!(
        kernel.thread_group_size.len() == 3
            && kernel
                .thread_group_size
                .iter()
                .all(|n| (1..=65535).contains(n)),
        "invalid workgroup dimensions"
    );
    let dx = Container::parse(&kernel.code)?;
    ensure!(
        dx.bytes.len() == kernel.code.len(),
        "unexpected data around compute bytecode"
    );
    let code = dx.instructions()?;
    ensure!(code.version >> 16 == 5, "expected compute shader");
    let decls = Declarations::read(&code)?;
    let mut constants = Vec::new();
    let mut resources = Vec::new();
    let mut samplers = BTreeMap::new();
    for texture in &kernel.textures {
        let reg = texture.bind_point.try_into()?;
        let ret = decls.textures.get(&reg).map_or(5, |pair| pair.1);
        resources.push(Resource::new(
            &texture.name,
            2,
            ret,
            texture_dimension(texture.tex_dimension.max(2))?,
            reg,
        ));
        if texture.sampler_bind_point >= 0 {
            samplers
                .entry(texture.sampler_bind_point)
                .or_insert_with(|| format!("sampler{}", texture.name));
        }
    }
    let mut inline = BTreeMap::new();
    for sampler in &kernel.builtin_samplers {
        if sampler.bind_point >= 0 {
            let name = sampler_name(sampler.sampler)?;
            if let std::collections::btree_map::Entry::Vacant(slot) =
                samplers.entry(sampler.bind_point)
            {
                slot.insert(name);
                inline.insert(sampler.bind_point.try_into()?, sampler.sampler);
            }
        }
    }
    for (reg, name) in samplers {
        resources.push(Resource::new(name, 3, 0, 0, reg.try_into()?));
    }
    for (&index, cb) in kernel.cb_variant_indices.iter().zip(&kernel.cbs) {
        let table = platform
            .constant_buffers
            .get(index as usize)
            .context("constant table index")?;
        constants.push(buffer(&cb.name, table)?);
        resources.push(Resource::new(&cb.name, 0, 0, 0, cb.bind_point.try_into()?));
    }
    for b in &kernel.in_buffers {
        resources.push(Resource::new(&b.name, 5, 6, 1, b.bind_point.try_into()?));
    }
    let mut counters: BTreeSet<_> = decls
        .buffers
        .iter()
        .filter(|b| b.kind == 11)
        .map(|b| b.slot)
        .collect();
    let mut written = BTreeSet::new();
    for b in kernel.out_buffers.iter().filter(|b| b.tex_dimension <= 0) {
        let reg = b.bind_point.try_into()?;
        ensure!(written.insert(reg), "duplicate output buffer u{reg}");
        let ty = if counters.remove(&reg) { 11 } else { 6 };
        resources.push(Resource::new(&b.name, ty, 6, 1, reg));
    }
    ensure!(
        counters.is_empty(),
        "missing Unity counter bindings {counters:?}"
    );
    for uav in kernel.out_buffers.iter().filter(|b| b.tex_dimension > 0) {
        let reg = uav.bind_point.try_into()?;
        ensure!(written.insert(reg), "duplicate output texture u{reg}");
        let buffer = decls
            .buffers
            .iter()
            .find(|r| r.kind == 4 && r.slot == reg)
            .context("missing typed output declaration")?;
        resources.push(Resource::new(
            &uav.name,
            4,
            buffer.return_type,
            texture_dimension(uav.tex_dimension)?,
            reg,
        ));
    }
    let reflection = Reflection {
        version: code.version,
        compute: true,
        constants,
        resources,
    };
    Ok((
        dx.with_reflection(&reflection)?,
        ComputeLayout { reflection, inline },
    ))
}

pub fn prepare(shader: &ComputeShader) -> Result<Vec<(Vec<u8>, ComputeLayout)>> {
    ensure!(
        !shader.variants.iter().any(|v| v.target_renderer == METAL),
        "already has a Metal compute renderer"
    );
    let mut outputs = Vec::new();
    for v in shader
        .variants
        .iter()
        .filter(|v| v.target_renderer == D3D11)
    {
        for parent in &v.kernels {
            ensure!(
                !parent.unique_variants.is_empty()
                    && parent
                        .variant_indices
                        .iter()
                        .all(|i| (i.second as usize) < parent.unique_variants.len()),
                "invalid compute keyword mapping for {}",
                parent.name
            );
            for k in &parent.unique_variants {
                outputs.push(compile_input(v, k).with_context(|| parent.name.clone())?);
            }
        }
    }
    ensure!(!outputs.is_empty(), "no D3D11 compute kernels");
    Ok(outputs)
}
