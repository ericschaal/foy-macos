//! Persistent renderer options shared by the CLI and the native launcher.
//! Callers hold the launcher's directory lock across a read-modify-write.
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use clap::Args;
use rustix::{
    fs::{Mode, OFlags, open, openat},
    io::Errno,
};
use serde::{Deserialize, Serialize};
use tempfile::Builder;

pub const VERSION: u8 = 2;
pub const CONTROLS: &[&str] = &[
    "metalfx",
    "prewarm",
    "prepare-shaders",
    "automatic-prewarm",
    "hang-reports",
];
pub const FILE: &str = "unity-port-fixes.json";
const MAX_SIZE: u64 = 4096;

#[derive(Args, Default, Debug, PartialEq, Eq)]
pub struct Overrides {
    /// Enable MetalFX Spatial at 75% of the in-game width and height.
    #[arg(long, conflicts_with = "no_metalfx")]
    metalfx: bool,
    /// Disable MetalFX Spatial.
    #[arg(long)]
    no_metalfx: bool,
    /// Prepare shaders at launch when the cache is cold.
    #[arg(long, conflicts_with = "no_prewarm")]
    prewarm: bool,
    /// Disable automatic shader preparation.
    #[arg(long)]
    no_prewarm: bool,
    /// Collect local diagnostic reports when the game hangs.
    #[arg(long, conflicts_with = "no_hang_reports")]
    hang_reports: bool,
    /// Disable local hang reports.
    #[arg(long)]
    no_hang_reports: bool,
    /// Turn off MetalFX Spatial, shader warmup and hang reports.
    #[arg(long, conflicts_with_all = ["metalfx", "no_metalfx", "prewarm", "no_prewarm", "hang_reports", "no_hang_reports"])]
    reset: bool,
}

impl Overrides {
    pub fn requested(&self) -> bool {
        *self != Self::default()
    }

    pub fn apply(&self, mut base: Settings) -> Settings {
        if self.reset {
            return Settings::default();
        }
        if self.metalfx || self.no_metalfx {
            base.metalfx = self.metalfx;
        }
        if self.prewarm || self.no_prewarm {
            base.prewarm = self.prewarm;
        }
        if self.hang_reports || self.no_hang_reports {
            base.hang_reports = self.hang_reports;
        }
        base
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    version: u8,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub metalfx: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prewarm: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hang_reports: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: VERSION,
            metalfx: false,
            prewarm: false,
            hang_reports: false,
        }
    }
}

impl Settings {
    fn decode(bytes: &[u8]) -> Result<Self> {
        // Struct deserialization also accepts positional arrays. The contract
        // requires a JSON object with unique keys (including escaped names).
        ensure!(
            bytes.iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'{'),
            "expected a JSON object in {FILE}"
        );
        let value: Self = serde_json::from_slice(bytes).context("invalid unity-port-fixes.json")?;
        ensure!(value.version == VERSION, "unsupported {FILE} version");
        Ok(value)
    }

    pub fn load(directory: &Path) -> Result<Self> {
        let dir = open_dir(directory)?;
        match read(&dir)? {
            Some(data) => Self::decode(&data),
            None => Ok(Self::default()),
        }
    }

    pub fn write(&self, directory: &Path) -> Result<bool> {
        ensure!(self.version == VERSION, "unsupported {FILE} version");
        let dir = open_dir(directory)?;
        let before = read(&dir)?;
        if let Some(bytes) = &before
            && Self::decode(bytes)? == *self
        {
            return Ok(false);
        }
        let mut staged = Builder::new()
            .prefix(".unity-port-settings-")
            .tempfile_in(directory)?;
        serde_json::to_writer_pretty(&mut staged, self)?;
        staged.write_all(b"\n")?;
        staged.as_file().sync_all()?;
        ensure!(read(&dir)? == before, "{FILE} changed while saving");
        let target = directory.join(FILE);
        if before.is_none() {
            staged.persist_noclobber(&target)?;
        } else {
            staged.persist(&target)?;
        }
        ensure!(Self::load(directory)? == *self, "could not verify {FILE}");
        Ok(true)
    }
}

fn open_dir(directory: &Path) -> Result<File> {
    let dir = open(
        directory,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .with_context(|| format!("opening settings directory {}", directory.display()))?;
    Ok(dir.into())
}

fn read(directory: &File) -> Result<Option<Vec<u8>>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match openat(directory, FILE, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return Ok(None),
        Err(err) => return Err(err).context("opening unity-port-fixes.json"),
    };
    let info = file.metadata()?;
    ensure!(
        info.is_file() && info.nlink() == 1 && info.len() <= MAX_SIZE,
        "expected an ordinary, unlinked {FILE} of at most 4 KiB"
    );
    let mut bytes = Vec::new();
    file.take(MAX_SIZE + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == info.len(),
        "{FILE} changed while reading"
    );
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::json;
    use std::{fs, os::unix::fs::symlink};
    use tempfile::tempdir;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        overrides: Overrides,
    }

    fn args(options: &[&str]) -> Result<Overrides> {
        Ok(
            Cli::try_parse_from(std::iter::once("player").chain(options.iter().copied()))?
                .overrides,
        )
    }

    #[test]
    fn switches_are_independent_and_reset_leaves_game_preferences_untouched() -> Result<()> {
        let temp = tempdir()?;
        let dir = temp.path();
        let game = dir.join("GraphicsSettings.json");
        fs::write(&game, r#"{"Antialiasing":1}"#)?;
        let defaults = Settings::load(dir)?;
        assert_eq!(defaults, Settings::default());
        assert!(!dir.join(FILE).exists());
        assert!(!args(&[])?.requested());
        let all = args(&["--metalfx", "--prewarm", "--hang-reports"])?;
        assert!(all.requested());
        let enabled = all.apply(defaults);
        enabled.write(dir)?;
        assert_eq!(Settings::load(dir)?, enabled);
        fs::write(&game, r#"{"Antialiasing":0,"other":27}"#)?;
        let unscaled = args(&["--no-metalfx"])?.apply(enabled);
        assert!(!unscaled.metalfx && unscaled.prewarm && unscaled.hang_reports);
        assert_eq!(args(&["--metalfx"])?.apply(unscaled), enabled);
        let one = args(&["--no-prewarm"])?.apply(enabled);
        assert_eq!(
            serde_json::to_value(one)?,
            json!({"version":2,"metalfx":true,"hang_reports":true})
        );
        let only_metalfx = args(&["--no-hang-reports"])?.apply(one);
        only_metalfx.write(dir)?;
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(dir.join(FILE))?)?,
            json!({"version":2,"metalfx":true})
        );
        let reset = args(&["--reset"])?;
        assert!(reset.requested());
        reset.apply(only_metalfx).write(dir)?;
        assert_eq!(Settings::load(dir)?, defaults);
        assert_eq!(
            fs::read_to_string(game)?,
            r#"{"Antialiasing":0,"other":27}"#
        );
        Ok(())
    }

    #[test]
    fn rejects_conflicts_and_retired_aa_flags() {
        for flags in [
            &["--aa", "fxaa"][..],
            &["--aa", "metalfx"],
            &["--metalfx", "--no-metalfx"],
            &["--reset", "--metalfx"],
            &["--reset", "--no-metalfx"],
            &["--prewarm", "--no-prewarm"],
            &["--no-hang-reports", "--hang-reports"],
            &["--reset", "--no-hang-reports"],
        ] {
            assert!(args(flags).is_err());
        }
    }

    #[test]
    fn malformed_records_are_never_overwritten() -> Result<()> {
        let temp = tempdir()?;
        let dir = temp.path();
        let path = dir.join(FILE);
        let mut valid = br#"{"version":2,"met\u0061lfx":true}"#.to_vec();
        valid.resize(4096, b' ');
        fs::write(&path, &valid)?;
        let settings = Settings::load(dir)?;
        assert!(settings.metalfx);
        assert!(!settings.write(dir)?);
        assert_eq!(fs::read(&path)?, valid);
        valid.push(b' ');
        for bytes in [
            &valid[..],
            br#"{}"#,
            br#"[2,true]"#,
            br#"{"version":true}"#,
            br#"{"version":2.0}"#,
            br#"{"version":1,"aa":"metalfx"}"#,
            br#"{"version":2,"aa":"game"}"#,
            br#"{"version":2,"metalfx":"true"}"#,
            br#"{"version":2,"metalfx":1}"#,
            br#"{"version":2,"metalfx":null}"#,
            br#"{"version":2,"metalfx":true,"met\u0061lfx":false}"#,
            br#"{"version":2,"unknown":true}"#,
            br#"{"version":2,"prewarm":true,"prew\u0061rm":false}"#,
            br#"{"version":2,"prewarm":0}"#,
            br#"{"version":2,"hang_reports":null}"#,
            b"\xef\xbb\xbf{\"version\":2}",
            b"\x80",
        ] {
            fs::write(&path, bytes)?;
            assert!(Settings::load(dir).is_err());
            assert!(Settings::default().write(dir).is_err());
            assert_eq!(fs::read(&path)?, bytes);
        }
        Ok(())
    }

    #[test]
    fn rejects_linked_and_non_regular_options() -> Result<()> {
        let temp = tempdir()?;
        let dir = temp.path();
        let original = dir.join("other");
        let path = dir.join(FILE);
        fs::write(&original, b"{}")?;
        symlink(&original, &path)?;
        assert!(Settings::default().write(dir).is_err());
        fs::remove_file(&path)?;
        fs::hard_link(&original, &path)?;
        assert!(Settings::load(dir).is_err());
        assert!(Settings::default().write(dir).is_err());
        fs::remove_file(&path)?;
        fs::create_dir(&path)?;
        assert!(Settings::load(dir).is_err());
        assert_eq!(fs::read(&original)?, b"{}");
        Ok(())
    }
}
