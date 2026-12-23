//! Keep source and reflection from one translation together. Drain native
//! diagnostics without blocking on pipe capacity.
use anyhow::{Context, Result, bail, ensure};
use hlslcc::Resource;
use std::{
    fs::File,
    io::{Read, Seek, Write},
    path::Path,
    process::Command,
    time::Duration,
};
use tempfile::{TempDir, tempfile_in};
use unity_shader_plan::{
    GRAPHICS_FLAGS, GraphicsReflection, Job, Product, Reflection, Relocation, Stage,
};

use crate::tools::{self, Toolchain};

const MAX_RESULT: u64 = 32 * 1024 * 1024;
const BUDGET: Duration = Duration::from_secs(60);

fn run(mut command: Command, work: &Path) -> Result<Vec<u8>> {
    let mut output = tempfile_in(work)?;
    let mut errors = tempfile_in(work)?;
    command
        .stdout(output.try_clone()?)
        .stderr(errors.try_clone()?);
    let status = tools::run(&mut command, BUDGET)?;
    if !status.success() {
        errors.rewind()?;
        let mut detail = Vec::new();
        errors.take(4096).read_to_end(&mut detail)?;
        bail!(
            "translator exited with {status}: {}",
            String::from_utf8_lossy(&detail).trim()
        );
    }
    output.rewind()?;
    ensure!(
        output.metadata()?.len() <= MAX_RESULT,
        "oversized compiler output"
    );
    let mut bytes = Vec::new();
    output.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn decode(bytes: &[u8], stage: Stage) -> Result<Product> {
    let mut lines = bytes.splitn(2, |&b| b == b'\n');
    let header = lines.next().context("missing shader reflection")?;
    let source = lines.next().context("missing shader program")?;
    ensure!(!source.is_empty(), "empty shader program");
    let reflection = match stage {
        Stage::Compute => {
            Reflection::Compute(serde_json::from_slice(header).context("compute reflection")?)
        }
        Stage::Vertex | Stage::Fragment => {
            Reflection::Graphics(serde_json::from_slice(header).context("graphics reflection")?)
        }
    };
    Ok(Product {
        msl: std::str::from_utf8(source)?.to_owned(),
        reflection,
    })
}

fn rust_graphics(job: &Job, code: &[u8]) -> Result<Option<Product>> {
    let layout = hlslcc::UnityLayout {
        moves: job
            .moves
            .iter()
            .map(|m| ((m.0.into(), m.1.into(), m.2), m.3.into()))
            .collect(),
        samplers: job.samplers.iter().map(|s| (s.0.into(), s.1)).collect(),
        instances: job
            .instances
            .iter()
            .map(|a| (a.0.into(), (a.1.into(), a.2.into())))
            .collect(),
    };
    ensure!(
        layout.moves.len() == job.moves.len()
            && layout.samplers.len() == job.samplers.len()
            && layout.instances.len() == job.instances.len(),
        "duplicate Unity graphics layout entries"
    );
    let Some(shader) = hlslcc::translate_unity_graphics(code, layout)? else {
        return Ok(None);
    };
    ensure!(
        matches!(
            (job.stage, shader.stage),
            (Stage::Vertex, hlslcc::Stage::Vertex) | (Stage::Fragment, hlslcc::Stage::Fragment)
        ),
        "graphics stage disagrees with bytecode"
    );
    let mut bindings = Vec::new();
    for (resource, slot) in shader.bindings.typed() {
        let (kind, reg) = match resource {
            Resource::Texture(i) => (0, i),
            Resource::Constant(i) => (1, i),
            Resource::Buffer(i) => (2, i),
            Resource::WritableBuffer(i) | Resource::WritableTexture(i) => (3, i),
            Resource::Sampler(i) => (4, i),
            Resource::Counter(_) | Resource::ViewSizes => {
                bail!("unexpected graphics binding {resource}")
            }
        };
        bindings.push((kind, reg.try_into()?, slot.try_into()?));
    }
    bindings.sort_unstable();
    Ok(Some(Product {
        msl: shader.msl,
        reflection: Reflection::Graphics(GraphicsReflection {
            bindings,
            point_size: shader.point_size,
        }),
    }))
}

pub(crate) fn prepared(
    source: &crate::planning::Prepared,
    work: &Path,
    job: &Job,
) -> Result<Product> {
    let code = source.code.get(job.bytecode)?;
    if source.tools.backend.uses_rust() {
        let product = if job.stage == Stage::Compute {
            let layout = source.code.compute_layout(job.bytecode)?;
            hlslcc::translate_unity_compute(code, layout.inline.clone())?
                .map(|s| {
                    ensure!(
                        s.metal_threads.is_none() && s.atomic_textures.is_empty(),
                        "unsupported Unity dispatch or texture requirements"
                    );
                    layout.bind(s.msl, s.bindings.typed().collect(), &s.constants)
                })
                .transpose()?
        } else {
            rust_graphics(job, code)?
        };
        if let Some(product) = product {
            return Ok(product);
        }
        ensure!(
            source.tools.backend == crate::Backend::Hybrid,
            "unsupported Rust shader layout"
        );
    }
    translate(&source.tools, work, job, code)
}

pub fn translate(tool: &Toolchain, work: &Path, job: &Job, code: &[u8]) -> Result<Product> {
    let mut command = Command::new(tool.worker()?);
    let folder = TempDir::new_in(work)?;
    let input = folder.path().join("input.dxbc");
    File::create_new(&input)?.write_all(code)?;
    match job.stage {
        Stage::Compute => {
            command.arg("compute").arg(input);
        }
        Stage::Fragment | Stage::Vertex => {
            command.arg("graphics").arg(input).arg(GRAPHICS_FLAGS);
            for Relocation(cb, register, lane, target) in &job.moves {
                command.arg(format!("{cb}:{register}:{lane}:{target}"));
            }
        }
    }
    decode(&run(command, folder.path())?, job.stage)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_a_complete_record_of_the_requested_kind() -> Result<()> {
        let graphics = b"{\"bindings\":[],\"point_size\":false}\nvoid xlatMtlMain() {}";
        let compute = b"[]\nkernel void computeMain() {}\n";
        for stage in [Stage::Fragment, Stage::Vertex] {
            assert!(decode(compute, stage).is_err());
            assert!(decode(b"{}\nvoid xlatMtlMain() {}", stage).is_err());
            assert_eq!(decode(graphics, stage)?.msl, "void xlatMtlMain() {}");
        }
        assert!(decode(graphics, Stage::Compute).is_err());
        assert!(decode(b"[]", Stage::Compute).is_err());
        assert!(decode(b"[]\n", Stage::Compute).is_err());
        assert!(decode(b"[]\n\xff", Stage::Compute).is_err());
        assert_eq!(
            decode(compute, Stage::Compute)?.msl,
            "kernel void computeMain() {}\n"
        );
        Ok(())
    }
}
