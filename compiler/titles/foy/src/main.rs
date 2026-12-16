//! Survival Fountain of Youth adapter for the Unity macOS packager.
mod convert;
mod launcher;
mod options;
mod packages;
mod player;
mod publish;
mod source;
mod verify;
mod workflow;

use std::{
    env,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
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
    /// Require cached vendor inputs. No network downloads.
    #[arg(long, global = true, env = "FOY_OFFLINE", value_parser = clap::builder::BoolishValueParser::new())]
    offline: bool,
    /// Dependency and translation cache (defaults to .build in the source kit).
    #[arg(long, global = true, env = "FOY_CACHE")]
    cache: Option<PathBuf>,
    #[command(subcommand)]
    action: Action,
}

#[derive(Args, Default)]
struct Destination {
    /// Directory holding the game, launcher and sidecars (default: out).
    #[arg(long, short)]
    output: Option<PathBuf>,
}

impl Destination {
    fn path(self, root: &Path) -> PathBuf {
        self.output.unwrap_or_else(|| root.join("out"))
    }
}

#[derive(Args)]
struct Input {
    /// Windows game folder, executable or its _Data directory.
    #[arg(env = "FOY_GAME_DIR")]
    game: Option<PathBuf>,
    #[command(flatten)]
    dest: Destination,
}

#[derive(Subcommand)]
enum Action {
    /// Build, sign, verify and install a native Mac game without launching it.
    Convert {
        #[command(flatten)]
        input: Input,
        #[command(flatten)]
        options: workflow::Conversion,
    },
    /// Compare a signed game with the Windows build and its shader evidence.
    Verify {
        #[command(flatten)]
        input: Input,
        /// Compile Metal stages and link render pipelines on this GPU.
        #[arg(long)]
        gpu: bool,
    },
    /// Show or change persistent settings for the next launch.
    Fixes {
        #[command(flatten)]
        dest: Destination,
        #[command(flatten)]
        overrides: options::Overrides,
    },
    /// Open the converted player or its optional launcher.
    Play {
        #[command(flatten)]
        dest: Destination,
        #[arg(long, conflicts_with = "prepare_shaders")]
        launcher: bool,
        /// Force a full shader preparation pass on this launch.
        #[arg(long)]
        prepare_shaders: bool,
    },
    /// Exchange the current and previous installations, including preferences.
    Rollback(Destination),
    /// Restore the previous installation after an interrupted update.
    Recover(Destination),
    /// Inspect tools and optionally check a Windows installation.
    Doctor {
        #[arg(env = "FOY_GAME_DIR")]
        game: Option<PathBuf>,
        /// Hash every Windows input instead of checking only names and sizes.
        #[arg(long)]
        full: bool,
    },
    /// Fetch or verify the pinned Unity player and Roslyn compiler.
    Runtime,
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
    let cache = cli.cache.unwrap_or_else(|| root.join(".build"));
    match cli.action {
        Action::Doctor { game, full } => doctor(&root, game, full),
        Action::Runtime => {
            std::fs::create_dir_all(&cache)?;
            let player = player::runtime(&cache.canonicalize()?, cli.offline)?;
            Ok(json!({"runtime":player.path(), "unity":player.version}))
        }
        Action::Convert { input, options } => {
            workflow::convert(&root, input, &cache, cli.offline, options)
        }
        Action::Verify { input, gpu } => workflow::verify(&root, input, gpu),
        Action::Fixes { dest, overrides } => workflow::fixes(&dest.path(&root), overrides),
        Action::Play {
            dest,
            launcher,
            prepare_shaders,
        } => workflow::play(&dest.path(&root), launcher, prepare_shaders),
        Action::Rollback(dest) => {
            let output = dest.path(&root);
            publish::rollback(&output)?;
            Ok(json!({"rolled_back":output}))
        }
        Action::Recover(dest) => {
            let output = dest.path(&root);
            publish::recover(&output)?;
            Ok(json!({"recovered":output}))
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
