//! User operations. Only the transaction owns existing output files. No
//! conversion step writes preferences or game state outside that directory.
use std::{
    fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use clap::Args;
use serde_json::{Value, json};
use unity_packager::Installation;

use crate::{
    Input,
    convert::{Build, Memory, write_report},
    options::Overrides,
    publish, source, verify,
};

#[derive(Args)]
pub struct Conversion {
    /// Include the optional native launcher (preserved on update).
    #[arg(long, conflicts_with = "no_launcher")]
    launcher: bool,
    /// Build just the game. The fixes command remains available.
    #[arg(long)]
    no_launcher: bool,
    /// Use the original texture budgets or cap them for lower-memory Macs.
    #[arg(long, value_enum)]
    memory: Option<Memory>,
    /// Maximum concurrent shader translators.
    #[arg(short, long, default_value = "4")]
    jobs: NonZeroUsize,
    #[command(flatten)]
    overrides: Overrides,
}

fn inputs(root: &Path, args: Input) -> Result<(Installation, PathBuf)> {
    let path = args.game.unwrap_or_else(|| root.join("game"));
    let out = args.dest.path(root);
    ensure!(!out.is_symlink(), "linked output directory");
    eprintln!(
        "Checking all Windows inputs for Steam build {}",
        source::BUILD
    );
    let source = source::inspect(&path, true)?;
    let dest = source.destination(&out)?;
    ensure!(
        !root.starts_with(&dest),
        "output must be separate from the source kit root"
    );
    Ok((source, dest))
}

pub fn convert(
    root: &Path,
    input: Input,
    cache: &Path,
    offline: bool,
    opts: Conversion,
) -> Result<Value> {
    let (source, output) = inputs(root, input)?;
    let cache = source.destination(cache)?;
    ensure!(
        !cache.starts_with(&output) && !output.starts_with(&cache),
        "choose separate cache and output directories"
    );
    let tx = publish::begin(&output)?;
    let previous = tx.current();
    let launcher = opts.launcher || (!opts.no_launcher && previous.is_some_and(|p| p.launcher));
    let memory = opts.memory.unwrap_or_else(|| {
        if previous.is_some_and(|p| p.memory == "compact") {
            Memory::Compact
        } else {
            Memory::Game
        }
    });
    let settings = opts
        .overrides
        .apply(previous.map(|p| p.settings).unwrap_or_default())?;
    fs::create_dir_all(&cache)?;
    ensure!(cache.canonicalize()? == cache, "cache path changed");
    let build = Build {
        root,
        source: &source,
        cache: &cache,
        offline,
        memory,
        jobs: opts.jobs,
        launcher,
        settings,
    };
    build.assemble(tx.stage())?;
    let checks = verify::application(
        tx.stage(),
        &source,
        Some(&root.join(".build/unity-mac/bin")),
    )?;
    write_report(&tx.stage().join("foy-checks.json"), &checks)?;
    eprintln!("Installing the signed and verified game");
    let backup = tx.commit()?;
    Ok(json!({"app":output.join(publish::APP),
        "launcher":launcher.then(|| output.join(publish::LAUNCHER)),
        "memory":memory,"fixes":settings,"backup":backup,
        "verified":true,"shaders":checks["shaders"],"crossplay":checks["crossplay"]}))
}

pub fn verify(root: &Path, input: Input, gpu: bool) -> Result<Value> {
    let (source, output) = inputs(root, input)?;
    let _lock = publish::locked(&output)?;
    let installed = publish::installed(&output, false)?.context("no playable conversion")?;
    installed.settings.validate_for(&installed.controls)?;
    let tools = root.join(".build/unity-mac/bin");
    verify::application(&output, &source, gpu.then_some(tools.as_path()))
}

pub fn fixes(output: &Path, overrides: Overrides) -> Result<Value> {
    let _lock = publish::locked(output)?;
    let current = publish::installed(output, false)?.context("no playable conversion")?;
    let settings = overrides.apply(current.settings)?;
    settings.validate_for(&current.controls)?;
    let changed = overrides.requested() && settings != current.settings;
    if changed {
        if current.legacy {
            settings.write_legacy(output)?;
        } else {
            settings.write(output)?;
        }
    }
    Ok(json!({"fixes":settings,"changed":changed}))
}

pub fn play(output: &Path, launcher: bool, prepare: bool) -> Result<Value> {
    let target = output.join(if launcher {
        publish::LAUNCHER
    } else {
        publish::APP
    });
    {
        let _lock = publish::locked(output)?;
        let current = publish::installed(output, false)?.context("no playable conversion")?;
        current.settings.validate_for(&current.controls)?;
        ensure!(
            !launcher || current.launcher,
            "use convert --launcher to include the launcher"
        );
        ensure!(
            !prepare
                || current
                    .controls
                    .iter()
                    .any(|option| option == "prepare-shaders"),
            "reconvert to enable shader preparation"
        );
        publish::ensure_idle()?;
    }
    let mut launch = Command::new("/usr/bin/open");
    launch.arg(target.canonicalize()?);
    if prepare {
        launch.args([
            "--args",
            "-foy-prepare-shaders",
            "-max-async-pso-job-count",
            "1",
        ]);
    }
    unity_packager::run(&mut launch)?;
    Ok(json!({"opened":target,"prepare_shaders":prepare}))
}
