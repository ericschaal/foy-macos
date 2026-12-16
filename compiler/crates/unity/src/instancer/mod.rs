//! Optional SDK pass for players shipping GPU Instancer. The SDK divides its
//! dispatch counts by a platform preset, while kernel dimensions are baked
//! into the supplied shaders. Select a compatible preset using both sources.
mod asset;
mod contract;

#[cfg(test)]
mod tests;

use std::{collections::BTreeMap, fs::File, path::Path};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use unity_shader_plan::Digest;

use crate::{
    archive::{Archive, Schemas, file_path},
    compute,
    schema::ComputeShader,
    settings,
};

use asset::{Record, Settings};
use contract::Contract;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Binding {
    platform: i32,
    #[serde(rename = "matrixHandlingType")]
    matrix: i32,
    #[serde(rename = "computeThreadCount")]
    preset: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Divisors {
    threads: u32,
    side: u32,
}

type Groups = BTreeMap<[u32; 3], usize>;
type Resources = BTreeMap<String, (String, i64)>;

impl Divisors {
    fn accepts(self, shape: [u32; 3]) -> bool {
        shape == [1, 1, 1]
            || shape == [self.threads, 1, 1]
            || shape == [self.side, self.side, 1]
            || shape == [self.side, 1, self.side]
    }
}

impl Contract {
    fn effective(&self, settings: Settings) -> Binding {
        if settings.custom == 0 {
            self.metal
        } else {
            settings.binding
        }
    }

    fn plan(&self, current: Settings, groups: &Groups) -> Result<Settings> {
        ensure!(!groups.is_empty(), "no compute kernels");
        let effective = self.effective(current);
        let divisors = self
            .divisors
            .get(&effective.preset)
            .context("unknown compute preset")?;
        let accepts = |d: &Divisors| groups.keys().all(|&shape| d.accepts(shape));
        if accepts(divisors) {
            return Ok(current);
        }
        let mut choices = self.divisors.iter().filter(|(_, d)| accepts(d));
        let (&preset, _) = choices
            .next()
            .with_context(|| format!("no dispatch preset matches {groups:?}"))?;
        ensure!(
            choices.next().is_none(),
            "ambiguous dispatch preset for {groups:?}"
        );
        Ok(Settings {
            custom: 1,
            binding: Binding {
                preset,
                ..effective
            },
            ..current
        })
    }

    fn groups(&self, data: &Path, resources: &Resources, tpk: &Schemas) -> Result<Groups> {
        let mut files = BTreeMap::<&str, Vec<_>>::new();
        for path in &self.compute_paths {
            let (file, id) = resources
                .get(path)
                .with_context(|| format!("missing or ambiguous compute resource {path}"))?;
            files.entry(file).or_default().push((path, *id));
        }
        let check = compute::Check::new()?;
        let mut groups = Groups::new();
        for (file, kernels) in files {
            let archive = Archive::open(&file_path(data, file)?)?;
            for (path, id) in kernels {
                let info = archive
                    .file
                    .get_object_info(id)
                    .with_context(|| format!("missing compute shader at {path}"))?;
                ensure!(
                    info.m_ClassID == rabex::objects::ClassId::ComputeShader,
                    "expected compute shader at {path}"
                );
                archive.schema(info, tpk)?;
                let shader: ComputeShader = archive.decode(info, tpk)?;
                // Check the renderer pairs, kernel order and Metal headers with
                // the same verifier used to validate the compiled shader pack.
                check
                    .verify(&shader, |_, _, _| Ok(()))
                    .with_context(|| path.clone())?;
                for kernel in shader
                    .variants
                    .iter()
                    .filter(|variant| variant.target_renderer == compute::METAL)
                    .flat_map(|variant| &variant.kernels)
                    .flat_map(|parent| &parent.unique_variants)
                {
                    let shape = kernel.thread_group_size.as_slice().try_into()?;
                    *groups.entry(shape).or_default() += 1;
                }
            }
        }
        Ok(groups)
    }
}

/// Verified dispatch dimensions and the asset containing the effective setting.
#[derive(Debug, Serialize)]
pub struct Report {
    pub file: String,
    pub settings_id: i64,
    pub custom: bool,
    pub matrix_mode: i32,
    pub platform: i32,
    pub metal_threads: u32,
    pub side: u32,
    pub compatible: bool,
    pub groups: BTreeMap<String, usize>,
    pub stock_metal_mismatches: usize,
    pub changed: bool,
    pub sha256: Digest,
}

/// Apply to a private, staged player with both Windows and Metal shader variants.
/// Compatible settings are left byte-for-byte unchanged.
pub fn apply(data: &Path) -> Result<Report> {
    evaluate(data, true)
}

/// Check the installed preset against the SDK and the actual Metal kernels.
/// A conversion which still needs an edit is never valid on readback.
pub fn verify(data: &Path) -> Result<Report> {
    evaluate(data, false)
}

fn evaluate(data: &Path, allow_edits: bool) -> Result<Report> {
    let data = data.canonicalize()?;
    let api = Contract::read(&data).context("reading GPU Instancer SDK")?;
    let tpk = Schemas::embedded();
    let resources = settings::resources(&data)?;
    let (file, id) = resources
        .get(&api.settings_path)
        .context("missing or ambiguous GPU Instancer settings")?;
    let groups = api.groups(&data, &resources, &tpk)?;
    let path = file_path(&data, file)?;
    let record = Record::read(&data, &path, *id, &tpk)?;
    let planned = api.plan(record.value, &groups)?;
    let compatible = api.plan(planned, &groups)? == planned;
    ensure!(compatible, "GPU Instancer dispatch preset is unstable");
    let changed = record.value != planned;
    if changed {
        ensure!(
            allow_edits,
            "installed GPU Instancer dispatch preset does not match Metal kernels"
        );
        record.write(&path, *id, planned)?;
    }
    let effective = api.effective(planned);
    let Divisors { threads, side } = api.divisors[&effective.preset];
    let stock = api.divisors[&api.metal.preset];
    let stock_metal_mismatches = groups
        .iter()
        .filter(|(shape, _)| !stock.accepts(**shape))
        .map(|(_, count)| *count)
        .sum();
    Ok(Report {
        file: file.clone(),
        settings_id: *id,
        custom: planned.custom != 0,
        matrix_mode: effective.matrix,
        platform: api.metal.platform,
        metal_threads: threads,
        side,
        compatible,
        groups: groups
            .into_iter()
            .map(|([x, y, z], count)| (format!("{x}x{y}x{z}"), count))
            .collect(),
        stock_metal_mismatches,
        changed,
        sha256: Digest::read(File::open(path)?)?,
    })
}
