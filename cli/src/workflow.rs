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
use unity_packager::{Assembly, Installation, ShaderBackend};
use unity_port_runtime::{
    launcher,
    options::{Overrides, Settings},
};

use crate::{
    Input,
    convert::{Build, Memory, write_report},
    profile::Profile,
    publish, verify,
};

#[derive(Args)]
pub struct Conversion {
    /// Include co-op fixes for items, bed exits, docking and scene loading (default for FoY).
    #[arg(long, conflicts_with = "no_coop_patch")]
    coop_patch: bool,
    /// Omit FoyCoop.dll and keep the original co-op behavior and message formats.
    #[arg(long)]
    no_coop_patch: bool,
    /// Override the profile's shader translator (Rust for FoY).
    #[arg(long, value_enum)]
    shader_backend: Option<ShaderBackend>,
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

impl Conversion {
    fn launch_options(
        &self,
        profile: &Profile,
        previous: Option<(bool, Settings)>,
    ) -> (bool, Settings) {
        let (launcher, settings) = previous.unwrap_or_else(|| {
            let mut settings = Settings::default();
            settings.metalfx = profile.defaults.metalfx;
            settings.prewarm = profile.defaults.prewarm;
            (profile.defaults.launcher, settings)
        });
        (
            self.launcher || (!self.no_launcher && launcher),
            self.overrides.apply(settings),
        )
    }

    fn resolve(&self, profile: &Profile) -> Result<(ShaderBackend, Option<Assembly>)> {
        let backend = self.shader_backend.unwrap_or(profile.shader_backend);
        let patch = (self.coop_patch || (profile.coop_patch && !self.no_coop_patch))
            .then(|| profile.receive_patch())
            .transpose()?;
        Ok((backend, patch))
    }
}

fn inputs(root: &Path, profile: &Profile, args: Input) -> Result<(Installation, PathBuf)> {
    let path = args.game.unwrap_or_else(|| root.join("game"));
    let out = args.dest.path(root);
    ensure!(!out.is_symlink(), "linked output directory");
    eprintln!(
        "Checking all Windows inputs for {} build {}",
        profile.product, profile.build
    );
    let source = profile.inspect(&path, true)?;
    let dest = source.destination(&out)?;
    ensure!(
        !root.starts_with(&dest),
        "output must be separate from the source kit root"
    );
    Ok((source, dest))
}

pub fn inventory(profile: &Profile, input: &Path) -> Result<Value> {
    let path = &profile.inventory;
    ensure!(
        !path.try_exists()? && !path.is_symlink(),
        "inventory already exists: {}",
        path.display()
    );
    let parent = path.parent().context("missing inventory directory")?;
    ensure!(
        parent.canonicalize()? == parent,
        "expected an unlinked title directory"
    );
    let (source, files) = Installation::inventory(input, &profile.product)?;
    ensure!(
        source.destination(path)? == *path,
        "linked inventory destination"
    );
    write_report(
        path,
        &json!({(profile.build_field()):profile.build,"files":files}),
    )?;
    Ok(json!({
        "inventory":path,
        "inventory_sha256":unity_packager::sha256(path)?,
        "files":source.summary.files,
        "bytes":source.summary.bytes
    }))
}

pub fn convert(
    root: &Path,
    profile: &Profile,
    input: Input,
    cache: &Path,
    offline: bool,
    opts: Conversion,
) -> Result<Value> {
    let (shader_backend, coop_patch) = opts.resolve(profile)?;
    ensure!(
        profile.runtime || (!opts.launcher && !opts.overrides.requested()),
        "this profile uses the stock Unity entry and does not support a launcher or runtime overrides"
    );
    let (source, output) = inputs(root, profile, input)?;
    let cache = source.destination(cache)?;
    ensure!(
        !cache.starts_with(&output) && !output.starts_with(&cache),
        "choose separate cache and output directories"
    );
    let tx = publish::begin(&output, profile)?;
    let previous = tx.current();
    let (launcher, settings) = opts.launch_options(
        profile,
        previous.map(|p| (p.launcher.enabled(), p.settings)),
    );
    let memory = opts.memory.unwrap_or_else(|| {
        if previous.is_some_and(|p| p.memory == "compact") {
            Memory::Compact
        } else {
            Memory::Game
        }
    });
    unity_packager::cache_directory(&cache)?;
    let build = Build {
        root,
        profile,
        coop_patch,
        source: &source,
        cache: &cache,
        offline,
        memory,
        jobs: opts.jobs,
        shader_backend,
        launcher,
        settings,
    };
    build.assemble(tx.stage())?;
    let current = publish::staged(tx.stage(), profile)?;
    let checks = verify::application(tx.stage(), profile, &source, Some(root), &current)?;
    write_report(&tx.stage().join(publish::receipt(profile)), &checks)?;
    eprintln!("Installing the signed and verified game");
    let backup = tx.commit()?;
    Ok(json!({"app":output.join(profile.app()),
        "launcher":launcher.then(|| output.join(profile.app())),
        "launcher_mode":checks["launcher_mode"],
        "memory":memory,"fixes":profile.runtime.then_some(settings),"backup":backup,
        "verified":true,"shaders":checks["shaders"],"crossplay":checks["crossplay"]}))
}

pub fn verify(root: &Path, profile: &Profile, input: Input, gpu: bool) -> Result<Value> {
    let (source, output) = inputs(root, profile, input)?;
    let _lock = publish::locked(&output)?;
    let current = publish::installed(&output, false, profile)?.context("no playable conversion")?;
    verify::application(&output, profile, &source, gpu.then_some(root), &current)
}

pub fn fixes(output: &Path, profile: &Profile, overrides: Overrides) -> Result<Value> {
    ensure!(
        profile.runtime,
        "this profile does not support runtime overrides"
    );
    let _lock = publish::locked(output)?;
    let current = publish::installed(output, false, profile)?.context("no playable conversion")?;
    ensure!(
        !current.legacy_settings || !overrides.requested(),
        "reconvert this player before changing launcher settings"
    );
    let settings = overrides.apply(current.settings);
    let changed = overrides.requested() && settings.write(output)?;
    Ok(json!({"fixes":settings,"changed":changed}))
}

fn launch_arguments(embedded: bool, panel: bool, prepare: bool) -> Result<Vec<&'static str>> {
    ensure!(
        !panel || embedded,
        "use convert --launcher to include the launcher"
    );
    ensure!(
        !panel || !prepare,
        "choose either the launcher or one-time shader preparation"
    );
    let mut args = Vec::new();
    if embedded && !panel {
        args.push(launcher::PLAY_ARGUMENT);
    }
    if prepare {
        args.extend([
            "-unity-port-prepare-shaders",
            "-max-async-pso-job-count",
            "1",
        ]);
    }
    Ok(args)
}

pub fn play(output: &Path, profile: &Profile, launcher: bool, prepare: bool) -> Result<Value> {
    let args = {
        let _lock = publish::locked(output)?;
        let current =
            publish::installed(output, false, profile)?.context("no playable conversion")?;
        ensure!(
            !prepare || profile.runtime,
            "this player does not support shader preparation"
        );
        let args = launch_arguments(current.launcher.enabled(), launcher, prepare)?;
        publish::ensure_idle(profile)?;
        args
    };
    let target = output.join(profile.app());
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
    use clap::Parser;

    fn conversion(args: &[&str]) -> Result<Conversion> {
        let command = ["foy", "--profile", "profile.toml", "convert"];
        let cli = crate::Cli::try_parse_from(command.into_iter().chain(args.iter().copied()))?;
        let crate::Action::Convert { options, .. } = cli.action else {
            unreachable!()
        };
        Ok(options)
    }

    #[test]
    fn fresh_install_respects_profile_and_saved_choices() -> Result<()> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../titles/foy/profile.toml");
        let profile = Profile::load(&path)?;
        let plain = conversion(&[])?;
        let (launcher, settings) = plain.launch_options(&profile, None);
        assert!(launcher && settings.metalfx && settings.prewarm && !settings.hang_reports);
        let off = (false, Settings::default());
        assert_eq!(
            plain.launch_options(&crate::profile::test_profile(), None),
            off
        );
        assert_eq!(plain.launch_options(&profile, Some(off)), off);
        let disabled = conversion(&["--no-launcher", "--no-metalfx", "--no-prewarm"])?;
        assert_eq!(disabled.launch_options(&profile, None), off);
        let enabled = conversion(&["--launcher", "--metalfx", "--prewarm"])?;
        assert_eq!(
            enabled.launch_options(&profile, Some(off)),
            (launcher, settings)
        );
        Ok(())
    }

    #[test]
    fn conversion_defaults_and_overrides() -> Result<()> {
        let resolve = |profile: &Profile, args: &[&str]| -> Result<_> {
            let (backend, patch) = conversion(args)?.resolve(profile)?;
            Ok((backend, patch.is_some()))
        };
        let stock = crate::profile::test_profile();
        assert_eq!(resolve(&stock, &[])?, (ShaderBackend::Cpp, false));

        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../titles/foy/profile.toml");
        let mut profile = Profile::load(&path)?;
        assert_eq!(resolve(&profile, &[])?, (ShaderBackend::Rust, true));
        assert_eq!(
            resolve(&profile, &["--shader-backend", "cpp"])?,
            (ShaderBackend::Cpp, true)
        );
        assert_eq!(
            resolve(&profile, &["--no-coop-patch"])?,
            (ShaderBackend::Rust, false)
        );
        assert!(resolve(&profile, &["--coop-patch", "--no-coop-patch"]).is_err());
        profile.coop_patch = false;
        let flags = ["--coop-patch", "--shader-backend", "hybrid"];
        assert_eq!(resolve(&profile, &flags)?, (ShaderBackend::Hybrid, true));
        Ok(())
    }

    #[test]
    fn launcher_and_direct_play_are_distinct() -> Result<()> {
        assert!(launch_arguments(false, false, false)?.is_empty());
        assert!(launch_arguments(false, true, false).is_err());
        assert!(launch_arguments(true, true, false)?.is_empty());
        assert_eq!(launch_arguments(true, false, false)?, ["--unity-port-play"]);
        assert!(launch_arguments(true, true, true).is_err());
        let flags = [
            "-unity-port-prepare-shaders",
            "-max-async-pso-job-count",
            "1",
        ];
        assert_eq!(launch_arguments(false, false, true)?, flags);
        assert_eq!(launch_arguments(true, false, true)?[1..], flags);
        Ok(())
    }
}
