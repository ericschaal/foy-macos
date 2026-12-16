//! User operations. Only the transaction owns existing output files. No
//! conversion step writes preferences or game state outside that directory.
use std::{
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
    /// Embed the settings panel in the game executable and show it on Finder launch.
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
    let launcher =
        opts.launcher || (!opts.no_launcher && previous.is_some_and(|p| p.launcher.enabled()));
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
    unity_packager::cache_directory(&cache)?;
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
    let checks = verify::application(tx.stage(), &source, Some(root))?;
    write_report(&tx.stage().join("foy-checks.json"), &checks)?;
    eprintln!("Installing the signed and verified game");
    let backup = tx.commit()?;
    Ok(json!({"app":output.join(publish::APP),
        "launcher":launcher.then(|| output.join(publish::APP)),
        "launcher_mode":checks["launcher_mode"],
        "memory":memory,"fixes":settings,"backup":backup,
        "verified":true,"shaders":checks["shaders"],"crossplay":checks["crossplay"]}))
}

pub fn verify(root: &Path, input: Input, gpu: bool) -> Result<Value> {
    let (source, output) = inputs(root, input)?;
    let _lock = publish::locked(&output)?;
    verify::application(&output, &source, gpu.then_some(root))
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

fn launch_target(
    layout: publish::Launcher,
    panel: bool,
    prepare: bool,
) -> Result<(&'static str, Vec<&'static str>)> {
    use publish::Launcher;
    if panel {
        ensure!(
            !prepare,
            "choose either the launcher or one-time shader preparation"
        );
        return match layout {
            Launcher::None => anyhow::bail!("use convert --launcher to include the launcher"),
            Launcher::Embedded => Ok((publish::APP, vec![])),
            Launcher::Separate => Ok((publish::LAUNCHER, vec![])),
        };
    }
    let mut args = Vec::new();
    if layout == Launcher::Embedded {
        args.push(crate::launcher::PLAY_ARGUMENT);
    }
    if prepare {
        args.extend(["-foy-prepare-shaders", "-max-async-pso-job-count", "1"]);
    }
    Ok((publish::APP, args))
}

pub fn play(output: &Path, launcher: bool, prepare: bool) -> Result<Value> {
    let (member, args) = {
        let _lock = publish::locked(output)?;
        let current = publish::installed(output, false)?.context("no playable conversion")?;
        current.settings.validate_for(&current.controls)?;
        ensure!(
            !prepare
                || current
                    .controls
                    .iter()
                    .any(|option| option == "prepare-shaders"),
            "reconvert to enable shader preparation"
        );
        let target = launch_target(current.launcher, launcher, prepare)?;
        publish::ensure_idle()?;
        target
    };
    let target = output.join(member);
    let mut launch = Command::new("/usr/bin/open");
    launch.arg(target.canonicalize()?);
    if !args.is_empty() {
        launch.arg("--args").args(args);
    }
    unity_packager::run(&mut launch)?;
    Ok(json!({"opened":target,"prepare_shaders":prepare}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use publish::{APP, LAUNCHER, Launcher::*};

    #[test]
    fn launcher_and_direct_play_are_distinct_for_both_layouts() -> Result<()> {
        assert_eq!(launch_target(Separate, true, false)?, (LAUNCHER, vec![]));
        assert_eq!(launch_target(Separate, false, false)?, (APP, vec![]));
        assert_eq!(launch_target(None, false, false)?, (APP, vec![]));
        assert!(launch_target(None, true, false).is_err());
        assert_eq!(launch_target(Embedded, true, false)?, (APP, vec![]));
        assert_eq!(
            launch_target(Embedded, false, false)?,
            (APP, vec!["--foy-play"])
        );
        assert!(launch_target(Embedded, true, true).is_err());
        let flags = ["-foy-prepare-shaders", "-max-async-pso-job-count", "1"];
        assert_eq!(launch_target(Separate, false, true)?.1, flags);
        assert_eq!(launch_target(Embedded, false, true)?.1[1..], flags);
        Ok(())
    }
}
