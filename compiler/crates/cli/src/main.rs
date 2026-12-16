use std::{path::PathBuf, process::ExitCode};

use anyhow::Result;
use clap::{Parser, Subcommand};

mod paths;

#[derive(Debug, Parser)]
#[command(version, about = "Compile Unity Mono shader assets for Apple silicon")]
struct Cli {
    #[command(subcommand)]
    command: Action,
}

#[derive(Debug, Subcommand)]
enum Action {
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
