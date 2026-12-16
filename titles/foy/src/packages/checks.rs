//! Run the source fixtures against the exact code being staged. They use
//! synthetic data, so no Unity window or live controller is required.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use unity_packager::{copy, output};

use super::{Build, unity::Kind};

struct Host {
    version: String,
    libs: PathBuf,
}

impl Host {
    fn installed() -> Result<Self> {
        let listing = output(Command::new("dotnet").arg("--list-runtimes"))?;
        let (_, version, libs) = listing
            .lines()
            .filter_map(|line| {
                let item = line.strip_prefix("Microsoft.NETCore.App ")?;
                let (version, root) = item.strip_suffix(']')?.split_once(" [")?;
                let release = version.split('-').next()?;
                let key = release
                    .split('.')
                    .map(str::parse::<u32>)
                    .collect::<Result<Vec<_>, _>>()
                    .ok()?;
                Some((key, version, Path::new(root).join(version)))
            })
            .max_by(|a, b| a.0.cmp(&b.0))
            .context("missing Microsoft.NETCore.App runtime")?;
        Ok(Self {
            version: version.into(),
            libs,
        })
    }

    fn references(&self) -> Vec<PathBuf> {
        [
            "System.Private.CoreLib",
            "System.Runtime",
            "System.Console",
            "System.Linq",
            "System.Text.RegularExpressions",
            "System.IO.FileSystem",
            "System.Collections",
        ]
        .map(|name| self.libs.join(format!("{name}.dll")))
        .into()
    }
}

pub(super) fn run(
    build: &Build<'_>,
    kind: Kind,
    work: &Path,
    source: &Path,
    assembly_refs: &[PathBuf],
) -> Result<()> {
    let host = Host::installed()?;
    let fixture = |name: &str, files: &[PathBuf], refs: &[PathBuf], args: &[&str]| -> Result<u32> {
        let executable = work.join(format!("{name}.dll"));
        build.compile(&executable, files, refs, None, &[])?;
        let config = serde_json::json!({"runtimeOptions": {
            "framework": {"name": "Microsoft.NETCore.App", "version": host.version}
        }});
        fs::write(
            executable.with_extension("runtimeconfig.json"),
            config.to_string(),
        )?;
        let out = output(
            Command::new("dotnet")
                .current_dir(work)
                .arg(&executable)
                .args(args),
        )?;
        out.trim()
            .parse()
            .with_context(|| format!("missing {name} case count"))
    };

    match kind {
        Kind::Text => {
            let text = build.recipes.join("text");
            let files = [
                text.join("IndexTests.cs"),
                source.join("TMP_MeshInfo.cs"),
                text.join("ActiveQuadIndices.cs"),
            ];
            let cases = fixture("IndexTests", &files, &host.references(), &[])?;
            ensure!(cases == 9873, "incomplete text geometry checks");
        }
        Kind::Input => {
            let input = work.join("Unity.InputSystem.dll");
            copy(&build.managed.join("Unity.InputSystem.dll"), &input)?;
            copy(
                &build.data.join("Managed/UnityEngine.CoreModule.dll"),
                &work.join("UnityEngine.CoreModule.dll"),
            )?;
            let mut refs = assembly_refs.to_vec();
            refs.push(input);
            let layouts = [
                "XboxGamepadMacOS::XInputControllerWindows",
                "XboxOneGampadMacOSWireless::XInputControllerWindows",
            ];
            let cases = fixture(
                "PathTests",
                &[build.recipes.join("input/PathTests.cs")],
                &refs,
                &layouts,
            )?;
            ensure!(cases == 100, "incomplete controller path checks");
        }
        Kind::Post => {
            let post = build.recipes.join("postprocessing");
            let refs = host.references();
            let policy = [
                "LayerPolicy.cs",
                "Warmup.cs",
                "PolicyTests.cs",
                "WarmupTests.cs",
            ]
            .map(|p| post.join(p));
            let targets = ["TemporalTargets.cs", "TemporalTargetTests.cs"].map(|p| post.join(p));
            let dir = "temporary config with spaces";
            fs::create_dir(work.join(dir))?;
            let a = fixture(
                "Policy",
                &policy,
                &refs,
                &[dir, "-max-async-pso-job-count", "1"],
            )?;
            let b = fixture("Targets", &targets, &refs, &[])?;
            ensure!(a + b == 315, "incomplete rendering policy checks");
        }
    }
    Ok(())
}
