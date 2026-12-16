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
pub struct Bytecode(BTreeMap<Digest, Vec<u8>>);

impl Bytecode {
    pub fn get(&self, hash: Digest) -> Result<&[u8]> {
        self.0
            .get(&hash)
            .map(Vec::as_slice)
            .context("missing prepared bytecode")
    }

    fn register(&mut self, input: Input) -> Result<Job> {
        let Input {
            stage,
            bytecode,
            moves,
            samplers,
        } = input;
        let hash = Digest::of(&bytecode);
        match self.0.entry(hash) {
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
        })
    }
}

fn requests(object: Object) -> Result<(Kind, Vec<Input>)> {
    match object {
        Object::Graphics(mut shader) => {
            let plan = GraphicsPlan::prepare(&mut shader)?;
            Ok((Kind::Shader, plan.inputs()?))
        }
        Object::Compute(shader) => {
            let inputs = compute::prepare(&shader)?
                .into_iter()
                .map(|bytecode| Input {
                    stage: Stage::Compute,
                    bytecode,
                    moves: vec![],
                    samplers: vec![],
                })
                .collect();
            Ok((Kind::ComputeShader, inputs))
        }
    }
}

pub fn prepare(data: &Path) -> Result<(Inventory, Bytecode)> {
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
                let (kind, inputs) = requests(shader)?;
                let programs = inputs
                    .into_iter()
                    .map(|input| store.register(input))
                    .collect::<Result<_>>()?;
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
