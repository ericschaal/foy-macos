//! Extract compute programs from a verified macOS Unity player for device tests.
//! Read one ComputeShader object at a time, never an entire scene or asset file.
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use byteorder::{ByteOrder, LittleEndian as LE};
use rabex::objects::ClassId;
use serde::Serialize;
use unity_shader_plan::Digest;

use crate::{
    archive::{Archive, Schemas},
    compute, mesh,
    schema::{ComputeShader, ComputeShaderKernel, ComputeShaderResource},
};

const DEFAULTS: &str = "unity default resources";
const MAX_COMPUTE_BYTES: u32 = 64 * 1024 * 1024;
const ENTRY: &str = "computeMain";

/// Program order is significant. Each row describes the corresponding N.metal.
#[derive(Debug, Serialize)]
pub struct Kernel {
    pub asset: String,
    pub kernel: String,
    pub thread_group: [u32; 3],
}

pub struct Programs {
    pub game: Vec<Kernel>,
    pub engine: Vec<Kernel>,
}

type Slots = BTreeMap<String, i32>;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Bindings {
    cbs: Slots,
    in_buffers: Slots,
    textures: Slots,
    out_buffers: Slots,
    samplers: Slots,
}

impl Bindings {
    fn read(kernel: &ComputeShaderKernel) -> Result<Self> {
        fn slots(resources: &[ComputeShaderResource]) -> Result<Slots> {
            let mut result = Slots::new();
            for item in resources {
                // Out buffers can pack an append-counter slot in the upper bits.
                ensure!(
                    item.bind_point >= 0
                        && result.insert(item.name.clone(), item.bind_point).is_none(),
                    "duplicate or invalid compute binding {}",
                    item.name
                );
            }
            Ok(result)
        }
        Ok(Self {
            cbs: slots(&kernel.cbs)?,
            in_buffers: slots(&kernel.in_buffers)?,
            textures: slots(&kernel.textures)?,
            out_buffers: slots(&kernel.out_buffers)?,
            samplers: kernel
                .textures
                .iter()
                .filter(|item| item.sampler_bind_point >= 0)
                .map(|item| (item.name.clone(), item.sampler_bind_point))
                .collect(),
        })
    }
}

#[derive(Serialize)]
struct Record {
    #[serde(flatten)]
    descriptor: Kernel,
    path_id: i64,
    entry: &'static str,
    bindings: Bindings,
    sha256: Digest,
}

fn program(kernel: &ComputeShaderKernel) -> Result<([u32; 3], &[u8])> {
    let (header, source) = kernel
        .code
        .split_at_checked(20)
        .context("truncated Metal compute header")?;
    ensure!(
        LE::read_u32(header) == 0xdeadcafe
            && LE::read_u32(&header[4..]) == 1
            && LE::read_u32(&header[8..]) == 20,
        "invalid Metal compute header"
    );
    let shape: [u32; 3] = std::array::from_fn(|i| LE::read_u16(&header[12 + 2 * i..]).into());
    ensure!(
        kernel.thread_group_size == shape
            && !shape.contains(&0)
            && shape.into_iter().map(u64::from).product::<u64>() <= 1024,
        "invalid or mismatched Metal thread group {shape:?}"
    );
    // Some built-in Unity programs have a trailing NUL. Keep the payload
    // byte-for-byte identical to what the player receives.
    ensure!(
        std::str::from_utf8(source)?.contains(ENTRY),
        "missing Metal compute entry point"
    );
    Ok((shape, source))
}

fn extract_shader(
    shader: &ComputeShader,
    path_id: i64,
    folder: &Path,
    rows: &mut Vec<Record>,
) -> Result<()> {
    for platform in shader
        .variants
        .iter()
        .filter(|v| v.target_renderer == compute::METAL)
    {
        for parent in &platform.kernels {
            for kernel in &parent.unique_variants {
                let (thread_group, source) =
                    program(kernel).with_context(|| parent.name.clone())?;
                let row = Record {
                    descriptor: Kernel {
                        asset: shader.name.clone(),
                        kernel: parent.name.clone(),
                        thread_group,
                    },
                    path_id,
                    entry: ENTRY,
                    bindings: Bindings::read(kernel)?,
                    sha256: Digest::of(source),
                };
                File::create_new(folder.join(format!("{}.metal", rows.len())))?
                    .write_all(source)?;
                rows.push(row);
            }
        }
    }
    Ok(())
}

fn archive(
    path: &Path,
    tpk: &Schemas,
    paired: Option<&compute::Check>,
    folder: &Path,
    rows: &mut Vec<Record>,
) -> Result<()> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        "expected a regular Unity file"
    );
    let archive = Archive::open(path)?;
    if paired.is_none() {
        ensure!(
            archive.file.m_TargetPlatform == Some(2),
            "expected macOS player default resources"
        );
        ensure!(
            archive.shaders().any(|o| o.m_ClassID == ClassId::Shader),
            "missing default shaders"
        );
    }
    for info in archive
        .shaders()
        .filter(|o| o.m_ClassID == ClassId::ComputeShader)
    {
        ensure!(
            info.m_Size <= MAX_COMPUTE_BYTES,
            "compute object {} exceeds 64 MiB",
            info.m_PathID
        );
        archive.schema(info, tpk)?;
        let shader: ComputeShader = archive.decode(info, tpk)?;
        if let Some(check) = paired {
            // Game files retain D3D11 renderer tables. The macOS player ships
            // native variants only, so it has no Windows counterpart to check.
            check
                .verify(&shader, |_, _, _| Ok(()))
                .with_context(|| shader.name.clone())?;
        }
        extract_shader(&shader, info.m_PathID, folder, rows)
            .with_context(|| format!("{} object {}", shader.name, info.m_PathID))?;
    }
    Ok(())
}

fn manifest(folder: &Path, rows: Vec<Record>) -> Result<Vec<Kernel>> {
    ensure!(
        !rows.is_empty(),
        "no Metal kernels for {}",
        folder.display()
    );
    serde_json::to_writer(File::create_new(folder.join("programs.json"))?, &rows)?;
    Ok(rows.into_iter().map(|record| record.descriptor).collect())
}

/// Write only into a new private scratch directory. The caller owns cleanup.
pub fn extract(data: &Path, destination: &Path) -> Result<Programs> {
    let data = data.canonicalize()?;
    let resources = data.parent().context("missing player resources")?;
    let parent = destination
        .parent()
        .context("missing scratch parent")?
        .canonicalize()?;
    ensure!(
        !parent.starts_with(resources),
        "compute scratch must be outside player resources"
    );
    fs::DirBuilder::new().mode(0o700).create(destination)?;
    let tpk = Schemas::embedded();
    let check = compute::Check::new()?;
    let mut rows = Vec::new();
    let builtin = format!("Resources/{DEFAULTS}");
    for name in mesh::serialized_files(&data)? {
        if name != builtin {
            archive(
                &data.join(&name),
                &tpk,
                Some(&check),
                destination,
                &mut rows,
            )
            .with_context(|| name.clone())?;
        }
    }
    let game = manifest(destination, rows)?;
    let engine = destination.join("engine");
    fs::DirBuilder::new().mode(0o700).create(&engine)?;
    let mut rows = Vec::new();
    archive(&resources.join(DEFAULTS), &tpk, None, &engine, &mut rows)
        .context("Unity default resources")?;
    Ok(Programs {
        game,
        engine: manifest(&engine, rows)?,
    })
}

#[cfg(test)]
mod tests;
