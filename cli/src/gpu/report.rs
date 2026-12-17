//! Match each native probe's results to the exact packaged kernel inventory.
//! A successful process exit by itself cannot establish complete coverage.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use unity_serialized::audit::{Kernel, Programs};

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Device {
    device: String,
    msl: String,
    physical_m1: bool,
    apple7_or_later: bool,
    bc_compression: bool,
    unified_memory: bool,
    system_memory_bytes: u64,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Limits {
    buffer_slot_span: u32,
    texture_slot_span: u32,
    sampler_slot_span_including_inline: u32,
    threads_per_group: u32,
    static_threadgroup_bytes: u32,
}

impl Limits {
    fn include(&mut self, other: Self) {
        self.buffer_slot_span = self.buffer_slot_span.max(other.buffer_slot_span);
        self.texture_slot_span = self.texture_slot_span.max(other.texture_slot_span);
        self.sampler_slot_span_including_inline = self
            .sampler_slot_span_including_inline
            .max(other.sampler_slot_span_including_inline);
        self.threads_per_group = self.threads_per_group.max(other.threads_per_group);
        self.static_threadgroup_bytes = self
            .static_threadgroup_bytes
            .max(other.static_threadgroup_bytes);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pipeline {
    asset: String,
    kernel: String,
    id: usize,
    passed: bool,
    requirements: Limits,
    pipeline_max_threads: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Pipelines {
    #[serde(flatten)]
    hardware: Device,
    apple7_ceilings: Limits,
    observed_maxima: Limits,
    total: usize,
    passed: usize,
    pipelines: Vec<Pipeline>,
}

impl Pipelines {
    fn check(&self, kernels: &[Kernel]) -> Result<Value> {
        ensure!(
            self.total == kernels.len()
                && self.passed == self.total
                && self.pipelines.len() == self.total,
            "incomplete Metal pipeline inventory"
        );
        let mut peaks = Limits::default();
        for (index, (kernel, tested)) in kernels.iter().zip(&self.pipelines).enumerate() {
            let threads = kernel.thread_group.into_iter().product::<u32>();
            ensure!(
                tested.passed
                    && tested.id == index
                    && tested.asset == kernel.asset
                    && tested.kernel == kernel.kernel
                    && tested.requirements.threads_per_group == threads
                    && threads <= tested.pipeline_max_threads,
                "unexpected compute result at {index} for {} {}",
                kernel.asset,
                kernel.kernel
            );
            peaks.include(tested.requirements);
        }
        let mut ceiling = self.apple7_ceilings;
        ceiling.include(peaks);
        ensure!(
            ceiling == self.apple7_ceilings && peaks == self.observed_maxima,
            "inconsistent Apple7 resource limits"
        );
        Ok(json!({"passed":self.passed,"observedMaxima":peaks}))
    }
}

#[derive(Deserialize)]
pub(super) struct Cases<T> {
    device: String,
    msl: String,
    passed: Vec<T>,
    tolerance: Option<f64>,
}

impl<T> Cases<T> {
    fn check(&self, gpu: &Device, count: usize) -> Result<()> {
        ensure!(
            self.device == gpu.device && self.msl == gpu.msl,
            "Metal probe device or language changed"
        );
        ensure!(
            self.passed.len() == count,
            "expected {count} test cases, saw {}",
            self.passed.len()
        );
        Ok(())
    }
}

#[derive(Deserialize)]
pub(super) struct Dispatch {
    kernel: String,
    threads: [u32; 3],
    groups: [u32; 3],
    extent: [u32; 3],
}

impl Cases<Dispatch> {
    fn threads(&self, gpu: &Device, kernels: &[Kernel]) -> Result<u32> {
        // Match the native probe's three non-aligned workloads. Kernel names
        // and workgroup sizes are obtained from the game, never prescribed.
        let extents = [[1031, 1, 1], [29, 17, 1], [21, 1, 21]];
        self.check(gpu, extents.len())?;
        for (row, extent) in self.passed.iter().zip(extents) {
            ensure!(
                row.extent == extent
                    && kernels
                        .iter()
                        .any(|k| k.kernel == row.kernel && k.thread_group == row.threads),
                "wrong dispatch kernel or extent"
            );
            for ((items, threads), groups) in extent.into_iter().zip(row.threads).zip(row.groups) {
                ensure!(
                    threads > 0 && items.div_ceil(threads) == groups,
                    "incorrect GPU Instancer dispatch groups"
                );
            }
        }
        Ok(self.passed[0].threads[0])
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Measurement<T> {
    #[serde(flatten)]
    case: T,
    vectors: u64,
    max_abs_error: f64,
}

#[derive(Deserialize)]
pub(super) struct Query {
    case: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Transform {
    size: u32,
    cascades: u32,
    static_threadgroup_bytes: u32,
}

impl<T> Cases<Measurement<T>> {
    fn compare(
        &self,
        gpu: &Device,
        count: usize,
        tolerance: f64,
        expected: impl Fn(usize, &T) -> Result<u64>,
    ) -> Result<Value> {
        self.check(gpu, count)?;
        ensure!(
            self.tolerance == Some(tolerance),
            "unexpected numerical tolerance"
        );
        let mut vectors = 0;
        let mut maximum = 0f64;
        for (i, row) in self.passed.iter().enumerate() {
            ensure!(
                row.vectors == expected(i, &row.case)?
                    && (0.0..=tolerance).contains(&row.max_abs_error),
                "case {i} has incomplete vectors or excessive numerical error"
            );
            vectors += row.vectors;
            maximum = maximum.max(row.max_abs_error);
        }
        Ok(json!({"vectors":vectors,"maxAbsError":maximum}))
    }
}

#[derive(Deserialize)]
pub(super) struct Reports {
    pub pipelines: Pipelines,
    pub engine: Pipelines,
    pub dispatch: Option<Cases<Dispatch>>,
    pub crest: Option<Cases<Measurement<Query>>>,
    pub fft: Option<Cases<Measurement<Transform>>>,
}

impl Reports {
    pub fn validate(&self, programs: &Programs, gpu_instancer: bool, crest: bool) -> Result<Value> {
        ensure!(!programs.engine.is_empty(), "missing Unity compute kernels");
        ensure!(
            !programs.game.is_empty() || !(gpu_instancer || crest),
            "selected middleware requires game compute kernels"
        );
        ensure!(
            self.dispatch.is_some() == gpu_instancer
                && self.crest.is_some() == crest
                && self.fft.is_some() == crest,
            "GPU reports do not match the selected middleware"
        );
        let gpu = &self.pipelines.hardware;
        ensure!(
            !gpu.device.is_empty() && gpu.msl == "2.3" && gpu.apple7_or_later && gpu.bc_compression,
            "expected Apple GPU family 7 or later with BC texture support and MSL 2.3"
        );
        ensure!(
            *gpu == self.engine.hardware,
            "device changed between game and Unity checks"
        );
        let mut summary = serde_json::to_value(gpu)?;
        summary["pipelines"] = self.pipelines.check(&programs.game)?;
        summary["engine"] = self.engine.check(&programs.engine)?;
        if let Some(dispatch) = &self.dispatch {
            summary["metalThreads"] = json!(dispatch.threads(gpu, &programs.game)?);
            summary["dispatchTests"] = json!(dispatch.passed.len());
        }

        if let (Some(crest), Some(fft)) = (&self.crest, &self.fft) {
            let patterns = ["flat", "constant", "layered", "sloped"];
            summary["crest"] = crest.compare(gpu, patterns.len(), 0.002, |i, query| {
                ensure!(query.case == patterns[i], "unexpected Crest case");
                Ok(64)
            })?;
            summary["fft"] = fft.compare(gpu, 7, 0.001, |i, fft| {
                let size = 8u32 << i;
                ensure!(
                    fft.size == size
                        && fft.cascades == 16
                        && fft.static_threadgroup_bytes
                            <= self.pipelines.apple7_ceilings.static_threadgroup_bytes,
                    "unexpected FFT workload for {size}"
                );
                Ok(u64::from(size * size * fft.cascades))
            })?;
        }
        Ok(summary)
    }
}
