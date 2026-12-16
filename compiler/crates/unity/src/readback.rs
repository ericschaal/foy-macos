//! Read compiled records directly from an asset directory or macOS app.
use anyhow::{Context, Result, ensure};
use byteorder::{ByteOrder, LittleEndian as LE};
use std::path::Path;
use unity_shader_plan::{Digest, Readback};

use crate::{
    archive::{Archive, Object, Schemas, assets, file_path},
    blob::{self, FRAGMENT, METAL, Program, Table, VERTEX},
    schema::{ComputeShader, Shader},
};

fn graphics(shader: &Shader) -> Result<Vec<Digest>> {
    let table = Table::read(shader, METAL)?;
    let mut digests = Vec::new();
    for raw in &table.records {
        match blob::kind(raw) {
            Some(VERTEX | FRAGMENT) => digests.push(Program::parse(raw)?.metal_digest()?),
            Some(15..=22) if memchr::memmem::find(raw, b"DXBC").is_some() => {
                anyhow::bail!("D3D program in Metal table")
            }
            _ => {}
        }
    }
    Ok(digests)
}

fn compute(shader: &ComputeShader) -> Result<Vec<Digest>> {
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
                    .chunks_exact(2)
                    .map(|p| u32::from(LE::read_u16(p)));
                ensure!(
                    group.eq(entry.thread_group_size.iter().copied()),
                    "compute workgroup changed"
                );
                ensure!(
                    std::str::from_utf8(&code[20..])?.contains("computeMain"),
                    "missing compute entry point"
                );
                digests.push(Digest::of(&code[20..]));
            }
        }
    }
    ensure!(!digests.is_empty(), "no Metal compute programs");
    Ok(digests)
}

pub fn readback(data: &Path) -> Result<Readback> {
    let mut outputs = Readback::new();
    let tpk = Schemas::embedded();
    for name in assets(data)? {
        let mut archive = Archive::open(&file_path(data, &name)?).with_context(|| name.clone())?;
        archive
            .visit(&tpk, |info, _, obj| {
                let programs = match obj {
                    Object::Graphics(shader) => graphics(&shader)?,
                    Object::Compute(shader) => compute(&shader)?,
                };
                outputs
                    .entry(name.clone())
                    .or_default()
                    .insert(info.m_PathID, programs);
                Ok(())
            })
            .with_context(|| name.clone())?;
    }
    ensure!(!outputs.is_empty(), "no shader assets to verify");
    Ok(outputs)
}
