//! Persistent renderer options shared by the CLI and the native launcher.
//! Callers hold the launcher's directory lock across a read-modify-write.
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use clap::{Args, ValueEnum};
use rustix::{
    fs::{Mode, OFlags, open, openat},
    io::Errno,
};
use serde::{Deserialize, Deserializer, Serialize};
use tempfile::Builder;

pub const CONTROLS: &[&str] = &[
    "aa",
    "prewarm",
    "prepare-shaders",
    "automatic-prewarm",
    "hang-reports",
    "metalfx",
];
pub const FILE: &str = "unity-port-fixes.json";
const MAX_SIZE: u64 = 4096;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Aa {
    #[default]
    Game,
    Fxaa,
    Smaa,
    /// SMAA and MetalFX Spatial at 75% render scale.
    Metalfx,
    Off,
}

impl<'de> Deserialize<'de> for Aa {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Accept only strings. Serde's enum representation would also allow
        // objects such as {"metalfx":null}, which the native launcher rejects.
        let name = String::deserialize(deserializer)?;
        // Preserve the other switches when upgrading a player with retired AA settings.
        if matches!(name.as_str(), "taa" | "taa-shared") {
            return Ok(Self::Smaa);
        }
        Self::from_str(&name, false).map_err(serde::de::Error::custom)
    }
}

#[derive(Args, Default, Debug)]
pub struct Overrides {
    /// Override anti-aliasing. Use game to follow the graphics menu.
    #[arg(long, value_enum)]
    pub aa: Option<Aa>,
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
    /// Restore the game defaults and disable all optional settings.
    #[arg(long, conflicts_with_all = ["aa", "prewarm", "no_prewarm", "hang_reports", "no_hang_reports"])]
    reset: bool,
}

impl Overrides {
    fn changes(&self) -> bool {
        self.aa.is_some()
            || self.prewarm
            || self.no_prewarm
            || self.hang_reports
            || self.no_hang_reports
    }

    pub fn requested(&self) -> bool {
        self.reset || self.changes()
    }

    pub fn apply(&self, mut base: Settings) -> Result<Settings> {
        if self.reset {
            ensure!(!self.changes(), "use --reset on its own");
            return Ok(Settings::default());
        }
        ensure!(
            !(self.prewarm && self.no_prewarm),
            "conflicting prewarm options"
        );
        ensure!(
            !(self.hang_reports && self.no_hang_reports),
            "conflicting hang report options"
        );
        if let Some(aa) = self.aa {
            base.aa = aa;
        }
        if self.prewarm || self.no_prewarm {
            base.prewarm = self.prewarm;
        }
        if self.hang_reports || self.no_hang_reports {
            base.hang_reports = self.hang_reports;
        }
        Ok(base)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    version: u8,
    pub aa: Aa,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prewarm: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hang_reports: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 1,
            aa: Aa::Game,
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
        ensure!(value.version == 1, "unsupported {FILE} version");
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
        ensure!(self.version == 1, "unsupported {FILE} version");
        let dir = open_dir(directory)?;
        let before = read(&dir)?;
        if let Some(bytes) = &before
            && Self::decode(bytes)? == *self
        {
            // An older player still interprets the retired names literally.
            if self.aa != Aa::Smaa
                || serde_json::from_slice::<serde_json::Value>(bytes)?["aa"] == "smaa"
            {
                return Ok(false);
            }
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
        let all = args(&["--aa", "metalfx", "--prewarm", "--hang-reports"])?;
        assert!(all.requested());
        let enabled = all.apply(defaults)?;
        enabled.write(dir)?;
        assert_eq!(Settings::load(dir)?, enabled);
        fs::write(&game, r#"{"Antialiasing":0,"other":27}"#)?;
        let one = args(&["--no-prewarm"])?.apply(enabled)?;
        assert_eq!(
            serde_json::to_value(one)?,
            json!({"version":1,"aa":"metalfx","hang_reports":true})
        );
        let only_aa = args(&["--no-hang-reports"])?.apply(one)?;
        only_aa.write(dir)?;
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(dir.join(FILE))?)?,
            json!({"version":1,"aa":"metalfx"})
        );
        let reset = args(&["--reset"])?;
        assert!(reset.requested());
        reset.apply(only_aa)?.write(dir)?;
        assert_eq!(Settings::load(dir)?, defaults);
        assert_eq!(
            fs::read_to_string(game)?,
            r#"{"Antialiasing":0,"other":27}"#
        );
        Ok(())
    }

    #[test]
    fn rejects_conflicts_and_round_trips_all_aa_modes() -> Result<()> {
        for flags in [
            &["--aa", "auto"][..],
            &["--aa", "taa"],
            &["--aa", "taa-shared"],
            &["--reset", "--aa", "metalfx"],
            &["--prewarm", "--no-prewarm"],
            &["--no-hang-reports", "--hang-reports"],
            &["--reset", "--no-hang-reports"],
        ] {
            assert!(args(flags).is_err());
        }
        let defaults = Settings::default();
        for aa in ["game", "metalfx", "smaa", "fxaa", "off"] {
            let option = args(&["--aa", aa])?.apply(defaults)?;
            let raw = serde_json::to_vec(&option)?;
            assert_eq!(Settings::decode(&raw)?, option);
            assert_eq!(serde_json::to_value(option)?["aa"], aa);
        }
        Ok(())
    }

    #[test]
    fn malformed_records_are_never_overwritten() -> Result<()> {
        let temp = tempdir()?;
        let dir = temp.path();
        let path = dir.join(FILE);
        let mut valid = br#"{"version":1,"a\u0061":"met\u0061lfx"}"#.to_vec();
        valid.resize(4096, b' ');
        fs::write(&path, &valid)?;
        let aa = Settings::load(dir)?;
        assert_eq!(aa.aa, Aa::Metalfx);
        aa.write(dir)?;
        assert_eq!(fs::read(&path)?, valid);
        valid.push(b' ');
        for bytes in [
            &valid[..],
            br#"{}"#,
            br#"[1,"game"]"#,
            br#"{"version":true,"aa":"game"}"#,
            br#"{"version":1.0,"aa":"game"}"#,
            br#"{"version":2,"aa":"game"}"#,
            br#"{"version":1,"aa":{"game":null}}"#,
            br#"{"version":1,"aa":"game","a\u0061":"off"}"#,
            br#"{"version":1,"aa":"game","unknown":true}"#,
            br#"{"version":1,"aa":"game","prewarm":true,"prew\u0061rm":false}"#,
            br#"{"version":1,"aa":"game","prewarm":0}"#,
            br#"{"version":1,"aa":"game","hang_reports":null}"#,
            b"\xef\xbb\xbf{\"version\":1,\"aa\":\"game\"}",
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
