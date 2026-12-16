//! Build the replacement packages from verified upstream sources. Mutable files
//! live under a private staging directory. Only its Contents subtree ships.
mod checks;
mod scripts;
mod steam;
mod unity;

use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use unity_packager::run;
use walkdir::WalkDir;

struct Build<'a> {
    recipes: PathBuf,
    vendor: PathBuf,
    cache: &'a Path,
    runtime: &'a Path,
    data: &'a Path,
    stage: &'a Path,
    managed: PathBuf,
    notices: PathBuf,
    offline: bool,
}

pub fn build(
    root: &Path,
    cache: &Path,
    runtime: &Path,
    data: &Path,
    stage: &Path,
    fixes: bool,
    offline: bool,
) -> Result<()> {
    let resources = stage.join("Contents/Resources");
    let build = Build {
        recipes: root.join(crate::source::ADAPTER).join("packages"),
        vendor: root.join(crate::source::ADAPTER).join("vendor"),
        cache,
        runtime,
        data,
        stage,
        offline,
        managed: resources.join("Data/Managed"),
        notices: resources.join("Notices"),
    };
    fs::create_dir_all(&build.managed)?;
    fs::create_dir_all(&build.notices)?;
    unity::build(&build, fixes).context("Unity managed packages")?;
    steam::build(&build).context("Steamworks.NET")
}

pub fn verify_installed(contents: &Path) -> Result<serde_json::Value> {
    let mut report = unity::installed(contents)?;
    report["steam"] = steam::installed(contents)?;
    Ok(report)
}

pub fn assemblies() -> BTreeMap<String, String> {
    unity::assemblies().chain([steam::assembly()]).collect()
}

impl Build<'_> {
    fn compile(
        &self,
        output: &Path,
        sources: &[PathBuf],
        refs: &[PathBuf],
        symbols: Option<&str>,
        options: &[&str],
    ) -> Result<()> {
        fn option(prefix: &str, path: &Path) -> OsString {
            let mut arg = OsString::from(prefix);
            arg.push(path);
            arg
        }

        let mut compiler = Command::new("dotnet");
        compiler
            .args(["--roll-forward", "Major"])
            .arg(self.runtime.join("roslyn/csc.dll"))
            .args([
                "-nologo",
                "-noconfig",
                "-nostdlib+",
                "-langversion:9.0",
                "-optimize+",
                "-deterministic+",
            ])
            .args(options);
        if let Some(symbols) = symbols {
            compiler
                .arg("-target:library")
                .arg(format!("-define:{symbols}"));
        } else {
            compiler.arg("-target:exe");
        }
        run(compiler
            .arg(option("-out:", output))
            .args(refs.iter().map(|p| option("-r:", p)))
            .args(sources))
        .with_context(|| format!("compiling {}", output.display()))
    }
}

/// Use full relative strings as keys. Git sorts the entire byte sequence, which
/// can differ from Path ordering when one of the source folders shares a prefix.
fn sources(root: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let mut files = BTreeMap::new();
    for entry in WalkDir::new(root) {
        let entry = entry?;
        let path = entry.path();
        ensure!(
            !entry.file_type().is_symlink(),
            "linked package source {}",
            path.display()
        );
        if entry.file_type().is_file() && path.extension().is_some_and(|ext| ext == "cs") {
            let name = path
                .strip_prefix(root)?
                .to_str()
                .context("non-UTF8 package source")?;
            files.insert(name.to_owned(), path.to_owned());
        }
    }
    ensure!(!files.is_empty(), "no C# sources in {}", root.display());
    Ok(files)
}
