use std::{path::PathBuf, process::ExitCode};

use anyhow::Result;
use clap::{Parser, Subcommand};

use unity_mac::{Backend, bundle, driver, gpu, paths, planning};

#[derive(Debug, Parser)]
#[command(version, about = "Compile Unity Mono shader assets for Apple silicon")]
struct Cli {
    #[command(subcommand)]
    command: Action,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// Build and read back a new Metal asset overlay. Does not launch Unity.
    Build {
        #[arg(long, value_enum, default_value = "cpp")]
        backend: Backend,
        #[command(flatten)]
        options: driver::Compilation,
        /// A new output directory outside the Windows installation.
        #[arg(short, long)]
        output: PathBuf,
        /// Optional JSON profile for the consuming player.
        #[arg(long)]
        profile: Option<PathBuf>,
    },
    /// Verify asset integrity, shader placements and optional reference or GPU checks.
    Verify {
        pack: PathBuf,
        /// Reconstruct the translation plan from the original Windows installation.
        #[arg(long)]
        source: Option<PathBuf>,
        /// Compare the shader metadata, bindings and programs to an app or folder.
        #[arg(long)]
        against: Option<PathBuf>,
        /// Compile Metal stages, create compute pipelines and link render interfaces.
        #[arg(long)]
        gpu: bool,
        /// Directory containing the native Metal checker.
        #[arg(long, requires = "gpu")]
        tools: Option<PathBuf>,
    },
    /// Translate all shaders and optionally compare their sources to a Mac build.
    Compile {
        #[arg(long, value_enum, default_value = "cpp")]
        backend: Backend,
        #[command(flatten)]
        options: driver::Compilation,
        /// A known-good Mac app or unpacked Metal asset folder.
        #[arg(long)]
        against: Option<PathBuf>,
    },
    /// Resolve render passes, bindings and cache identities without translating.
    Plan {
        #[arg(long, value_enum, default_value = "cpp")]
        backend: Backend,
        #[command(flatten)]
        input: planning::Source,
        /// Emit the complete plan, including every placement and job digest.
        #[arg(long)]
        full: bool,
    },
    /// Compare shader programs and metadata in two Mac apps or asset folders.
    Compare {
        reference: PathBuf,
        candidate: PathBuf,
    },
    /// Identify the Windows build and check loose shader schemas.
    Inspect {
        /// Windows installation, executable or its _Data folder.
        source: PathBuf,
        /// Deserialize and reserialize each object without writing anything.
        #[arg(long)]
        round_trip: bool,
    },
}

fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Action::Build {
            backend,
            options,
            output,
            profile,
        } => {
            let report =
                bundle::build_with_backend(&options, &output, profile.as_deref(), backend)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Action::Verify {
            pack,
            source,
            against,
            gpu,
            tools,
        } => {
            let check = gpu.then(|| gpu::Check::new(tools.as_deref())).transpose()?;
            let report = bundle::verify(&pack, source.as_deref(), against.as_deref(), check)?;
            println!("{report}");
        }
        Action::Compile {
            backend,
            options,
            against,
        } => {
            let prepared = planning::Prepared::using(&options.input, backend)?;
            let compiled = options.compile(&prepared)?;
            if let Some(other) = &against {
                compiled
                    .evidence
                    .verify(&unity_serialized::readback(&paths::metal(other)?)?)?;
            }
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                   "summary":prepared.summary()?, "programs":compiled.programs.len(),
                   "cache_hits":compiled.hits, "compared":against.is_some()
                }))?
            );
        }
        Action::Plan {
            backend,
            input,
            full,
        } => {
            let prepared = planning::Prepared::using(&input, backend)?;
            if full {
                serde_json::to_writer(std::io::stdout().lock(), &prepared.plan)?;
                println!();
            } else {
                println!("{}", serde_json::to_string_pretty(&prepared.summary()?)?);
            }
        }
        Action::Compare {
            reference,
            candidate,
        } => {
            let snapshot =
                |path| unity_serialized::snapshot(&paths::metal(path)?, None, |_, _, _| Ok(()));
            let expected = snapshot(&reference)?;
            let actual = snapshot(&candidate)?;
            expected.compare(&actual)?;
            let digest = unity_shader_plan::Digest::of_record(&expected.programs)?;
            let total: usize = actual
                .programs
                .values()
                .flat_map(|objects| objects.values())
                .map(Vec::len)
                .sum();
            println!(
                "{}",
                serde_json::json!({"matched":total,"ordered_sources_sha256":digest})
            );
        }
        Action::Inspect { source, round_trip } => {
            let data = paths::windows(&source)?;
            let report = unity_serialized::inspect(&data, round_trip)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            if !report.blockers.is_empty() {
                return Ok(ExitCode::from(2));
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    run(Cli::parse()).unwrap_or_else(|error| {
        eprintln!("unity-mac: {error:#}");
        ExitCode::FAILURE
    })
}
