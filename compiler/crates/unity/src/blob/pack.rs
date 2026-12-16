//! Encode Unity 2022 Metal subprograms and append their LZ4 renderer table.
use anyhow::{Context, Result, ensure};
use lz4::block::{CompressionMode, compress};
use unity_shader_plan::{Product, Reflection, Stage};

use super::{FRAGMENT, METAL, Program, Table, VERTEX};
use crate::schema::Shader;

const SEGMENT_LIMIT: usize = 8 * 1024 * 1024;

impl Program {
    pub fn metal(mut self, product: &Product) -> Result<Vec<u8>> {
        let Reflection::Graphics(info) = &product.reflection else {
            anyhow::bail!("expected graphics reflection")
        };
        let vertex = matches!(self.kind, 15 | 16);
        ensure!(
            vertex || matches!(self.kind, 17 | 18),
            "unsupported source program"
        );
        ensure!(vertex || !info.point_size, "point size in fragment output");
        self.kind = if vertex { VERTEX } else { FRAGMENT };
        self.stats = [0; 4];
        if vertex && self.tail.len() >= 2 {
            let count = self.tail[1] as usize;
            ensure!(
                count <= (self.tail.len() - 2) / 2,
                "truncated vertex channel table"
            );
            for i in 0..count {
                self.tail[3 + 2 * i] = 13 + u32::try_from(i)?;
            }
        }
        let text = product.packed_source(if vertex {
            Stage::Vertex
        } else {
            Stage::Fragment
        });
        let symbol = text
            .strip_prefix("#define xlatMtlMain ")
            .and_then(|s| s.split_once('\n'))
            .context("missing graphics entry symbol")?
            .0;
        ensure!(symbol.len() == 11, "incorrect Metal symbol width");
        let instanced = text.contains("instance_id") || text.contains("mtl_InstanceID");
        let flags = 0x24 | u32::from(!info.point_size) | (u32::from(instanced) << 1);
        let mut code = Vec::with_capacity(text.len() + 61);
        code.extend(
            [0xf00dcafe, 48, 7, 60, 0, 0, 0, 0, 0, flags, u32::MAX, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        code.extend_from_slice(symbol.as_bytes());
        code.push(0);
        code.extend_from_slice(text.as_bytes());
        code.push(0);
        self.code.bytes = code;
        self.encode()
    }
}

impl Table {
    fn chunks(&self, limit: usize) -> Result<Vec<Vec<u8>>> {
        let mut header = Vec::with_capacity(4 + 12 * self.records.len());
        header.extend_from_slice(&u32::try_from(self.records.len())?.to_le_bytes());
        let mut segments: Vec<Vec<u8>> = Vec::new();
        let start = if self.segmented {
            0
        } else {
            4 + 12 * self.records.len()
        };
        let mut data = Vec::new();
        for record in &self.records {
            if self.segmented && !data.is_empty() && data.len() + record.len() > limit {
                segments.push(std::mem::take(&mut data));
            }
            let segment = if self.segmented {
                segments.len() + 1
            } else {
                0
            };
            for word in [start + data.len(), record.len(), segment] {
                header.extend_from_slice(&u32::try_from(word)?.to_le_bytes());
            }
            data.extend_from_slice(record);
        }
        if self.segmented {
            segments.push(data);
        } else {
            header.extend(data);
        }
        segments.insert(0, header);
        Ok(segments)
    }

    /// The caller retains all original references and adds only Metal records.
    fn append_chunks(&self, shader: &mut Shader, high_compression: bool) -> Result<()> {
        let mode = if high_compression {
            CompressionMode::HIGHCOMPRESSION(9)
        } else {
            CompressionMode::DEFAULT
        };
        let (mut offsets, mut sizes, mut raw) = (Vec::new(), Vec::new(), Vec::new());
        for chunk in self.chunks(SEGMENT_LIMIT)? {
            let compressed = compress(&chunk, Some(mode), false)?;
            offsets.push(u32::try_from(shader.compressed_blob.len())?);
            sizes.push(u32::try_from(compressed.len())?);
            raw.push(u32::try_from(chunk.len())?);
            shader.compressed_blob.extend(compressed);
        }
        shader.offsets.push(offsets);
        shader.compressed_lengths.push(sizes);
        shader.decompressed_lengths.push(raw);
        Ok(())
    }

    pub fn replace_expanded_d3d(&self, shader: &mut Shader) -> Result<()> {
        shader.offsets.clear();
        shader.compressed_lengths.clear();
        shader.decompressed_lengths.clear();
        shader.compressed_blob.clear();
        self.append_chunks(shader, false)
    }

    pub fn append_metal(&self, shader: &mut Shader, compact: bool) -> Result<()> {
        let [count] = shader.stage_counts.as_slice() else {
            anyhow::bail!("expected one stage count")
        };
        shader.stage_counts.push(*count);
        shader.platforms.push(METAL);
        self.append_chunks(shader, compact)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tables_preserve_indices_in_either_segment_format() -> Result<()> {
        for segmented in [false, true] {
            let table = Table {
                segmented,
                records: vec![vec![3, 4], vec![8; 32], vec![9; 17]],
            };
            let chunks = table.chunks(8)?;
            assert_eq!(Table::from_chunks(&chunks)?.records, table.records);
            assert_eq!(chunks.len(), if segmented { 4 } else { 1 });
        }
        Ok(())
    }
}
