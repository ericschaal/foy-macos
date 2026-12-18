//! One read-only pass from original Unity objects to typed translation jobs.
use std::{
    collections::{BTreeMap, btree_map::Entry},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use unity_shader_plan::{Asset, Digest, Inventory, Job, Kind, ShaderObject, Stage};

use crate::{
    archive::{Archive, Object, Schemas, assets, file_path},
    compute,
    graphics::{GraphicsPlan, Input},
};

#[derive(Default)]
pub struct Bytecode {
    programs: BTreeMap<Digest, Vec<u8>>,
    compute: BTreeMap<Digest, compute::ComputeLayout>,
}

impl Bytecode {
    pub fn get(&self, hash: Digest) -> Result<&[u8]> {
        self.programs
            .get(&hash)
            .map(Vec::as_slice)
            .context("missing prepared bytecode")
    }

    pub fn compute_layout(&self, hash: Digest) -> Result<&compute::ComputeLayout> {
        self.compute.get(&hash).context("missing compute layout")
    }

    fn register(&mut self, input: Input) -> Result<Job> {
        let Input {
            stage,
            bytecode,
            moves,
            samplers,
            instances,
        } = input;
        let hash = Digest::of(&bytecode);
        match self.programs.entry(hash) {
            Entry::Vacant(slot) => {
                slot.insert(bytecode);
            }
            Entry::Occupied(slot) => {
                ensure!(*slot.get() == bytecode, "conflicting bytecode digests")
            }
        }
        Ok(Job {
            stage,
            bytecode: hash,
            moves,
            samplers,
            instances,
        })
    }
}

fn requests(object: Object, store: &mut Bytecode, instancing: bool) -> Result<(Kind, Vec<Job>)> {
    match object {
        Object::Graphics(mut shader) => {
            let plan = GraphicsPlan::prepare(&mut shader, instancing)?;
            let jobs = plan
                .inputs()?
                .into_iter()
                .map(|input| store.register(input))
                .collect::<Result<_>>()?;
            Ok((Kind::Shader, jobs))
        }
        Object::Compute(shader) => {
            let inputs = compute::prepare(&shader)?
                .into_iter()
                .map(|(bytecode, layout)| {
                    let job = store.register(Input {
                        stage: Stage::Compute,
                        bytecode,
                        moves: vec![],
                        samplers: vec![],
                        instances: vec![],
                    })?;
                    match store.compute.entry(job.bytecode) {
                        Entry::Vacant(slot) => {
                            slot.insert(layout);
                        }
                        Entry::Occupied(slot) => ensure!(
                            slot.get().inline == layout.inline,
                            "conflicting compute samplers"
                        ),
                    }
                    Ok(job)
                })
                .collect::<Result<_>>()?;
            Ok((Kind::ComputeShader, inputs))
        }
    }
}

pub fn prepare(data: &Path) -> Result<(Inventory, Bytecode)> {
    prepare_with_instancing(data, false)
}

pub fn prepare_with_instancing(data: &Path, instancing: bool) -> Result<(Inventory, Bytecode)> {
    let tpk = Schemas::embedded();
    let mut store = Bytecode::default();
    let mut inventory = Inventory {
        version: 1,
        assets: Vec::new(),
    };
    for file in assets(data)? {
        let path = file_path(data, &file)?;
        let mut archive = Archive::open(&path).with_context(|| file.clone())?;
        if archive.shaders().next().is_none() {
            continue;
        }
        let original = Digest::read(std::fs::File::open(&path)?)?;
        let mut objects = Vec::new();
        archive
            .visit(&tpk, |obj, _, shader| {
                let (kind, programs) = requests(shader, &mut store, instancing)?;
                objects.push(ShaderObject {
                    path_id: obj.m_PathID,
                    kind,
                    programs,
                });
                Ok(())
            })
            .with_context(|| file.clone())?;
        inventory.assets.push(Asset {
            file,
            original,
            objects,
        });
    }
    Ok((inventory, store))
}
