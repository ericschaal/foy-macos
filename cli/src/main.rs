//! Profile-driven Unity conversion for Apple silicon.
mod convert;
mod gpu;
mod hangs;
mod profile;
mod publish;
mod roofs;
mod saw_rack;
mod verify;
mod workflow;

use std::{
    env,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
use profile::Profile;
use serde_json::{Value, json};
use unity_packager::output;
use unity_port_runtime::options;

#[derive(Parser)]
#[command(
    name = "unity-port",
    version,
    about = "Convert a profiled Unity Mono player for Apple silicon"
)]
struct Cli {
    /// Trusted title profile (TOML). Inventory paths are relative to this file.
    #[arg(long, env = "UNITY_PORT_PROFILE", required = env::var_os("UNITY_PORT_PROFILE").is_none())]
    profile: PathBuf,
    /// Path to the source kit that contains the compiler and native adapters.
    #[arg(long, global = true, env = "UNITY_PORT_ROOT", hide = true)]
    root: Option<PathBuf>,
    /// Machine-readable result on stdout, progress on stderr.
    #[arg(long, global = true)]
    json: bool,
    /// Require cached vendor inputs. No network downloads.
    #[arg(long, global = true, env = "UNITY_PORT_OFFLINE", value_parser = clap::builder::BoolishValueParser::new())]
    offline: bool,
    /// Dependency and translation cache (defaults to .build in the source kit).
    #[arg(long, global = true, env = "UNITY_PORT_CACHE")]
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
    #[arg(env = "UNITY_PORT_GAME_DIR")]
    game: Option<PathBuf>,
    #[command(flatten)]
    dest: Destination,
}

#[derive(Subcommand)]
enum Action {
    /// Hash a trusted Windows release for review. Creates a new inventory and prints its checksum.
    Inventory {
        /// Windows install, executable or its _Data directory.
        #[arg(env = "UNITY_PORT_GAME_DIR")]
        game: PathBuf,
    },
    /// Build, sign, verify and install the game without launching it.
    ///
    /// Choose patches, rendering settings and launcher defaults in the title's TOML profile.
    Convert(Input),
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
        #[arg(env = "UNITY_PORT_GAME_DIR")]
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
        /// Defaults to the latest report for this player in ~/Library/Logs.
        report: Option<PathBuf>,
    },
}

fn source_kit(explicit: Option<PathBuf>) -> Result<PathBuf> {
    let path = match explicit {
        Some(path) => path,
        None => {
            let exe = env::current_exe()?;
            exe.ancestors()
                .find(|p| p.join("cli/Cargo.toml").is_file())
                .context("set UNITY_PORT_ROOT to the source kit root")?
                .to_owned()
        }
    };
    ensure!(!path.is_symlink(), "linked source kit root");
    let root = path.canonicalize()?;
    ensure!(
        root.join("cli/Cargo.toml").is_file(),
        "set UNITY_PORT_ROOT to the source kit root"
    );
    Ok(root)
}

fn doctor(root: &Path, profile: &Profile, game: Option<PathBuf>, full: bool) -> Result<Value> {
    ensure!(
        cfg!(all(target_os = "macos", target_arch = "aarch64")),
        "use an Apple silicon Mac"
    );
    let sdk = output(Command::new("xcrun").args(["--sdk", "macosx", "--show-sdk-path"]))?;
    let mut report = json!({"architecture":"arm64", "sdk":sdk.trim(),
        "product":profile.product, "unity":profile.unity, "build":profile.build, "ready":true});
    if profile.steam_id.is_some() {
        report["steam_build"] = json!(profile.build);
    }
    if !profile.packages.is_empty() {
        let dotnet = output(Command::new("dotnet").arg("--list-runtimes"))?;
        ensure!(
            dotnet.contains("Microsoft.NETCore.App "),
            "install the arm64 .NET runtime"
        );
        report["dotnet"] = json!(dotnet.trim());
    }
    for tool in ["git", "cmake", "cargo", "rustc"] {
        let version = output(Command::new(tool).arg("--version"))?;
        report[tool] = json!(version.lines().next().context("missing tool version")?);
    }
    let input = game.unwrap_or_else(|| root.join("game"));
    if input.exists() || full || input != root.join("game") {
        let windows = profile.inspect(&input, full)?;
        report["windows"] = json!(windows.summary);
    }
    Ok(report)
}

fn run(cli: Cli) -> Result<Value> {
    let root = source_kit(cli.root)?;
    let profile = match cli.action {
        Action::Inventory { .. } => Profile::draft(&cli.profile)?,
        _ => Profile::load(&cli.profile)?,
    };
    let cache = cli.cache.unwrap_or_else(|| root.join(".build"));
    match cli.action {
        Action::Inventory { game } => workflow::inventory(&profile, &game),
        Action::Doctor { game, full } => doctor(&root, &profile, game, full),
        Action::Hangs { report } => {
            ensure!(profile.runtime, "this title has no hang reporter");
            hangs::summarize(&root, report.as_deref(), &profile, &cache)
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
            let exe = format!("{}.exe", profile.product);
            ensure!(
                !cache.starts_with(root.join("game"))
                    && !cache.ancestors().any(|dir| dir.join(&exe).is_file()),
                "runtime cache must stay outside the Windows installation"
            );
            let player = profile::RUNTIME.provision(&cache, cli.offline)?;
            Ok(json!({"runtime":player.path(), "unity":player.version}))
        }
        Action::Convert(input) => workflow::convert(&root, &profile, input, &cache, cli.offline),
        Action::Verify { input, gpu } => workflow::verify(&root, &profile, input, gpu),
        Action::Fixes { dest, overrides } => {
            workflow::fixes(&dest.path(&root), &profile, overrides)
        }
        Action::Play {
            dest,
            launcher,
            prepare_shaders,
        } => workflow::play(&dest.path(&root), &profile, launcher, prepare_shaders),
        Action::Rollback(dest) => {
            let output = dest.path(&root);
            publish::rollback(&output, &profile)?;
            Ok(json!({"rolled_back":output}))
        }
        Action::Recover(dest) => {
            let output = dest.path(&root);
            publish::recover(&output, &profile)?;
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
                eprintln!("unity-port: {error:#}");
            }
            ExitCode::FAILURE
        }
    }
}

#[test]
fn convert_only_needs_input_and_output_paths() -> Result<()> {
    use clap::CommandFactory;
    let cli = Cli::command();
    let convert = cli.find_subcommand("convert").context("convert")?;
    let args: Vec<_> = convert
        .get_arguments()
        .map(|arg| arg.get_id().as_str())
        .collect();
    assert_eq!(args, ["game", "output"]);
    Ok(())
}
