//! Use the same typed metadata that produced the DXBC reflection. The Rust
//! kernel reads uint4 rows, so Unity must upload the original byte offsets.
use super::{ConstantBuffer, Reflection};
use anyhow::{Context, Result, bail, ensure};
use std::{collections::BTreeMap, fmt::Write};
use unity_shader_plan::{ComputeBinding, Product};

pub struct ComputeLayout {
    pub(super) reflection: Reflection,
    pub inline: BTreeMap<u32, u32>,
}

fn identifier(s: &str) -> Result<()> {
    ensure!(
        !s.is_empty()
            && !s.as_bytes()[0].is_ascii_digit()
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && !s.starts_with("hlslcc_"),
        "invalid compute identifier"
    );
    Ok(())
}

fn padding(msl: &mut String, offset: u32, end: u32) -> Result<()> {
    ensure!(
        end >= offset && (end - offset).is_multiple_of(4),
        "invalid constant offset"
    );
    if end > offset {
        writeln!(msl, "    uint hlslcc_pad{offset}[{}];", (end - offset) / 4)?;
    }
    Ok(())
}

impl ConstantBuffer {
    // The existing packer reads fields from this type and independently
    // reconstructs their offsets and strides on Metal readback.
    fn metal_layout(&self, msl: &mut String, name: &str) -> Result<()> {
        identifier(name)?;
        ensure!(
            self.bytes > 0 && self.bytes <= 65536 && self.bytes.is_multiple_of(16),
            "invalid constant size for {name}"
        );
        writeln!(msl, "struct {name}_Type {{")?;
        let mut offset = 0;
        for field in &self.variables {
            identifier(&field.name)?;
            let scalar = match field.ty {
                // HLSL constant-buffer bool occupies a full 32-bit lane.
                1 | 2 => "int",
                3 => "float",
                19 => "uint",
                other => bail!("unsupported field type {other} in {name}"),
            };
            ensure!(
                field.rows == 1
                    && (1..=4).contains(&field.cols)
                    && (field.array == 0 || field.cols == 4)
                    && (field.cols != 4 || field.offset.is_multiple_of(16)),
                "unsupported compute layout for {}",
                field.name
            );
            padding(msl, offset, field.offset)?;
            let ty = match field.cols {
                1 => scalar.to_owned(),
                4 => format!("{scalar}4"),
                n => format!("packed_{scalar}{n}"),
            };
            write!(msl, "    {ty} {}", field.name)?;
            if field.array > 0 {
                write!(msl, "[{}]", field.array)?;
            }
            writeln!(msl, ";")?;
            offset = field
                .offset
                .checked_add(field.size)
                .context("constant field overflow")?;
        }
        padding(msl, offset, self.bytes)?;
        writeln!(
            msl,
            "}};\nstatic_assert(sizeof({name}_Type) == {}, \"constant layout\");",
            self.bytes
        )?;
        Ok(())
    }
}

impl ComputeLayout {
    pub fn bind(
        &self,
        mut msl: String,
        mut slots: BTreeMap<String, u32>,
        sizes: &BTreeMap<u32, u32>,
    ) -> Result<Product> {
        let mut bindings = Vec::new();
        let mut samplers = BTreeMap::new();
        for r in &self.reflection.resources {
            if r.kind == 3 && !self.inline.contains_key(&r.slot) {
                let name = r
                    .name
                    .strip_prefix("sampler")
                    .context("missing associated texture")?;
                let slot = slots
                    .remove(&format!("s{}", r.slot))
                    .context("missing sampler")?;
                ensure!(
                    samplers.insert(name, i32::try_from(slot)?).is_none(),
                    "duplicate texture sampler"
                );
            }
        }
        for r in &self.reflection.resources {
            let name = if r.name == "$Globals" {
                "Globals"
            } else {
                &r.name
            };
            let prefix = match r.kind {
                0 => "b",
                2 => "t",
                3 => continue,
                4 => "u",
                _ => bail!("expected a texture or constant buffer"),
            };
            let slot = format!("{prefix}{}", r.slot);
            let index = u8::try_from(
                slots
                    .remove(&slot)
                    .with_context(|| format!("missing Metal binding {slot}"))?,
            )?;
            if r.kind == 0 {
                let cb = self
                    .reflection
                    .constants
                    .iter()
                    .find(|c| c.name == r.name)
                    .context("missing constant table")?;
                ensure!(
                    sizes.get(&r.slot).is_some_and(|&n| n <= cb.bytes),
                    "short constant buffer {name}"
                );
                cb.metal_layout(&mut msl, name)?;
                bindings.push(ComputeBinding::Cbuffer {
                    name: name.to_owned(),
                    index,
                });
            } else {
                let dim = match r.dimension {
                    4 => 2,
                    8 => 3,
                    9 => 4,
                    5 => 6,
                    10 => 7,
                    _ => bail!("unknown texture dimension"),
                };
                let uav = r.kind == 4;
                let sampler = if uav {
                    -1
                } else {
                    samplers.remove(name).unwrap_or(-1)
                };
                bindings.push(ComputeBinding::Texture {
                    name: name.to_owned(),
                    index,
                    sampler,
                    ms: false,
                    dim,
                    uav,
                });
            }
        }
        ensure!(
            slots.is_empty() && samplers.is_empty(),
            "unbound Metal arguments"
        );
        Ok(Product {
            msl,
            reflection: unity_shader_plan::Reflection::Compute(bindings),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        compute::{buffer, pack::MetalLayout},
        d3d::Resource,
        schema::{ComputeShaderCB, ComputeShaderParam},
    };

    #[test]
    fn packed_constants_round_trip_offsets_padding_and_arrays() -> Result<()> {
        let param = |name: &str, ty, offset, col_count, array_size| ComputeShaderParam {
            name: name.into(),
            ty,
            offset,
            col_count,
            array_size,
            row_count: 1,
        };
        let mut table = ComputeShaderCB {
            name: "Params".into(),
            byte_size: 64,
            params: vec![
                param("position", 0, 0, 3, 0),
                param("enabled", 2, 12, 1, 0),
                param("weights", 0, 32, 4, 2),
            ],
        };
        let mut code = String::new();
        buffer(&table.name, &table)?.metal_layout(&mut code, &table.name)?;
        table.params[1].ty = 1; // Unity's Metal constant table uses int for a D3D bool.
        assert_eq!(MetalLayout::new()?.table(&code, &table.name)?, table);
        for field in ["hlslcc_pad0", "value;"] {
            table.params[1].name = field.into();
            assert!(
                buffer(&table.name, &table)?
                    .metal_layout(&mut code, &table.name)
                    .is_err()
            );
        }
        Ok(())
    }

    #[test]
    fn dynamic_sampler_tracks_its_texture_after_slot_compaction() -> Result<()> {
        let layout = ComputeLayout {
            inline: [(3, 85)].into(),
            reflection: Reflection {
                version: 0x50050,
                compute: true,
                constants: vec![],
                resources: vec![
                    Resource::new("_Map", 2, 5, 5, 7),
                    Resource::new("sampler_Map", 3, 0, 0, 6),
                    Resource::new("sampler_linear_clamp", 3, 0, 0, 3),
                ],
            },
        };
        let mut slots: BTreeMap<_, _> = [("t7".into(), 1), ("s6".into(), 0)].into();
        let product = layout.bind(String::new(), slots.clone(), &BTreeMap::new())?;
        let unity_shader_plan::Reflection::Compute(rows) = product.reflection else {
            bail!("wrong stage")
        };
        assert!(matches!(
            rows.as_slice(),
            [ComputeBinding::Texture {
                index: 1,
                sampler: 0,
                dim: 6,
                ..
            }]
        ));
        slots.insert("s3".into(), 1);
        assert!(layout.bind(String::new(), slots, &BTreeMap::new()).is_err());
        Ok(())
    }
}
