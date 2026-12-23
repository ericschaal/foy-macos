//! Use the same typed metadata that produced the DXBC reflection. The Rust
//! kernel reads uint4 rows, so Unity must upload the original byte offsets.
use super::{ConstantBuffer, Reflection};
use anyhow::{Context, Result, bail, ensure};
use std::{collections::BTreeMap, fmt::Write};
use unity_shader_plan::{BufferSlots, ComputeBinding, Product};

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
            padding(msl, offset, field.offset)?;
            let aligned = field.offset.is_multiple_of(16);
            let (ty, size) = match (field.rows, field.cols) {
                (1, 1) if field.array == 0 => (scalar.to_owned(), field.size),
                (1, n @ 2..=3) if field.array == 0 => (format!("packed_{scalar}{n}"), field.size),
                (1, 4) if aligned => (format!("{scalar}4"), field.size),
                // Metal float3/4 columns have D3D's 16-byte stride. A final
                // float3 still occupies the whole column, including its padding.
                (rows @ 3..=4, cols @ 2..=4) if field.class == 3 && field.ty == 3 && aligned => (
                    format!("float{cols}x{rows}"),
                    field.size.next_multiple_of(16),
                ),
                _ => bail!("unsupported compute layout for {}", field.name),
            };
            write!(msl, "    {ty} {}", field.name)?;
            if field.array > 0 {
                write!(msl, "[{}]", field.array)?;
            }
            writeln!(msl, ";")?;
            offset = field
                .offset
                .checked_add(size)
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
        strides: &BTreeMap<String, u32>,
    ) -> Result<Product> {
        let mut bindings = Vec::new();
        let mut samplers = BTreeMap::new();
        let mut take = |slot: &str| -> Result<u8> {
            Ok(slots
                .remove(slot)
                .with_context(|| format!("missing Metal binding {slot}"))?
                .try_into()?)
        };
        for r in &self.reflection.resources {
            if r.kind == 3 && !self.inline.contains_key(&r.slot) {
                let name = r
                    .name
                    .strip_prefix("sampler")
                    .context("missing associated texture")?;
                let slot = take(&format!("s{}", r.slot))?;
                ensure!(
                    samplers.insert(name, i32::from(slot)).is_none(),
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
                2 | 5 => "t",
                3 => continue,
                4 | 6 | 11 => "u",
                _ => bail!("unsupported compute resource kind {}", r.kind),
            };
            let slot = format!("{prefix}{}", r.slot);
            let index = take(&slot)?;
            let buffer = matches!(r.kind, 5 | 6 | 11);
            ensure!(
                buffer == strides.contains_key(&slot),
                "Metal buffer kind disagrees with Unity for {slot}"
            );
            if buffer {
                let counter = (r.kind == 11)
                    .then(|| take(&format!("{slot}_counter")))
                    .transpose()?;
                bindings.push(ComputeBinding::Buffer {
                    name: name.to_owned(),
                    index: BufferSlots::pack(index, counter)?,
                    uav: r.kind != 5,
                });
            } else if r.kind == 0 {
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
    fn column_major_matrix_arrays_keep_register_stride_and_following_fields() -> Result<()> {
        let param = |name: &str, offset, row_count, col_count, array_size| ComputeShaderParam {
            name: name.into(),
            ty: 0,
            offset,
            row_count,
            col_count,
            array_size,
        };
        let mut table = ComputeShaderCB {
            name: "Transforms".into(),
            byte_size: 144,
            params: vec![
                param("basis", 0, 3, 2, 2),
                param("projection", 64, 4, 4, 0),
                param("scale", 128, 1, 1, 0),
            ],
        };
        let emit = |table: &ComputeShaderCB| -> Result<_> {
            let mut code = String::new();
            buffer(&table.name, table)?.metal_layout(&mut code, &table.name)?;
            Ok(code)
        };
        let code = emit(&table)?;
        assert!(code.contains("float2x3 basis[2];"));
        assert_eq!(MetalLayout::new()?.table(&code, &table.name)?, table);
        table.params[1].offset = 60;
        assert!(emit(&table).is_err());
        table.params[1].offset = 64;
        table.params[0].row_count = 2; // float2 columns have an 8-byte stride in Metal.
        assert!(emit(&table).is_err());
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
        let product = layout.bind(
            String::new(),
            slots.clone(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )?;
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
        assert!(
            layout
                .bind(String::new(), slots, &BTreeMap::new(), &BTreeMap::new())
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn device_views_preserve_access_and_exact_counter_ownership() -> Result<()> {
        let layout = ComputeLayout {
            inline: BTreeMap::new(),
            reflection: Reflection {
                version: 0x50050,
                compute: true,
                constants: vec![],
                resources: vec![
                    Resource::new("Input", 5, 6, 1, 7),
                    Resource::new("Output", 6, 6, 1, 2),
                    Resource::new("Append", 11, 6, 1, 3),
                ],
            },
        };
        let bind = |slots, strides: &BTreeMap<_, _>| {
            layout.bind(String::new(), slots, &BTreeMap::new(), strides)
        };
        let mut slots: BTreeMap<_, _> = [
            ("t7".into(), 1),
            ("u2".into(), 2),
            ("u3".into(), 3),
            ("u3_counter".into(), 0),
        ]
        .into();
        let strides = [("t7".into(), 12), ("u2".into(), 4), ("u3".into(), 16)].into();
        let product = bind(slots.clone(), &strides)?;
        let unity_shader_plan::Reflection::Compute(rows) = product.reflection else {
            bail!("wrong stage")
        };
        let mut buffers = Vec::new();
        for row in rows {
            let ComputeBinding::Buffer { name, index, uav } = row else {
                bail!("expected a buffer")
            };
            buffers.push((name, index.split()?, uav));
        }
        assert_eq!(
            buffers,
            [
                ("Input".into(), (1, None), false),
                ("Output".into(), (2, None), true),
                ("Append".into(), (3, Some(0)), true),
            ]
        );
        assert!(bind(slots.clone(), &BTreeMap::new()).is_err());
        slots.insert("u2_counter".into(), 4);
        assert!(bind(slots.clone(), &strides).is_err());
        slots.remove("u3_counter");
        assert!(bind(slots, &strides).is_err());
        Ok(())
    }
}
