use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use serde::Serialize;
use unity_shader_plan::Digest;

use super::Access;

pub(super) type Key = (String, i64);
type Counts = BTreeMap<String, usize>;

#[derive(Debug, Serialize)]
pub(super) struct State {
    #[serde(skip)]
    pub digest: Digest,
    #[serde(skip)]
    pub kept: bool,
    pub readable: bool,
    pub streamed: u32,
    pub compressed: bool,
    pub vertices: u32,
}

impl State {
    pub fn satisfies(&self, access: Access) -> bool {
        access == Access::Draw
            || self.streamed == 0 && (self.readable || access == Access::Retain && self.kept)
    }
}

#[derive(Default, Debug, Serialize)]
pub(super) struct Usage {
    pub access: Access,
    pub reasons: BTreeSet<String>,
    uses: Counts,
}

#[derive(Debug, Serialize)]
pub(super) struct Decision {
    file: String,
    pub path_id: i64,
    #[serde(flatten)]
    pub state: State,
    #[serde(flatten)]
    pub usage: Usage,
    change: bool,
}

#[derive(Debug, Serialize)]
struct Unclassified {
    file: String,
    path_id: i64,
    readable: bool,
    streamed: u32,
}

/// Hashes for one rewritten mesh, independent of the surrounding asset layout.
#[derive(Debug, Serialize)]
pub struct Change {
    pub path_id: i64,
    pub access: Access,
    pub reasons: BTreeSet<String>,
    pub source_sha256: Digest,
    pub sha256: Digest,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inline_bytes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vertices_sha256: Option<Digest>,
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub files: Vec<String>,
    pub meshes: usize,
    pub streamed: usize,
    pub streamed_bytes: u64,
    pub components: Counts,
    pub schemas: BTreeMap<String, Vec<Vec<String>>>,
    pub references: Counts,
    pub unique_per_role: Counts,
    pub access: BTreeMap<Access, usize>,
    pub null_slots: Counts,
    pub review: Counts,
    pub unclassified_meshes: usize,
    no_known_consumer: Vec<Unclassified>,
    decisions: Vec<Decision>,
    pub changed: usize,
    pub inline_bytes: u64,
    pub converted: BTreeMap<String, Vec<Change>>,
}

impl Report {
    pub(super) fn edits(&self) -> BTreeMap<&str, Vec<&Decision>> {
        let mut edits = BTreeMap::<&str, Vec<_>>::new();
        for decision in &self.decisions {
            if decision.change {
                edits.entry(&decision.file).or_default().push(decision);
            }
        }
        edits
    }
}

#[derive(Default)]
pub(super) struct Graph {
    pub report: Report,
    pub meshes: BTreeMap<Key, State>,
    uses: BTreeMap<Key, Usage>,
}

fn increment(counts: &mut Counts, key: &str) {
    if let Some(count) = counts.get_mut(key) {
        *count += 1;
    } else {
        counts.insert(key.to_owned(), 1);
    }
}

impl Graph {
    pub fn record(&mut self, key: Option<Key>, role: &str, access: Access) {
        let Some(key) = key else {
            increment(&mut self.report.null_slots, role);
            return;
        };
        let usage = self.uses.entry(key).or_default();
        usage.access = usage.access.max(access);
        if !usage.uses.contains_key(role) {
            increment(&mut self.report.unique_per_role, role);
        }
        increment(&mut self.report.references, role);
        increment(&mut usage.uses, role);
        if access > Access::Draw {
            usage.reasons.insert(role.to_owned());
        }
    }

    pub fn finish(mut self) -> Result<Report> {
        let mut report = self.report;
        report.meshes = self.meshes.len();
        for mesh in self.meshes.values() {
            report.streamed += usize::from(mesh.streamed > 0);
            report.streamed_bytes += u64::from(mesh.streamed);
        }
        for (key, usage) in self.uses {
            let state = self
                .meshes
                .remove(&key)
                .with_context(|| format!("unresolved mesh reference {}:{}", key.0, key.1))?;
            *report.access.entry(usage.access).or_default() += 1;
            if usage.access == Access::Draw {
                continue;
            }
            let change = !state.satisfies(usage.access);
            if change {
                report.changed += 1;
                report.inline_bytes += u64::from(state.streamed);
            }
            report.decisions.push(Decision {
                file: key.0,
                path_id: key.1,
                state,
                usage,
                change,
            });
        }
        report.unclassified_meshes = self.meshes.len();
        for ((file, path_id), mesh) in self.meshes {
            report.no_known_consumer.push(Unclassified {
                file,
                path_id,
                readable: mesh.readable,
                streamed: mesh.streamed,
            });
        }
        Ok(report)
    }
}
