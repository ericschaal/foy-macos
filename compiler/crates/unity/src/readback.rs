//! Verify logical Unity shader objects, independent of their LZ4 representation.
use anyhow::{Context, Result, ensure};
use byteorder::{ByteOrder, LittleEndian as LE};
use std::{collections::BTreeMap, path::Path};
use unity_shader_plan::{Digest, Readback, Stage};

use crate::{
    archive::{Archive, Object, Schemas, assets, file_path},
    blob::{self, D3D11, FRAGMENT, METAL, Program, Table, VERTEX},
    schema::ComputeShader,
};

/// Absolute offsets and LZ4 block sizes can vary across encoder releases.
/// Keep the ordered D3D and Metal records, shader fields and all compute data.
#[derive(Default)]
pub struct Snapshot {
    pub programs: Readback,
    pub objects: BTreeMap<String, BTreeMap<i64, Digest>>,
}

impl Snapshot {
    pub fn compare(&self, other: &Self) -> Result<()> {
        unity_shader_plan::compare(&self.programs, &other.programs)?;
        for (file, items) in &self.objects {
            for (&id, hash) in items {
                ensure!(
                    other.objects.get(file).and_then(|o| o.get(&id)) == Some(hash),
                    "{file}#{id}: shader metadata, bindings or program tables differ"
                );
            }
        }
        Ok(())
    }
}

type Sink<'a> = dyn FnMut(Stage, Digest, &[u8]) -> Result<()> + 'a;

fn graphics(table: &Table, emit: &mut Sink<'_>) -> Result<Vec<Digest>> {
    let mut digests = Vec::new();
    for raw in &table.records {
        match blob::kind(raw) {
            Some(VERTEX | FRAGMENT) => {
                let program = Program::parse(raw)?;
                let text = program.metal_source()?.as_bytes();
                let digest = Digest::of(text);
                let stage = if program.kind == VERTEX {
                    Stage::Vertex
                } else {
                    Stage::Fragment
                };
                emit(stage, digest, text)?;
                digests.push(digest);
            }
            Some(15..=22) if memchr::memmem::find(raw, b"DXBC").is_some() => {
                anyhow::bail!("D3D program in Metal table")
            }
            _ => {}
        }
    }
    Ok(digests)
}

fn compute(shader: &ComputeShader, emit: &mut Sink<'_>) -> Result<Vec<Digest>> {
    let mut digests = Vec::new();
    for renderer in shader.variants.iter().filter(|v| v.target_renderer == 16) {
        for kernel in &renderer.kernels {
            for entry in &kernel.unique_variants {
                let code = &entry.code;
                ensure!(
                    code.len() > 20
                        && LE::read_u32(code) == 0xdeadcafe
                        && LE::read_u32(&code[4..]) == 1
                        && LE::read_u32(&code[8..]) == 20
                        && LE::read_u16(&code[18..]) == 1,
                    "invalid compute header"
                );
                let group = code[12..18]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| u32::from(LE::read_u16(p)));
                ensure!(
                    group.eq(entry.thread_group_size.iter().copied()),
                    "compute workgroup changed"
                );
                ensure!(
                    std::str::from_utf8(&code[20..])?.contains("computeMain"),
                    "missing compute entry point"
                );
                let digest = Digest::of(&code[20..]);
                emit(Stage::Compute, digest, &code[20..])?;
                digests.push(digest);
            }
        }
    }
    ensure!(!digests.is_empty(), "no Metal compute programs");
    Ok(digests)
}

fn hashes(table: &Table) -> Vec<Digest> {
    table.records.iter().map(|r| Digest::of(r)).collect()
}

pub fn snapshot(
    data: &Path,
    mut emit: impl FnMut(Stage, Digest, &[u8]) -> Result<()>,
) -> Result<Snapshot> {
    let mut output = Snapshot::default();
    let tpk = Schemas::embedded();
    for name in assets(data)? {
        let mut archive = Archive::open(&file_path(data, &name)?).with_context(|| name.clone())?;
        archive
            .visit(&tpk, |info, node, mut obj| {
                let mut records = Vec::new();
                let programs = match &mut obj {
                    Object::Graphics(shader) => {
                        ensure!(
                            shader.platforms == [D3D11, METAL],
                            "unexpected renderer list"
                        );
                        records.push(hashes(&Table::read(shader, D3D11)?));
                        let metal = Table::read(shader, METAL)?;
                        records.push(hashes(&metal));
                        shader.compressed_blob.clear();
                        shader.offsets.clear();
                        shader.compressed_lengths.clear();
                        shader.decompressed_lengths.clear();
                        graphics(&metal, &mut emit)?
                    }
                    Object::Compute(shader) => compute(shader, &mut emit)?,
                };
                let metadata = Digest::of(&obj.encode(node)?);
                let digest = Digest::of_record(&(metadata, records))?;
                output
                    .programs
                    .entry(name.clone())
                    .or_default()
                    .insert(info.m_PathID, programs);
                output
                    .objects
                    .entry(name.clone())
                    .or_default()
                    .insert(info.m_PathID, digest);
                Ok(())
            })
            .with_context(|| name.clone())?;
    }
    ensure!(!output.programs.is_empty(), "no shader assets to verify");
    Ok(output)
}

pub fn readback(data: &Path) -> Result<Readback> {
    Ok(snapshot(data, |_, _, _| Ok(()))?.programs)
}
