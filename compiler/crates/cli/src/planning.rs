use anyhow::{Result, ensure};
use clap::Args;
use serde::Serialize;
use std::path::{Path, PathBuf};

use crate::{paths, tools::Toolchain};
use unity_serialized::Bytecode;
use unity_shader_plan::{Digest, Plan, Stage};

#[derive(Debug, Args)]
pub struct Source {
    /// Windows installation, executable or a *_Data folder.
    pub source: PathBuf,
    /// Folder containing the unity-hlslcc translator.
    #[arg(long)]
    pub tools: Option<PathBuf>,
}

pub struct Prepared {
    pub unity: String,
    pub data: PathBuf,
    pub tools: Toolchain,
    pub plan: Plan,
    pub code: Bytecode,
}

#[derive(Serialize)]
pub struct Summary {
    pub plan: Digest,
    pub assets: usize,
    pub objects: usize,
    pub placements: usize,
    pub graphics_jobs: usize,
    pub compute_jobs: usize,
}

pub fn supported_version(data: &Path) -> Result<String> {
    let inspection = unity_serialized::inspect(data, false)?;
    ensure!(
        inspection.blockers.is_empty(),
        "{}",
        inspection.blockers.join(", ")
    );
    Ok(inspection.unity)
}

impl Prepared {
    pub fn read(args: &Source) -> Result<Self> {
        Self::using(args, crate::Backend::Cpp)
    }

    pub fn using(args: &Source, backend: crate::Backend) -> Result<Self> {
        let data = paths::windows(&args.source)?;
        let unity = supported_version(&data)?;
        let tools = Toolchain::using(args.tools.as_deref(), backend)?;
        let (input, code) =
            unity_serialized::prepare_with_instancing(&data, backend == crate::Backend::Hybrid)?;
        let plan = Plan::new(input, tools.identity)?;
        Ok(Self {
            unity,
            data,
            tools,
            plan,
            code,
        })
    }

    pub fn summary(&self) -> Result<Summary> {
        let plan = &self.plan;
        let compute_jobs = plan
            .jobs()
            .values()
            .filter(|j| j.stage == Stage::Compute)
            .count();
        Ok(Summary {
            plan: plan.fingerprint()?,
            assets: plan.files().len(),
            objects: plan.files().values().map(|f| f.objects.len()).sum(),
            placements: plan.records(),
            graphics_jobs: plan.jobs().len() - compute_jobs,
            compute_jobs,
        })
    }
}
