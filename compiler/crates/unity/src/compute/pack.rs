//! The native translator reports resource indices. Unity also needs the byte
//! layout of each emitted Metal constant structure, including array padding.
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use std::collections::BTreeMap;
use unity_shader_plan::{ComputeBinding, Product, Reflection, Stage};

use super::{D3D11, METAL};
use crate::schema::{
    ComputeShader, ComputeShaderCB, ComputeShaderKernel, ComputeShaderParam, ComputeShaderResource,
};

pub(super) struct MetalLayout {
    member: Regex,
    matrix: Regex,
}

impl MetalLayout {
    pub(super) fn new() -> Result<Self> {
        Ok(Self {
            member: Regex::new(
                r"^\s*(packed_)?([a-z]+)([1-4])?(?:x([1-4]))?\s+(\w+)\s*(?:\[\s*(\d+)\s*\])?\s*;\s*$",
            )?,
            matrix: Regex::new(r"^hlslcc_mtx([1-4])x([1-4])(.+)$")?,
        })
    }

    pub(super) fn table(&self, msl: &str, name: &str) -> Result<ComputeShaderCB> {
        let declaration = format!("struct {name}_Type");
        let body = msl
            .split_once(&declaration)
            .and_then(|(_, tail)| tail.trim_start().strip_prefix('{'))
            .and_then(|s| s.split_once("};"))
            .map(|(body, _)| body)
            .with_context(|| format!("missing compute structure {name}"))?;
        let (mut offset, mut max_align) = (0u32, 1u32);
        let mut params = Vec::new();
        for line in body.lines().filter(|l| !l.trim().is_empty()) {
            let m = self
                .member
                .captures(line)
                .with_context(|| format!("unsupported field of {name}"))?;
            let packed = m.get(1).is_some();
            let (scalar, ty) = match &m[2] {
                "float" => (4u32, 0),
                "half" => (2, 3),
                "int" => (4, 1),
                "uint" => (4, 5),
                "bool" => (1, 2),
                "short" => (2, 1),
                "ushort" => (2, 5),
                other => bail!("unknown Metal field type {other}"),
            };
            let number = |i: usize, default: u32| {
                m.get(i).map_or(Ok(default), |v| v.as_str().parse::<u32>())
            };
            let cols = number(3, 1)?;
            let rows = number(4, 1)?;
            let count = number(6, 0)?;
            let vector = if m.get(4).is_some() { rows } else { cols };
            let width = if !packed && vector == 3 { 4 } else { vector };
            let align = if packed { scalar } else { scalar * width };
            let size = scalar * width * if m.get(4).is_some() { cols } else { 1 };
            offset = offset
                .checked_next_multiple_of(align)
                .context("constant offset overflow")?;
            max_align = max_align.max(align);
            let mut field = ComputeShaderParam {
                name: m[5].into(),
                ty,
                offset,
                array_size: count,
                row_count: rows,
                col_count: cols,
            };
            if let Some(matrix) = self.matrix.captures(&m[5]) {
                let r = matrix[1].parse::<u32>()?;
                field.row_count = r;
                field.col_count = matrix[2].parse()?;
                field.name = matrix[3].into();
                field.array_size = if count > r { count / r } else { 0 };
            }
            if !field.name.starts_with("hlslcc_pad") {
                params.push(field);
            }
            offset = size
                .checked_mul(count.max(1))
                .and_then(|n| offset.checked_add(n))
                .context("constant size overflow")?;
        }
        let bytes = offset
            .checked_next_multiple_of(max_align)
            .context("Metal struct size overflow")?;
        Ok(ComputeShaderCB {
            name: name.into(),
            byte_size: bytes.try_into()?,
            params,
        })
    }
}

fn rebind(kernel: &mut ComputeShaderKernel, program: &Product) -> Result<()> {
    let Reflection::Compute(rows) = &program.reflection else {
        bail!("expected compute reflection")
    };
    let mut bindings = BTreeMap::new();
    for row in rows {
        let (name, index, sampler) = match row {
            ComputeBinding::Cbuffer { name, index } => (name, i32::from(*index), -1),
            ComputeBinding::Buffer { name, index, .. } => (name, i32::try_from(index.0)?, -1),
            ComputeBinding::Texture {
                name,
                index,
                sampler,
                uav,
                ..
            } => (name, i32::from(*index), if *uav { -1 } else { *sampler }),
            _ => continue,
        };
        ensure!(
            bindings.insert(name.as_str(), (index, sampler)).is_none(),
            "duplicate compute resource {name}"
        );
    }
    let bind = |r: &mut ComputeShaderResource, texture: bool| -> Result<()> {
        if r.name == "$Globals" {
            r.name = "Globals".into();
        }
        let &(index, sampler) = bindings
            .get(r.name.as_str())
            .with_context(|| format!("missing slot for {}", r.name))?;
        r.bind_point = index;
        if texture {
            r.sampler_bind_point = sampler;
        }
        Ok(())
    };
    for r in kernel
        .cbs
        .iter_mut()
        .chain(&mut kernel.in_buffers)
        .chain(&mut kernel.out_buffers)
    {
        bind(r, false)?;
    }
    for r in &mut kernel.textures {
        bind(r, true)?;
    }
    let mut code = Vec::new();
    code.extend([0xdeadcafe, 1, 20].into_iter().flat_map(u32::to_le_bytes));
    ensure!(
        kernel.thread_group_size.len() == 3,
        "invalid compute dimensions"
    );
    for &n in &kernel.thread_group_size {
        code.extend(u16::try_from(n)?.to_le_bytes());
    }
    code.extend(1u16.to_le_bytes());
    code.extend(program.packed_source(Stage::Compute).into_bytes());
    kernel.code = code;
    Ok(())
}

pub fn pack(shader: &mut ComputeShader, products: &[&Product]) -> Result<()> {
    let layout = MetalLayout::new()?;
    let mut programs = products.iter();
    let mut added = Vec::new();
    for source in shader
        .variants
        .iter()
        .filter(|v| v.target_renderer == D3D11)
    {
        let mut metal = source.clone();
        let mut tables = Vec::new();
        let mut origins = Vec::new();
        for parent in &mut metal.kernels {
            for kernel in &mut parent.unique_variants {
                let program = programs.next().context("missing compute program")?;
                rebind(kernel, program)?;
                ensure!(
                    kernel.cbs.len() == kernel.cb_variant_indices.len(),
                    "compute layout count changed"
                );
                for (id, cb) in kernel.cb_variant_indices.iter_mut().zip(&kernel.cbs) {
                    let table = layout.table(&program.msl, &cb.name)?;
                    let index = tables
                        .iter()
                        .zip(&origins)
                        .position(|(t, index)| *t == table && *index == *id)
                        .unwrap_or_else(|| {
                            let new = tables.len();
                            origins.push(*id);
                            tables.push(table);
                            new
                        });
                    *id = index.try_into()?;
                }
            }
        }
        metal.constant_buffers = tables;
        metal.target_renderer = METAL;
        added.push(metal);
    }
    ensure!(
        !added.is_empty() && programs.next().is_none(),
        "unexpected compute results"
    );
    shader.variants.extend(added);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layout_includes_padding_but_excludes_filler_uniforms() -> Result<()> {
        let text = "struct Example_Type\n{\nfloat X;\nfloat3 Y;\nfloat hlslcc_pad0;\nfloat4 hlslcc_mtx4x4Z[8];\n};\n";
        let table = MetalLayout::new()?.table(text, "Example")?;
        assert_eq!(table.byte_size, 176);
        assert_eq!(
            table.params.iter().map(|p| p.offset).collect::<Vec<_>>(),
            [0, 16, 48]
        );
        assert_eq!(table.params[2].name, "Z");
        assert_eq!(table.params[2].array_size, 2);
        Ok(())
    }
}
