//! Compare packed kernel metadata with its D3D counterpart and MSL arguments.
//! Unity stores a buffer and its optional append counter in one integer.
use anyhow::{Context, Result, ensure};
use byteorder::{ByteOrder, LittleEndian as LE};
use regex::Regex;
use std::collections::BTreeSet;
use unity_shader_plan::{BufferSlots, Digest, Stage};

use super::{D3D11, METAL, pack::MetalLayout};
use crate::schema::{ComputeShader, ComputeShaderKernel, ComputeShaderPlatformVariant};

#[derive(Debug, Default, PartialEq, Eq)]
struct Slots {
    buffers: BTreeSet<i32>,
    textures: BTreeSet<i32>,
    samplers: BTreeSet<i32>,
}

impl Slots {
    fn from_kernel(kernel: &ComputeShaderKernel) -> Result<Self> {
        let mut slots = Self::default();
        for r in kernel.cbs.iter().chain(&kernel.in_buffers) {
            ensure!(
                slots.buffers.insert(r.bind_point),
                "overlapping compute buffer"
            );
        }
        for r in &kernel.out_buffers {
            if r.tex_dimension > 0 {
                ensure!(
                    slots.textures.insert(r.bind_point),
                    "overlapping compute output"
                );
            } else {
                let (data, counter) = BufferSlots(r.bind_point.try_into()?).split()?;
                ensure!(
                    slots.buffers.insert(data.into()),
                    "overlapping compute output"
                );
                if let Some(slot) = counter {
                    ensure!(
                        slots.buffers.insert(slot.into()),
                        "overlapping compute counter"
                    );
                }
            }
        }
        for r in &kernel.textures {
            ensure!(
                slots.textures.insert(r.bind_point),
                "overlapping compute texture"
            );
            if r.sampler_bind_point >= 0 {
                slots.samplers.insert(r.sampler_bind_point);
            }
        }
        Ok(slots)
    }
}

pub struct Check {
    layout: MetalLayout,
    argument: Regex,
}

impl Check {
    pub fn new() -> Result<Self> {
        Ok(Self {
            layout: MetalLayout::new()?,
            argument: Regex::new(r"\[\[\s*(buffer|sampler|texture)\s*\(\s*([0-9]+)\s*\)")?,
        })
    }

    fn declared_slots(&self, source: &str) -> Result<Slots> {
        let mut slots = Slots::default();
        for row in self.argument.captures_iter(source) {
            let group = match &row[1] {
                "buffer" => &mut slots.buffers,
                "texture" => &mut slots.textures,
                _ => &mut slots.samplers,
            };
            ensure!(
                group.insert(row[2].parse()?),
                "overlapping compute arguments"
            );
        }
        Ok(slots)
    }

    fn kernel<'a>(
        &self,
        renderer: &ComputeShaderPlatformVariant,
        before: &ComputeShaderKernel,
        after: &'a ComputeShaderKernel,
    ) -> Result<&'a [u8]> {
        let code = &after.code;
        ensure!(
            code.len() > 20
                && LE::read_u32(code) == 0xdeadcafe
                && LE::read_u32(&code[4..]) == 1
                && LE::read_u32(&code[8..]) == 20
                && LE::read_u16(&code[18..]) == 1,
            "invalid Metal compute header"
        );
        let group = code[12..18]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| u32::from(LE::read_u16(p)));
        ensure!(
            group.eq(after.thread_group_size.iter().copied())
                && before.thread_group_size == after.thread_group_size
                && after.thread_group_size.iter().all(|n| *n > 0),
            "invalid compute workgroup"
        );
        ensure!(
            before.requirements == after.requirements
                && before.builtin_samplers == after.builtin_samplers,
            "compute kernel capabilities changed"
        );

        for (src, dst) in [
            (&before.cbs, &after.cbs),
            (&before.textures, &after.textures),
            (&before.in_buffers, &after.in_buffers),
            (&before.out_buffers, &after.out_buffers),
        ] {
            ensure!(src.len() == dst.len(), "compute resource count changed");
            for (a, b) in src.iter().zip(dst) {
                let name = if a.name == "$Globals" {
                    "Globals"
                } else {
                    a.name.as_str()
                };
                ensure!(
                    b.name == name
                        && a.generated_name == b.generated_name
                        && a.tex_dimension == b.tex_dimension,
                    "compute resource changed: {name}"
                );
            }
        }
        let source = std::str::from_utf8(&code[20..])?;
        ensure!(
            source.contains("computeMain"),
            "missing compute entry point"
        );
        let requested = self.declared_slots(source)?;
        let assigned = Slots::from_kernel(after)?;
        ensure!(
            requested == assigned,
            "compute arguments {requested:?} differ from Unity bindings {assigned:?}"
        );
        ensure!(
            after.cbs.len() == after.cb_variant_indices.len(),
            "incorrect compute layout count"
        );
        for (buffer, &index) in after.cbs.iter().zip(&after.cb_variant_indices) {
            let expected = self.layout.table(source, &buffer.name)?;
            ensure!(
                renderer.constant_buffers.get(index as usize) == Some(&expected),
                "incorrect compute constant layout for {}",
                buffer.name
            );
        }
        Ok(&code[20..])
    }

    pub fn verify(
        &self,
        shader: &ComputeShader,
        mut emit: impl FnMut(Stage, Digest, &[u8]) -> Result<()>,
    ) -> Result<Vec<Digest>> {
        let variants = |renderer| {
            shader
                .variants
                .iter()
                .filter(move |v| v.target_renderer == renderer)
        };
        let mut digests = Vec::new();
        ensure!(
            variants(D3D11).count() == variants(METAL).count(),
            "compute renderer count changed"
        );
        for (original, metal) in variants(D3D11).zip(variants(METAL)) {
            ensure!(
                original.target_level == metal.target_level
                    && original.resources_resolved == metal.resources_resolved
                    && original.kernels.len() == metal.kernels.len(),
                "compute renderer metadata changed"
            );
            for (before, after) in original.kernels.iter().zip(&metal.kernels) {
                ensure!(
                    before.name == after.name
                        && before.variant_indices == after.variant_indices
                        && before.global_keywords == after.global_keywords
                        && before.local_keywords == after.local_keywords
                        && before.dynamic_keywords == after.dynamic_keywords
                        && before.unique_variants.len() == after.unique_variants.len(),
                    "compute variant map changed for {}",
                    before.name
                );
                for (src, dst) in before.unique_variants.iter().zip(&after.unique_variants) {
                    let bytes = self
                        .kernel(metal, src, dst)
                        .with_context(|| before.name.clone())?;
                    let digest = Digest::of(bytes);
                    emit(Stage::Compute, digest, bytes)?;
                    digests.push(digest);
                }
            }
        }
        ensure!(!digests.is_empty(), "no Metal compute programs");
        Ok(digests)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::ComputeShaderResource;

    fn buffer(point: i32) -> ComputeShaderResource {
        ComputeShaderResource {
            bind_point: point,
            ..Default::default()
        }
    }

    #[test]
    fn append_counter_needs_a_distinct_metal_buffer_slot() -> Result<()> {
        let check = Check::new()?;
        let slots = check.declared_slots("data [[ buffer(1) ]], counter [[buffer (3)]]")?;
        let mut kernel = ComputeShaderKernel {
            out_buffers: vec![buffer(1 | (4 << 16))],
            ..Default::default()
        };
        assert_eq!(Slots::from_kernel(&kernel)?, slots);
        kernel.in_buffers.push(buffer(3));
        assert!(Slots::from_kernel(&kernel).is_err());
        kernel.in_buffers.clear();
        kernel.out_buffers[0].bind_point = 1;
        assert_ne!(Slots::from_kernel(&kernel)?, slots);
        Ok(())
    }

    #[test]
    fn kernel_dimensions_are_also_checked_against_the_d3d_renderer() -> Result<()> {
        let check = Check::new()?;
        let renderer = ComputeShaderPlatformVariant::default();
        let mut code: Vec<_> = [0xdeadcafe, 1, 20]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        code.extend([8, 2, 1, 1].into_iter().flat_map(u16::to_le_bytes));
        code.extend_from_slice(b"kernel void computeMain() {}");
        let before = ComputeShaderKernel {
            thread_group_size: vec![8, 2, 1],
            ..Default::default()
        };
        let mut after = ComputeShaderKernel {
            code,
            ..before.clone()
        };
        check.kernel(&renderer, &before, &after)?;
        after.code[12] = 4;
        after.thread_group_size[0] = 4;
        assert!(check.kernel(&renderer, &before, &after).is_err());
        Ok(())
    }
}
