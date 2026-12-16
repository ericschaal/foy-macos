use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};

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
