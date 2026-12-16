//! Unity's per-renderer LZ4 segments, program records and Metal headers.
//! Format references and notices are listed in compiler/README.md.
use crate::schema::Shader;
use anyhow::{Context, Result, ensure};
use binrw::{BinReaderExt, BinWriterExt, binrw};
use byteorder::{ByteOrder, LittleEndian as LE};
use std::io::Cursor;
use unity_shader_plan::Digest;

pub const D3D11: u32 = 4;
pub const METAL: u32 = 14;
pub const VERTEX: u32 = 23;
pub const FRAGMENT: u32 = 24;
pub const SERIALIZED_PROGRAM: u32 = 202012090;
const MAX_DECOMPRESSED: usize = 512 * 1024 * 1024;

#[binrw]
#[brw(little)]
#[derive(Default, Debug, Clone)]
pub struct AlignedBytes {
    #[br(temp,assert(len<=MAX_DECOMPRESSED as u32))]
    #[bw(try_calc = u32::try_from(bytes.len()))]
    len: u32,
    #[br(count=len)]
    #[brw(align_after = 4)]
    pub bytes: Vec<u8>,
}

#[binrw]
#[brw(little, magic = 202012090u32)]
#[derive(Debug)]
pub struct Program {
    pub kind: u32,
    pub stats: [u32; 4],
    #[br(temp,assert(keyword_count<=65536))]
    #[bw(try_calc=u32::try_from(keywords.len()))]
    keyword_count: u32,
    #[br(count=keyword_count)]
    pub keywords: Vec<AlignedBytes>,
    pub code: AlignedBytes,
    #[br(parse_with=binrw::helpers::until_eof)]
    pub tail: Vec<u32>,
}

impl Program {
    pub fn parse(raw: &[u8]) -> Result<Self> {
        ensure!(raw.len().is_multiple_of(4), "unaligned program record");
        Ok(Cursor::new(raw).read_le()?)
    }

    pub fn metal_digest(&self) -> Result<Digest> {
        let code = &self.code.bytes;
        ensure!(
            matches!(self.kind, VERTEX | FRAGMENT) && code.len() > 61,
            "invalid Metal program"
        );
        ensure!(
            LE::read_u32(code) == 0xf00dcafe
                && LE::read_u32(&code[4..]) == 48
                && LE::read_u32(&code[12..]) == 60
                && code[59] == 0
                && code.last() == Some(&0),
            "invalid Metal program header"
        );
        let text = std::str::from_utf8(&code[60..code.len() - 1])?;
        let (header, source) = text.split_once('\n').context("missing Metal symbol")?;
        let sha = Digest::of(source.as_bytes()).to_string();
        let kind = if self.kind == VERTEX { 'v' } else { 'f' };
        let expected = format!("{kind}{}", &sha[..10]);
        ensure!(
            header == format!("#define xlatMtlMain {expected}")
                && &code[48..59] == expected.as_bytes()
                && source.matches("xlatMtlMain(").count() == 1,
            "incorrect Metal source, symbol or stage"
        );
        Ok(Digest::of(text.as_bytes()))
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = Cursor::new(Vec::new());
        out.write_le(self)?;
        Ok(out.into_inner())
    }
}

pub fn kind(raw: &[u8]) -> Option<u32> {
    let header = raw.get(..8)?;
    (LE::read_u32(header) == SERIALIZED_PROGRAM).then(|| LE::read_u32(&header[4..]))
}

pub struct Table {
    pub records: Vec<Vec<u8>>,
    pub segmented: bool,
}

impl Table {
    pub fn read(shader: &Shader, platform: u32) -> Result<Self> {
        let index = shader
            .platforms
            .iter()
            .position(|&id| id == platform)
            .context("missing shader renderer")?;
        let offsets = shader
            .offsets
            .get(index)
            .context("missing shader offsets")?;
        let compressed = shader
            .compressed_lengths
            .get(index)
            .context("missing compressed sizes")?;
        let raw = shader
            .decompressed_lengths
            .get(index)
            .context("missing decompressed sizes")?;
        ensure!(
            !offsets.is_empty() && offsets.len() == compressed.len() && offsets.len() == raw.len(),
            "renderer segment counts differ"
        );
        let mut chunks = Vec::with_capacity(offsets.len());
        let mut remaining = MAX_DECOMPRESSED;
        for ((&start, &len), &expected) in offsets.iter().zip(compressed).zip(raw) {
            let bytes = shader
                .compressed_blob
                .get(start as usize..start as usize + len as usize)
                .context("shader segment outside blob")?;
            remaining = remaining
                .checked_sub(expected as usize)
                .context("oversized shader")?;
            let payload = lz4_flex::block::decompress(bytes, expected as usize)?;
            ensure!(
                payload.len() == expected as usize,
                "unexpected shader decompression size"
            );
            chunks.push(payload);
        }
        Self::from_chunks(&chunks)
    }

    fn from_chunks(chunks: &[Vec<u8>]) -> Result<Self> {
        let header = chunks.first().context("missing shader table")?;
        let count = LE::read_u32(header.get(..4).context("truncated shader table")?) as usize;
        let table = header
            .get(4..4 + count * 12)
            .context("truncated program offsets")?;
        let mut records = Vec::with_capacity(count);
        let mut remaining = MAX_DECOMPRESSED;
        for entry in table.chunks_exact(12) {
            let offset = LE::read_u32(entry) as usize;
            let len = LE::read_u32(&entry[4..]) as usize;
            let segment = LE::read_u32(&entry[8..]) as usize;
            let chunk = chunks.get(segment).context("missing shader segment")?;
            remaining = remaining
                .checked_sub(len)
                .context("oversized shader table")?;
            ensure!(
                segment != 0 || offset >= 4 + table.len(),
                "program overlaps offset table"
            );
            let data = chunk
                .get(offset..offset + len)
                .context("program outside shader segment")?;
            records.push(data.to_vec());
        }
        Ok(Self {
            records,
            segmented: chunks.len() > 1,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_invalid_chunk_coordinates() {
        for entry in [[0u32, 0, 0], [16, 8, 2], [16, 10, 0]] {
            let bytes = [1, entry[0], entry[1], entry[2]]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            assert!(Table::from_chunks(&[bytes]).is_err());
        }
    }

    #[test]
    fn program_preserves_keywords_and_channel_bytes() -> Result<()> {
        let program = Program {
            kind: VERTEX,
            stats: [0; 4],
            keywords: vec![AlignedBytes {
                bytes: b"FOG".to_vec(),
            }],
            code: AlignedBytes {
                bytes: vec![1, 2, 3, 4, 5],
            },
            tail: vec![7, 1, 0, 13],
        };
        let raw = program.encode()?;
        assert_eq!(Program::parse(&raw)?.encode()?, raw);
        assert!(Program::parse(&raw[..raw.len() - 1]).is_err());
        Ok(())
    }
}
