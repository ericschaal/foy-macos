//! Survival Fountain of Youth adapter for the Unity macOS packager.
mod launcher;
mod options;
mod packages;
mod player;
mod source;

use std::{
    env,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use unity_packager::output;

#[derive(Parser)]
#[command(
    name = "foy",
    version,
    about = "Convert Survival Fountain of Youth for Apple silicon"
)]
struct Cli {
    /// Path to the source kit that contains the compiler and native adapters.
    #[arg(long, global = true, env = "FOY_ROOT", hide = true)]
    root: Option<PathBuf>,
    /// Machine-readable result on stdout, progress on stderr.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Inspect tools and optionally check a Windows installation.
    Doctor {
        #[arg(env = "FOY_GAME_DIR")]
        game: Option<PathBuf>,
        /// Hash every Windows input instead of checking only names and sizes.
        #[arg(long)]
        full: bool,
    },
    /// Fetch or verify the pinned Unity player and Roslyn compiler.
    Runtime {
        /// Use only locally cached originals.
        #[arg(long)]
        offline: bool,
        #[arg(long, env = "FOY_CACHE")]
        cache: Option<PathBuf>,
    },
}

fn source_kit(explicit: Option<PathBuf>) -> Result<PathBuf> {
    let path = match explicit {
        Some(path) => path,
        None => {
            let exe = env::current_exe()?;
            exe.ancestors()
                .find(|p| p.join("compiler/profiles/foy.json").is_file())
                .context("set FOY_ROOT to the source kit root")?
                .to_owned()
        }
    };
    Ok(path.canonicalize()?)
}

fn doctor(root: &Path, game: Option<PathBuf>, full: bool) -> Result<Value> {
    ensure!(
        cfg!(all(target_os = "macos", target_arch = "aarch64")),
        "use an Apple silicon Mac"
    );
    let sdk = output(Command::new("xcrun").args(["--sdk", "macosx", "--show-sdk-path"]))?;
    let dotnet = output(Command::new("dotnet").arg("--list-runtimes"))?;
    ensure!(
        dotnet.contains("Microsoft.NETCore.App "),
        "install the arm64 .NET runtime"
    );
    let mut report = json!({"architecture":"arm64", "sdk":sdk.trim(), "dotnet":dotnet.trim(),
        "steam_build":source::BUILD});
    let input = game.unwrap_or_else(|| root.join("game"));
    if input.exists() || full || input != root.join("game") {
        let windows = source::inspect(&input, full)?;
        report["windows"] = json!(windows.summary);
    }
    Ok(report)
}

fn run(cli: Cli) -> Result<Value> {
    let root = source_kit(cli.root)?;
    match cli.action {
        Action::Doctor { game, full } => doctor(&root, game, full),
        Action::Runtime { offline, cache } => {
            let cache = cache.unwrap_or_else(|| root.join(".build"));
            std::fs::create_dir_all(&cache)?;
            let player = player::runtime(&cache.canonicalize()?, offline)?;
            Ok(json!({"runtime":player.path(), "unity":player.version}))
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json = cli.json;
    match run(cli) {
        Ok(report) => {
            if json {
                println!("{report}");
            } else {
                println!("{report:#}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            if json {
                println!("{}", json!({"error":format!("{error:#}")}));
            } else {
                eprintln!("foy: {error:#}");
            }
            ExitCode::FAILURE
        }
    }
}
