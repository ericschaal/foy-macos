//! Read player programs without planning a port, rewriting assets or unpacking
//! bundles to disk. A successful visit says nothing about player compatibility.
use crate::{
    archive::{Archive, Object, Schemas},
    blob::{self, Program, Table},
    compute,
    d3d::Container,
};
use anyhow::{Context, Result, ensure};
use rabex::files::bundlefile::{BundleFileReader, ExtractionConfig};
use serde::Serialize;
use std::{
    fs::File,
    io::{BufReader, Cursor, Read, Seek},
    path::{Path, PathBuf},
};
use unity_shader_plan::Stage;

#[derive(Default, Serialize)]
pub struct Inventory {
    pub files: usize,
    pub bundles: usize,
    pub graphics: usize,
    pub compute: usize,
    pub empty_kernels: usize,
}

pub enum Payload<'a> {
    Metal(&'a [u8]),
    /// Geometry, hull and domain programs have no standalone Metal stage.
    Dxbc(Option<Stage>, &'a [u8]),
}

impl Inventory {
    fn archive(
        &mut self,
        mut archive: Archive<impl Read + Seek>,
        schemas: &Schemas,
        visit: &mut impl FnMut(Payload<'_>) -> Result<()>,
    ) -> Result<()> {
        self.files += 1;
        archive.visit(schemas, |_, _, object| {
            match object {
                Object::Graphics(shader) => {
                    self.graphics += 1;
                    for &backend in &shader.platforms {
                        if !matches!(backend, blob::D3D11 | blob::METAL) {
                            continue;
                        }
                        for raw in Table::read(&shader, backend)?.records {
                            let Some(kind @ 15..=24) = blob::kind(&raw) else {
                                continue; // parameter table
                            };
                            match (backend, kind) {
                                (blob::METAL, blob::VERTEX | blob::FRAGMENT) => {
                                    visit(Payload::Metal(&Program::parse(&raw)?.code.bytes))?;
                                }
                                (blob::D3D11, 15..=22) => {
                                    let stage = match kind {
                                        15 | 16 => Some(Stage::Vertex),
                                        17 | 18 => Some(Stage::Fragment),
                                        _ => None,
                                    };
                                    visit(Payload::Dxbc(stage, Container::parse(&raw)?.bytes))?;
                                }
                                _ => anyhow::bail!(
                                    "program {kind} disagrees with renderer {backend}"
                                ),
                            }
                        }
                    }
                }
                Object::Compute(shader) => {
                    self.compute += 1;
                    for variant in shader.variants {
                        if !matches!(variant.target_renderer, compute::D3D11 | compute::METAL) {
                            continue;
                        }
                        for kernel in variant.kernels {
                            for item in kernel.unique_variants {
                                if item.code.is_empty() && item.thread_group_size == [0; 3] {
                                    self.empty_kernels += 1;
                                } else if variant.target_renderer == compute::D3D11 {
                                    visit(Payload::Dxbc(
                                        Some(Stage::Compute),
                                        Container::parse(&item.code)?.bytes,
                                    ))?;
                                } else {
                                    ensure!(!item.code.is_empty(), "missing Metal kernel");
                                    visit(Payload::Metal(&item.code))?;
                                }
                            }
                        }
                    }
                }
            }
            Ok(())
        })
    }

    fn file(
        &mut self,
        path: &Path,
        schemas: &Schemas,
        visit: &mut impl FnMut(Payload<'_>) -> Result<()>,
    ) -> Result<()> {
        if path.extension().is_none_or(|ext| ext != "bundle") {
            return self.archive(Archive::open(path)?, schemas, visit);
        }
        let mut reader = BufReader::new(File::open(path)?);
        let mut header = [0; 8];
        reader.read_exact(&mut header)?;
        ensure!(header == *b"UnityFS\0", "expected UnityFS bundle");
        reader.rewind()?;
        let config = ExtractionConfig::default().assume_recent_unity();
        let mut bundle = BundleFileReader::from_reader(reader, &config)?;
        self.bundles += 1;
        while let Some(mut file) = bundle.next_serialized() {
            let bytes = file.read()?;
            let archive = Archive::from_reader(Cursor::new(bytes), bytes.len() as u64)?;
            self.archive(archive, schemas, visit)?;
        }
        Ok(())
    }
}

pub fn scan(
    paths: &[PathBuf],
    mut visit: impl FnMut(Payload<'_>) -> Result<()>,
) -> Result<Inventory> {
    let schemas = Schemas::embedded();
    let mut inventory = Inventory::default();
    for path in paths {
        inventory
            .file(path, &schemas, &mut visit)
            .with_context(|| path.display().to_string())?;
    }
    Ok(inventory)
}
