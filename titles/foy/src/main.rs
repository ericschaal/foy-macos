//! Survival Fountain of Youth adapter for the Unity macOS packager.
mod clean;
mod convert;
mod gpu;
mod hangs;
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
    process::{Command, ExitCode, Stdio},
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
    /// Directory holding the game and its sidecars (default: out).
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
    /// Start Unity directly or show the optional launcher.
    Play {
        #[command(flatten)]
        dest: Destination,
        /// Open the settings panel before playing.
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
    /// Run the Rust source checks and native fixtures without a game or Steam.
    Test,
    /// Summarize a local hang report without exposing paths or addresses.
    Hangs {
        /// Defaults to the latest report in ~/Library/Logs/FOY.
        report: Option<PathBuf>,
    },
    /// Preview obsolete diagnostic copies in this checkout's .build folder.
    Clean {
        /// Actually remove eligible files. The default is a dry run.
        #[arg(long)]
        apply: bool,
        /// Include completed raw test frames and shadow planes.
        #[arg(long)]
        captures: bool,
    },
}

fn source_kit(explicit: Option<PathBuf>) -> Result<PathBuf> {
    let path = match explicit {
        Some(path) => path,
        None => {
            let exe = env::current_exe()?;
            exe.ancestors()
                .find(|p| p.join(source::ADAPTER).join("profile.json").is_file())
                .context("set FOY_ROOT to the source kit root")?
                .to_owned()
        }
    };
    ensure!(!path.is_symlink(), "linked source kit root");
    let root = path.canonicalize()?;
    ensure!(
        root.join(source::ADAPTER).join("Cargo.toml").is_file(),
        "set FOY_ROOT to the source kit root"
    );
    Ok(root)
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
        "steam_build":source::BUILD, "ready":true});
    for tool in ["git", "cmake", "cargo", "rustc"] {
        let version = output(Command::new(tool).arg("--version"))?;
        report[tool] = json!(version.lines().next().context("missing tool version")?);
    }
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
        Action::Hangs { report } => hangs::summarize(&root, report.as_deref()),
        Action::Clean { apply, captures } => {
            let build = root.join(".build");
            let _guard = build
                .try_exists()?
                .then(|| publish::locked(&build))
                .transpose()?;
            if apply {
                publish::ensure_idle()?;
            }
            clean::clean(&root, apply, captures)
        }
        Action::Test => {
            let mut tests = Command::new("make");
            tests
                .current_dir(&root)
                .arg("test")
                .stdout(Stdio::from(std::io::stderr()));
            if cli.offline {
                tests.env("CARGO_NET_OFFLINE", "true");
            }
            ensure!(tests.status()?.success(), "source checks failed");
            Ok(json!({"source_tests":"passed"}))
        }
        Action::Runtime => {
            let cache = unity_packager::resolve_output(&cache)?;
            let exe = format!("{}.exe", source::PRODUCT);
            ensure!(
                !cache.starts_with(root.join("game"))
                    && !cache.ancestors().any(|dir| dir.join(&exe).is_file()),
                "runtime cache must stay outside the Windows installation"
            );
            let player = player::runtime(&cache, cli.offline)?;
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
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) if error.use_stderr() && env::args_os().any(|arg| arg == "--json") => {
            println!("{}", json!({"ok":false, "error":error.to_string()}));
            return ExitCode::from(2);
        }
        Err(error) => error.exit(),
    };
    let json = cli.json;
    let hang = matches!(cli.action, Action::Hangs { .. });
    match run(cli) {
        Ok(mut report) => {
            if json {
                report["ok"] = json!(true);
                println!("{report}");
            } else if hang {
                println!("{}", hangs::describe(&report));
            } else {
                println!("{report:#}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            if json {
                println!("{}", json!({"ok":false, "error":format!("{error:#}")}));
            } else {
                eprintln!("foy: {error:#}");
            }
            ExitCode::FAILURE
        }
    }
}
