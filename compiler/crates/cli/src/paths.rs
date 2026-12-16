use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Resolve existing aliases before considering a still-missing path.
/// A suffix containing '..' depends on directories we have not created.
pub fn resolve_output(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut existing = absolute.as_path();
    while !existing.try_exists()? {
        ensure!(
            !existing.is_symlink(),
            "dangling link at {}",
            existing.display()
        );
        existing = existing.parent().context("no existing parent")?;
    }
    let suffix = absolute.strip_prefix(existing)?;
    ensure!(
        !suffix
            .components()
            .any(|part| part == std::path::Component::ParentDir),
        "cannot resolve parent directories in a new path"
    );
    let canonical = existing.canonicalize()?.join(suffix);
    ensure!(
        !canonical.ancestors().any(|a| a
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))),
        "outputs must stay outside application bundles"
    );
    Ok(canonical)
}

pub fn destination(path: &Path, data: &Path) -> Result<PathBuf> {
    let canonical = resolve_output(path)?;
    let root = data.parent().context("missing installation directory")?;
    ensure!(
        !canonical.starts_with(root),
        "outputs must stay outside the Windows installation"
    );
    Ok(canonical)
}

pub fn output(path: &Path, cache: &Path, data: &Path) -> Result<PathBuf> {
    let output = destination(path, data)?;
    let cache = destination(cache, data)?;
    ensure!(
        !cache.starts_with(&output) && !output.starts_with(&cache),
        "choose separate directories for the pack and cache"
    );
    Ok(output)
}

pub fn metal(source: &Path) -> Result<PathBuf> {
    let path = source
        .canonicalize()
        .with_context(|| format!("open {}", source.display()))?;
    let data = path.join("Contents/Resources/Data");
    if data.is_dir() {
        Ok(data.canonicalize()?)
    } else {
        Ok(path)
    }
}

pub fn windows(source: &Path) -> Result<PathBuf> {
    let path = source
        .canonicalize()
        .with_context(|| format!("open {}", source.display()))?;
    let data = if path.is_file() {
        ensure!(
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")),
            "select a Windows executable or game folder"
        );
        let mut name = path.file_stem().context("missing game name")?.to_owned();
        name.push("_Data");
        path.with_file_name(name)
    } else if path.join("globalgamemanagers").is_file() {
        path
    } else {
        let mut folders = Vec::new();
        for entry in fs::read_dir(&path)? {
            let item = entry?;
            if item.file_type()?.is_dir()
                && item.file_name().to_string_lossy().ends_with("_Data")
                && item.path().join("globalgamemanagers").is_file()
            {
                folders.push(item.path());
            }
        }
        match folders.len() {
            0 => bail!("no Unity *_Data folder under {}", path.display()),
            1 => folders.remove(0),
            _ => bail!("multiple games found, pass the desired executable or *_Data directory"),
        }
    };
    ensure!(
        data.canonicalize()? == data && data.join("globalgamemanagers").is_file(),
        "missing or linked Unity data"
    );
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executable_disambiguates_two_games() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let install = temp.path().canonicalize()?;
        for game in ["First", "Second"] {
            let data = install.join(format!("{game}_Data"));
            fs::create_dir(&data)?;
            fs::write(data.join("globalgamemanagers"), [])?;
            let exe = install.join(format!("{game}.exe"));
            fs::write(&exe, [])?;
            assert_eq!(windows(&exe)?, data);
            assert_eq!(windows(&data)?, data);
        }
        assert!(windows(&install).is_err());
        Ok(())
    }

    #[test]
    fn rejects_source_aliases_bundles_and_nested_cache_before_writing() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let data = root.join("game/Test_Data");
        fs::create_dir_all(&data)?;
        let cache = root.join("cache");
        let pack = root.join("build/pack");
        assert_eq!(output(&pack, &cache, &data)?, pack);
        for path in [
            "game/new",
            "game/Test_Data/a/b",
            "Example.APP/data",
            "new/../game",
        ] {
            assert!(output(&root.join(path), &cache, &data).is_err());
        }
        assert!(output(&pack, &pack.join("cache"), &data).is_err());
        assert!(output(&pack, &pack, &data).is_err());
        assert!(output(&cache.join("pack"), &cache, &data).is_err());
        std::os::unix::fs::symlink(&data, root.join("alias"))?;
        assert!(output(&root.join("alias/pack"), &cache, &data).is_err());
        std::os::unix::fs::symlink(root.join("missing"), root.join("broken"))?;
        assert!(resolve_output(&root.join("broken/pack")).is_err());
        assert!(!root.join("build").exists());
        assert!(!cache.exists());
        Ok(())
    }
}
