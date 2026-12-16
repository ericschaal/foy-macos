use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{Digest, JobId, Plan};

/// An entry for every shader object, including stripped shaders with zero programs.
pub type Readback = BTreeMap<String, BTreeMap<i64, Vec<Digest>>>;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub plan: Digest,
    pub programs: Readback,
}

#[derive(Debug, Error)]
pub enum Mismatch {
    #[error("shader pack was made from a different compilation plan")]
    Fingerprint,
    #[error("one translation job was assigned conflicting packed sources")]
    InconsistentJob,
    #[error("compilation produced an incomplete or unexpected job inventory")]
    Jobs,
    #[error("asset inventory changed during packing")]
    Files,
    #[error("{0}: missing or unexpected shader object")]
    Objects(String),
    #[error("{file}#{id}: program count changed from {expected} to {found}")]
    Count {
        file: String,
        id: i64,
        expected: usize,
        found: usize,
    },
    #[error("{file}#{id}: Metal source differs at program {index}")]
    Source { file: String, id: i64, index: usize },
    #[error(transparent)]
    Plan(#[from] crate::PlanError),
}

impl Plan {
    pub fn evidence(&self, receipts: &BTreeMap<JobId, Digest>) -> Result<Evidence, Mismatch> {
        if !self.jobs().keys().eq(receipts.keys()) {
            return Err(Mismatch::Jobs);
        }
        let mut programs = Readback::new();
        for (file, placements) in self.files() {
            let objects = placements
                .objects
                .iter()
                .map(|(&id, slots)| {
                    let outputs = slots.iter().map(|job| receipts[job]).collect();
                    (id, outputs)
                })
                .collect();
            programs.insert(file.clone(), objects);
        }
        Ok(Evidence {
            plan: self.fingerprint()?,
            programs,
        })
    }
}

impl Evidence {
    /// Validate the complete source-to-destination mapping without translating.
    pub fn check_plan(&self, plan: &Plan) -> Result<(), Mismatch> {
        if self.plan != plan.fingerprint()? {
            return Err(Mismatch::Fingerprint);
        }
        if !self.programs.keys().eq(plan.files().keys()) {
            return Err(Mismatch::Files);
        }
        let mut assigned = BTreeMap::new();
        for (file, placements) in plan.files() {
            let actual = &self.programs[file];
            if !placements.objects.keys().eq(actual.keys()) {
                return Err(Mismatch::Objects(file.clone()));
            }
            for (&id, jobs) in &placements.objects {
                let records = &actual[&id];
                if jobs.len() != records.len() {
                    return Err(Mismatch::Count {
                        file: file.clone(),
                        id,
                        expected: jobs.len(),
                        found: records.len(),
                    });
                }
                for (job, digest) in jobs.iter().zip(records) {
                    if assigned
                        .insert(job, digest)
                        .is_some_and(|old| old != digest)
                    {
                        return Err(Mismatch::InconsistentJob);
                    }
                }
            }
        }
        Ok(())
    }

    pub fn verify(&self, actual: &Readback) -> Result<(), Mismatch> {
        compare(&self.programs, actual)
    }
}

pub fn compare(expected: &Readback, actual: &Readback) -> Result<(), Mismatch> {
    if expected.is_empty() || !expected.keys().eq(actual.keys()) {
        return Err(Mismatch::Files);
    }
    for (file, want) in expected {
        let found = &actual[file];
        if want.is_empty() || !want.keys().eq(found.keys()) {
            return Err(Mismatch::Objects(file.clone()));
        }
        for (&id, expected) in want {
            let records = &found[&id];
            if records.len() != expected.len() {
                return Err(Mismatch::Count {
                    file: file.clone(),
                    id,
                    expected: expected.len(),
                    found: records.len(),
                });
            }
            if let Some(index) = records.iter().zip(expected).position(|(a, b)| a != b) {
                return Err(Mismatch::Source {
                    file: file.clone(),
                    id,
                    index,
                });
            }
        }
    }
    Ok(())
}
