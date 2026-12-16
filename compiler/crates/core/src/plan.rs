use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, btree_map::Entry};
use thiserror::Error;

use crate::{Digest, Inventory, Job, Kind, Stage, is_asset};

/// Bump this when a cached result changes shape or meaning.
const TRANSLATION_FORMAT: &str = "unity-metal/1";
pub const GRAPHICS_FLAGS: &str = "0x1020081";

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tools {
    pub graphics: Digest,
    pub compute: Digest,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct JobId(pub Digest);

#[derive(Debug, Error)]
pub enum PlanError {
    #[error("unsupported inventory version {0}")]
    Version(u32),
    #[error("invalid, duplicate or empty asset {0:?}")]
    Asset(String),
    #[error("invalid or duplicate shader object {file}#{id}")]
    Object { file: String, id: i64 },
    #[error("{file}#{id} program {position}: {reason}")]
    Program {
        file: String,
        id: i64,
        position: usize,
        reason: &'static str,
    },
    #[error("no translatable shader programs")]
    Empty,
    #[error("two distinct jobs have the same digest")]
    Collision,
    #[error("could not encode the plan")]
    Encoding(#[from] serde_json::Error),
}

#[derive(Debug, Serialize)]
pub struct Placements {
    pub original: Digest,
    pub objects: BTreeMap<i64, Vec<JobId>>,
}

#[derive(Debug, Serialize)]
pub struct Plan {
    tools: Tools,
    files: BTreeMap<String, Placements>,
    jobs: BTreeMap<JobId, Job>,
}

impl Plan {
    pub fn new(input: Inventory, tools: Tools) -> Result<Self, PlanError> {
        if input.version != 1 {
            return Err(PlanError::Version(input.version));
        }
        let mut plan = Self {
            tools,
            files: BTreeMap::new(),
            jobs: BTreeMap::new(),
        };
        for asset in input.assets {
            let file = asset.file;
            if !is_asset(&file) || plan.files.contains_key(&file) || asset.objects.is_empty() {
                return Err(PlanError::Asset(file));
            }
            let mut objects = BTreeMap::new();
            for shader in asset.objects {
                let id = shader.path_id;
                if id == 0
                    || objects.contains_key(&id)
                    || (shader.kind == Kind::ComputeShader && shader.programs.is_empty())
                {
                    return Err(PlanError::Object { file, id });
                }
                let mut slots = Vec::with_capacity(shader.programs.len());
                for (position, mut job) in shader.programs.into_iter().enumerate() {
                    let problem = |reason| PlanError::Program {
                        file: file.clone(),
                        id,
                        position,
                        reason,
                    };
                    if (shader.kind == Kind::ComputeShader) != (job.stage == Stage::Compute) {
                        return Err(problem("wrong stage for shader object"));
                    }
                    job.canonicalize().map_err(problem)?;
                    slots.push(plan.schedule(job)?);
                }
                objects.insert(id, slots);
            }
            plan.files.insert(
                file,
                Placements {
                    original: asset.original,
                    objects,
                },
            );
        }
        if plan.jobs.is_empty() {
            return Err(PlanError::Empty);
        }
        Ok(plan)
    }

    fn schedule(&mut self, job: Job) -> Result<JobId, PlanError> {
        let backend = match job.stage {
            Stage::Compute => (self.tools.compute, ""),
            _ => (self.tools.graphics, GRAPHICS_FLAGS),
        };
        let key = JobId(Digest::of_record(&(TRANSLATION_FORMAT, backend, &job))?);
        match self.jobs.entry(key) {
            Entry::Vacant(slot) => {
                slot.insert(job);
            }
            Entry::Occupied(slot) if slot.get() != &job => return Err(PlanError::Collision),
            Entry::Occupied(_) => {}
        }
        Ok(key)
    }

    pub fn jobs(&self) -> &BTreeMap<JobId, Job> {
        &self.jobs
    }
    pub fn files(&self) -> &BTreeMap<String, Placements> {
        &self.files
    }
    pub fn tools(&self) -> Tools {
        self.tools
    }
    pub fn records(&self) -> usize {
        self.files
            .values()
            .flat_map(|f| f.objects.values())
            .map(Vec::len)
            .sum()
    }
    pub fn fingerprint(&self) -> Result<Digest, PlanError> {
        Ok(Digest::of_record(&(TRANSLATION_FORMAT, self))?)
    }
}
