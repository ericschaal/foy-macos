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
