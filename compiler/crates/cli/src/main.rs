use std::{path::PathBuf, process::ExitCode};

use anyhow::Result;
use clap::{Parser, Subcommand};

mod bundle;
mod cache;
mod driver;
mod paths;
mod planning;
mod tools;
mod translation;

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
        #[command(flatten)]
        options: driver::Compilation,
        /// A new output directory outside the Windows installation.
        #[arg(short, long)]
        output: PathBuf,
        /// Optional JSON profile for the consuming player.
        #[arg(long)]
        profile: Option<PathBuf>,
    },
    /// Verify a packed overlay and optionally compare its sources to a Mac build.
    Verify {
        pack: PathBuf,
        #[arg(long)]
        against: Option<PathBuf>,
    },
    /// Translate all shaders and optionally compare their sources to a Mac build.
    Compile {
        #[command(flatten)]
        options: driver::Compilation,
        /// A known-good Mac app or unpacked Metal asset folder.
        #[arg(long)]
        against: Option<PathBuf>,
    },
    /// Resolve render passes, bindings and cache identities without translating.
    Plan {
        #[command(flatten)]
        input: planning::Source,
        /// Emit the complete plan, including every placement and job digest.
        #[arg(long)]
        full: bool,
    },
    /// Compare all compiled sources in two Mac apps or two unpacked data folders.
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
            options,
            output,
            profile,
        } => bundle::build(&options, &output, profile.as_deref())?,
        Action::Verify { pack, against } => bundle::verify(&pack, against.as_deref())?,
        Action::Compile { options, against } => {
            let prepared = planning::Prepared::read(&options.input)?;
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
        Action::Plan { input, full } => {
            let prepared = planning::Prepared::read(&input)?;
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
            use unity_shader_plan::{Digest, compare};
            let programs = unity_serialized::readback(&paths::metal(&reference)?)?;
            let other = unity_serialized::readback(&paths::metal(&candidate)?)?;
            let digest = Digest::of_record(&programs)?;
            compare(&programs, &other)?;
            let total: usize = other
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
