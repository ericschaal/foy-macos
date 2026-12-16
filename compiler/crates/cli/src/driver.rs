use anyhow::{Context, Result, ensure};
use clap::Args;
use rayon::prelude::*;
use std::{collections::BTreeMap, num::NonZeroUsize, path::PathBuf};
use unity_shader_plan::{Evidence, JobId, Product};

use crate::{
    cache::Cache,
    planning::{Prepared, Source},
    tools, translation,
};

#[derive(Args, Debug)]
pub struct Compilation {
    #[command(flatten)]
    pub input: Source,
    /// Number of compiler processes to use at once.
    #[arg(long, short = 'j', default_value = "4")]
    pub jobs: NonZeroUsize,
    /// Reusable program cache, outside the source installation.
    #[arg(long)]
    pub cache: Option<PathBuf>,
}

pub struct Compiled {
    pub programs: BTreeMap<JobId, Product>,
    pub evidence: Evidence,
    pub hits: usize,
}

impl Compilation {
    pub fn cache_root(&self) -> Result<PathBuf> {
        self.cache.clone().map_or_else(tools::cache_directory, Ok)
    }

    pub fn compile(&self, source: &Prepared) -> Result<Compiled> {
        let root = self.cache_root()?;
        ensure!(!root.is_symlink(), "linked shader cache");
        let root = crate::paths::destination(&root, &source.data)?;
        let cache = Cache::open(&root)?;
        let scratch = tempfile::tempdir()?;
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(self.jobs.get())
            .build()?;
        let jobs = source.plan.jobs();
        eprintln!(
            "Translating {} distinct jobs for {} placements",
            jobs.len(),
            source.plan.records()
        );
        let results = pool.install(|| {
            jobs.par_iter()
                .map(|(&id, job)| {
                    let result = (|| -> Result<_> {
                        if let Some(product) = cache.get(id, job)? {
                            return Ok((id, product, true));
                        }
                        let code = source.code.get(job.bytecode)?;
                        let product =
                            translation::translate(&source.tools, scratch.path(), job, code)?;
                        product.validate(job)?;
                        Ok((id, cache.store(id, product)?, false))
                    })();
                    result.with_context(|| format!("{:?} translation {}", job.stage, id.0))
                })
                .collect::<Result<Vec<_>>>()
        })?;
        source.tools.check()?;
        let mut programs = BTreeMap::new();
        let mut digests = BTreeMap::new();
        let mut hits = 0;
        for (id, product, cached) in results {
            hits += usize::from(cached);
            digests.insert(id, product.packed_digest(jobs[&id].stage));
            programs.insert(id, product);
        }
        ensure!(programs.len() == jobs.len(), "incomplete compilation");
        let evidence = source.plan.evidence(&digests)?;
        Ok(Compiled {
            programs,
            evidence,
            hits,
        })
    }
}
