//! Materialize the pinned shader corpus independently of any Unity installation.
mod bench;
mod cases;
mod compare;
mod index;
mod player;
mod probe;
mod profile;
mod replay;
mod scene;

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use clap::Parser;
use serde::{Deserialize, Serialize};
use unity_packager::{cache_directory, fetch, resolve_output, run};
use unity_shader_plan::Digest;
use walkdir::WalkDir;

#[derive(Parser)]
#[command(
    about = "Fetch, index and verify Unity shader sources",
    args_conflicts_with_subcommands = true
)]
struct Args {
    #[command(subcommand)]
    action: Option<Action>,
    /// Directory for upstream archives and the immutable library.
    #[arg(long, default_value = ".build/shader-library")]
    cache: PathBuf,
    /// Never download missing archives.
    #[arg(long)]
    offline: bool,
    /// Compile the regression stages to DXBC and Metal in a new directory.
    #[arg(long)]
    compile: Option<PathBuf>,
    /// Measure frontend and translation coverage across explicit programs.
    #[arg(long, conflicts_with = "compile")]
    survey: Option<PathBuf>,
    /// Also compile both Rust and bundled C++ worker outputs with the Metal device.
    #[arg(long, requires = "survey")]
    compare: bool,
    /// Also probe one keyword group at a time, including fog and instancing.
    #[arg(long, requires = "survey")]
    variants: bool,
    /// Use the x64 SDK directory containing fxc.exe and d3dcompiler_47.dll under Wine.
    #[arg(long, requires = "survey")]
    fxc: Option<PathBuf>,
    /// Re-run the backends on verified HLSL and DXBC from a saved survey.
    #[arg(long, requires = "survey", conflicts_with = "fxc")]
    replay: Option<PathBuf>,
    /// Time the Rust translator on distinct successful DXBC inputs in a saved run.
    #[arg(long, conflicts_with_all = ["compile", "survey"])]
    bench: Option<PathBuf>,
    /// Survey an installed Unity Data folder offline, including UnityFS .bundle files.
    #[arg(long, conflicts_with_all = ["compile", "survey", "bench"])]
    player: Option<PathBuf>,
    /// Compile distinct Rust outputs and link translated pass pairs on the Metal device.
    #[arg(long, requires = "player")]
    check_metal: bool,
}

#[derive(clap::Subcommand)]
enum Action {
    /// Freeze Fountain of Youth fragment jobs and Rust and C++ outputs for offline replay.
    FreezeIslands {
        /// Local Windows build 27436499 Data directory.
        data: PathBuf,
        /// New private bundle directory.
        output: PathBuf,
    },
    /// Validate and time the current Rust compiler against frozen Metal output.
    Replay {
        bundle: PathBuf,
        /// New directory for raw samples, comparisons and generated Metal.
        output: PathBuf,
        #[arg(long, value_enum, default_value_t = replay::Baseline::Cpp)]
        baseline: replay::Baseline,
        /// Only replay this exact case name.
        #[arg(long)]
        case: Option<String>,
        /// After timing, save and profile a Metal capture of each side of each pair.
        #[arg(long)]
        profile: bool,
    },
    /// Replay a local Metal frame and emit Xcode's timeline and ranked shader costs as JSON.
    Profile {
        /// A .gputrace package. The original is never modified.
        trace: PathBuf,
        /// Read this embedded profile instead of collecting a new one.
        #[arg(long)]
        embedded: Option<u32>,
        /// Resolve graphics functions using a matching converted app, Data directory or shader pack.
        #[arg(long)]
        metal: Option<PathBuf>,
        /// List matching offline cases from this frozen replay bundle.
        #[arg(long)]
        bundle: Option<PathBuf>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Package {
    version: String,
    url: String,
    archive: String,
    sha256: String,
    root: String,
    strip: usize,
    members: Vec<String>,
    license: String,
}

#[derive(Serialize)]
struct Library {
    version: u32,
    packages: BTreeMap<String, Package>,
    files: BTreeMap<String, index::Source>,
}

fn inventory(root: &Path) -> Result<BTreeMap<String, Digest>> {
    let mut files = BTreeMap::new();
    for entry in WalkDir::new(root).follow_root_links(false) {
        let entry = entry?;
        if entry.file_type().is_dir() {
            continue;
        }
        let path = entry.path();
        ensure!(
            entry.file_type().is_file(),
            "expected regular file {}",
            path.display()
        );
        let name = path.strip_prefix(root)?.to_str().context("non-UTF8 path")?;
        files.insert(name.to_owned(), Digest::read(fs::File::open(path)?)?);
    }
    Ok(files)
}

fn build(cache: &Path, offline: bool) -> Result<(PathBuf, Library)> {
    let cache = resolve_output(cache)?;
    cache_directory(&cache)?;
    let temp = tempfile::tempdir_in(&cache)?;
    let root = temp.path();
    let packages: BTreeMap<String, Package> =
        serde_json::from_str(include_str!("../sources.json"))?;
    let mut files = BTreeMap::new();
    for (name, package) in &packages {
        let archive = cache.join("archives").join(&package.archive);
        fetch(&archive, &package.url, &package.sha256, offline)?;
        let dest = root.join(&package.root);
        fs::create_dir_all(&dest)?;
        run(Command::new("/usr/bin/tar")
            .arg("-xf")
            .arg(&archive)
            .arg("-C")
            .arg(&dest)
            .arg("--strip-components")
            .arg(package.strip.to_string())
            .args(&package.members))?;
        let mut members = inventory(&dest)?;
        ensure!(
            members.remove(&package.license).is_some(),
            "missing license for {name}"
        );
        let mut shaders = 0;
        let mut kernels = 0;
        let count = members.len();
        for (relative, hash) in members {
            let path = format!("{}/{relative}", package.root);
            let text = fs::read_to_string(root.join(&path))?;
            let source = index::parse(&text, hash).with_context(|| path.clone())?;
            shaders += usize::from(source.shader.is_some());
            kernels += source.kernels().count();
            ensure!(
                files.insert(path, source).is_none(),
                "overlapping source roots"
            );
        }
        ensure!(
            shaders > 0 && kernels > 0,
            "missing shader or compute sources for {name}"
        );
        println!(
            "{name} {}: {count} files, {shaders} shaders, {kernels} kernel declarations",
            package.version
        );
    }
    index::resolve(&mut files)?;
    let library = Library {
        version: 1,
        packages,
        files,
    };
    let json = serde_json::to_vec_pretty(&library)?;
    fs::write(root.join("index.json"), &json)?;
    let dest = cache.join("library");
    if dest.try_exists()? || dest.is_symlink() {
        ensure!(
            inventory(&dest)? == inventory(root)?,
            "library differs from the pinned sources or index at {}. Use a fresh --cache to preserve local changes",
            dest.display()
        );
    } else {
        fs::rename(root, &dest)?;
    }
    println!(
        "{} files, index SHA-256 {}",
        library.files.len(),
        Digest::of(&json)
    );
    Ok((dest, library))
}

fn main() -> Result<()> {
    let args = Args::parse();
    if let Some(action) = args.action {
        match action {
            Action::FreezeIslands { data, output } => replay::freeze(&data, &output)?,
            Action::Replay {
                bundle,
                output,
                baseline,
                case,
                profile,
            } => {
                replay::run(&bundle, &output, baseline, case.as_deref(), profile)?;
            }
            Action::Profile {
                trace,
                embedded,
                metal,
                bundle,
            } => {
                let trace = profile::Trace::open(&trace)?;
                let report =
                    scene::describe(&trace, embedded, metal.as_deref(), bundle.as_deref())?;
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
        }
        return Ok(());
    }
    if let Some(data) = args.player {
        return player::run(&data, args.check_metal);
    }
    if let Some(dir) = args.bench {
        return bench::run(&dir);
    }
    let (root, library) = build(&args.cache, args.offline)?;
    println!("{}", root.join("index.json").display());
    if let Some(output) = args.compile {
        cases::compile(&root, &library, &output, cases::Mode::Regression)?;
    } else if let Some(output) = args.survey {
        let mode = cases::Mode::Survey {
            compare: args.compare,
            variants: args.variants,
            fxc: args.fxc,
            replay: args.replay,
        };
        cases::compile(&root, &library, &output, mode)?;
    }
    Ok(())
}

#[cfg(test)]
mod gpu;

#[test]
fn rejects_missing_and_corrupt_archives_before_publishing() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cache = dir.path();
    assert!(build(cache, true).is_err());
    let archive = cache.join("archives/builtin-2022.3.7f1.zip");
    fs::create_dir_all(cache.join("archives"))?;
    fs::write(&archive, b"broken")?;
    assert!(build(cache, false).is_err());
    assert_eq!(fs::read(archive)?, b"broken");
    assert!(!cache.join("library").exists());
    Ok(())
}
