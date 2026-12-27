//! Stripped DXBC containers and token boundaries. The dxbc crate owns container
//! layout and opcode definitions. Preserve unmodified instruction words exactly.
mod declarations;
mod reflection;

use anyhow::{Context, Result, ensure};
use byteorder::{ByteOrder, LittleEndian as LE};
use dxbc::{DxbcContainer, chunks::WritableChunk, shex::Opcode};

pub use declarations::Declarations;
pub use reflection::{ConstantBuffer, Reflection, Resource, Variable, sampler_name};

pub struct Container<'a> {
    pub bytes: &'a [u8],
    inner: DxbcContainer<'a>,
}

impl<'a> Container<'a> {
    /// Only retain signatures when changing instructions. Feature, checksum
    /// and statistics metadata refer to the unmodified Windows program.
    pub fn rebuild<'b>(
        &self,
        version: u32,
        rows: impl IntoIterator<Item = &'b [u32]>,
    ) -> Result<Vec<u8>> {
        let mut chunks = Vec::new();
        for tag in [*b"ISGN", *b"OSGN"] {
            chunks.push(WritableChunk {
                fourcc: tag,
                data: self.chunk(&tag).context("missing signature")?.to_vec(),
            });
        }
        let mut words = vec![version, 0];
        for row in rows {
            words.extend_from_slice(row);
        }
        words[1] = u32::try_from(words.len())?;
        let fourcc = if self.chunk(b"SHDR").is_some() {
            *b"SHDR"
        } else {
            *b"SHEX"
        };
        chunks.push(WritableChunk {
            fourcc,
            data: words.into_iter().flat_map(u32::to_le_bytes).collect(),
        });
        Ok(dxbc::build_dxbc(&chunks))
    }

    pub fn section_count(&self) -> usize {
        self.inner.chunks.len()
    }

    /// Unity prefixes some records with player metadata. Validate sizes before
    /// the generic scanner allocates a chunk table.
    pub fn parse(record: &'a [u8]) -> Result<Self> {
        let start = memchr::memmem::find(record, b"DXBC").context("missing DXBC signature")?;
        let header = record
            .get(start..start + 32)
            .context("truncated DXBC header")?;
        let len = LE::read_u32(&header[24..]) as usize;
        let count = LE::read_u32(&header[28..]) as usize;
        ensure!(
            (1..=128).contains(&count) && len >= 32 + count * 4,
            "invalid DXBC header"
        );
        let bytes = record
            .get(start..start + len)
            .context("truncated DXBC container")?;
        let inner = dxbc::scan_dxbc(bytes)
            .into_iter()
            .next()
            .context("missing DXBC container")?;
        ensure!(
            inner.chunks.len() == count
                && inner.chunks.iter().all(|c| c.data.len() == c.size as usize),
            "malformed DXBC section table"
        );
        Ok(Self { bytes, inner })
    }

    pub fn chunk(&self, name: &[u8; 4]) -> Option<&'a [u8]> {
        self.inner
            .chunks
            .iter()
            .find(|c| &c.fourcc == name)
            .map(|c| c.data)
    }

    pub fn instructions(&self) -> Result<Instructions> {
        let raw = self
            .chunk(b"SHDR")
            .or_else(|| self.chunk(b"SHEX"))
            .context("expected SM4/5 bytecode")?;
        Instructions::new(raw)
    }

    pub fn with_reflection(&self, reflection: &Reflection) -> Result<Vec<u8>> {
        let mut chunks = vec![WritableChunk {
            fourcc: *b"RDEF",
            data: reflection.encode()?,
        }];
        for chunk in &self.inner.chunks {
            if &chunk.fourcc != b"RDEF" {
                let mut data = chunk.data.to_vec();
                if !reflection.compute {
                    data.resize(data.len().next_multiple_of(4), 0);
                }
                chunks.push(WritableChunk {
                    fourcc: chunk.fourcc,
                    data,
                });
            }
        }
        let mut compiler_input = dxbc::build_dxbc(&chunks);
        // HLSLcc consumes this intermediate locally. Keep Unity's source ID.
        compiler_input[4..20].copy_from_slice(&self.bytes[4..20]);
        Ok(compiler_input)
    }
}

pub struct Instructions {
    pub version: u32,
    words: Vec<u32>,
    offsets: Vec<usize>,
}

impl Instructions {
    fn new(raw: &[u8]) -> Result<Self> {
        ensure!(
            raw.len() >= 8 && raw.len().is_multiple_of(4),
            "malformed DXBC tokens"
        );
        let mut words = vec![0; raw.len() / 4];
        LE::read_u32_into(raw, &mut words);
        ensure!(
            words[1] as usize == words.len(),
            "invalid instruction stream length"
        );
        let mut offsets = vec![2];
        let mut pos = 2;
        while pos < words.len() {
            let op = words[pos];
            let length = if opcode(op) == Opcode::CustomData {
                let len = *words.get(pos + 1).context("missing custom data length")?;
                ensure!(len >= 2, "invalid custom data length");
                len
            } else {
                (op >> 24) & 127
            };
            ensure!(
                length > 0 && length as usize <= words.len() - pos,
                "invalid instruction at word {pos}"
            );
            pos += length as usize;
            offsets.push(pos);
        }
        Ok(Self {
            version: words[0],
            words,
            offsets,
        })
    }

    pub fn rows(&self) -> impl Iterator<Item = &[u32]> {
        self.offsets
            .windows(2)
            .map(|span| &self.words[span[0]..span[1]])
    }
}

pub fn opcode(token: u32) -> Opcode {
    Opcode::from_u32(token & 0x7ff)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_damaged_container_and_code() {
        let mut dx = dxbc::build_dxbc(&[WritableChunk {
            fourcc: *b"SHEX",
            data: vec![0; 16],
        }]);
        assert!(
            Container::parse(&dx)
                .and_then(|d| d.instructions())
                .is_err()
        );
        dx[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Container::parse(&dx).is_err());
    }
}
