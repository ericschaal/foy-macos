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

pub const FILE: &str = "foy-fixes.json";
const MAX_SIZE: u64 = 4096;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Aa {
    #[default]
    Game,
    Taa,
    TaaShared,
    Fxaa,
    Smaa,
    Off,
}

impl<'de> Deserialize<'de> for Aa {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Accept only strings. Serde's enum representation would also allow
        // objects such as {"taa":null}, which the native launcher rejects.
        let name = String::deserialize(deserializer)?;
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

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Legacy {
    version: u8,
    aa: Aa,
    window: String,
    resolution: String,
}

impl Legacy {
    fn migrate(self) -> Result<Settings> {
        let dimension = |s: &str| {
            (3..=5).contains(&s.len())
                && !s.starts_with('0')
                && s.bytes().all(|n| n.is_ascii_digit())
        };
        let valid = self.resolution == "game"
            || self
                .resolution
                .split_once('x')
                .is_some_and(|(x, y)| dimension(x) && dimension(y));
        ensure!(
            valid && matches!(self.window.as_str(), "game" | "fullscreen" | "windowed"),
            "invalid legacy display options in {FILE}"
        );
        // Only AA survives migration. The game owns resolution and window mode.
        Ok(Settings {
            version: self.version,
            aa: self.aa,
            ..Settings::default()
        })
    }
}

impl Settings {
    pub fn validate_for(&self, controls: &[String]) -> Result<()> {
        for (enabled, control) in [
            (self.aa != Aa::Game, "aa"),
            (self.aa == Aa::TaaShared, "taa-shared"),
            (self.prewarm, "prewarm"),
            (self.hang_reports, "hang-reports"),
        ] {
            ensure!(
                !enabled || controls.iter().any(|name| name == control),
                "the selected app lacks {control} support. Reconvert it before enabling this option"
            );
        }
        Ok(())
    }

    fn decode(bytes: &[u8], legacy: bool) -> Result<Self> {
        // Struct deserialization also accepts positional arrays. The contract
        // requires a JSON object with unique keys (including escaped names).
        ensure!(
            bytes.iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'{'),
            "expected a JSON object in {FILE}"
        );
        let value = match serde_json::from_slice(bytes) {
            Ok(current) => current,
            Err(_) if legacy => serde_json::from_slice::<Legacy>(bytes)?.migrate()?,
            Err(err) => return Err(err).context("invalid foy-fixes.json"),
        };
        ensure!(value.version == 1, "unsupported {FILE} version");
        Ok(value)
    }

    pub fn load(directory: &Path, legacy: bool) -> Result<Self> {
        let dir = open_dir(directory)?;
        match read(&dir)? {
            Some(data) => Self::decode(&data, legacy),
            None => Ok(Self::default()),
        }
    }

    pub fn write(&self, directory: &Path) -> Result<()> {
        self.persist(directory, false)
    }

    pub fn write_legacy(&self, directory: &Path) -> Result<()> {
        self.validate_for(&["aa".to_owned()])?;
        self.persist(directory, true)
    }

    fn persist(&self, directory: &Path, legacy: bool) -> Result<()> {
        ensure!(self.version == 1, "unsupported {FILE} version");
        let dir = open_dir(directory)?;
        let before = read(&dir)?;
        if let Some(bytes) = &before
            && Self::decode(bytes, legacy)? == *self
        {
            return Ok(());
        }
        let mut staged = Builder::new()
            .prefix(".foy-settings-")
            .tempfile_in(directory)?;
        if legacy {
            // A rolled-back first-generation launcher still requires both keys.
            let record = Legacy {
                version: self.version,
                aa: self.aa,
                window: "game".into(),
                resolution: "game".into(),
            };
            serde_json::to_writer_pretty(&mut staged, &record)?;
        } else {
            serde_json::to_writer_pretty(&mut staged, self)?;
        }
        staged.write_all(b"\n")?;
        staged.as_file().sync_all()?;
        ensure!(read(&dir)? == before, "{FILE} changed while saving");
        let target = directory.join(FILE);
        if before.is_none() {
            staged.persist_noclobber(&target)?;
        } else {
            staged.persist(&target)?;
        }
        ensure!(
            Self::load(directory, legacy)? == *self,
            "could not verify {FILE}"
        );
        Ok(())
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
        Err(err) => return Err(err).context("opening foy-fixes.json"),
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
        Ok(Cli::try_parse_from(std::iter::once("foy").chain(options.iter().copied()))?.overrides)
    }

    #[test]
    fn switches_are_independent_and_reset_leaves_game_preferences_untouched() -> Result<()> {
        let temp = tempdir()?;
        let dir = temp.path();
        let game = dir.join("GraphicsSettings.json");
        fs::write(&game, r#"{"Antialiasing":1}"#)?;
        let defaults = Settings::load(dir, false)?;
        assert_eq!(defaults, Settings::default());
        assert!(!dir.join(FILE).exists());
        assert!(!args(&[])?.requested());
        let all = args(&["--aa", "taa", "--prewarm", "--hang-reports"])?;
        assert!(all.requested());
        let enabled = all.apply(defaults)?;
        enabled.write(dir)?;
        assert_eq!(Settings::load(dir, false)?, enabled);
        fs::write(&game, r#"{"Antialiasing":0,"other":27}"#)?;
        let one = args(&["--no-prewarm"])?.apply(enabled)?;
        assert_eq!(
            serde_json::to_value(one)?,
            json!({"version":1,"aa":"taa","hang_reports":true})
        );
        let only_aa = args(&["--no-hang-reports"])?.apply(one)?;
        only_aa.write(dir)?;
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(dir.join(FILE))?)?,
            json!({"version":1,"aa":"taa"})
        );
        let reset = args(&["--reset"])?;
        assert!(reset.requested());
        reset.apply(only_aa)?.write(dir)?;
        assert_eq!(Settings::load(dir, false)?, defaults);
        assert_eq!(
            fs::read_to_string(game)?,
            r#"{"Antialiasing":0,"other":27}"#
        );
        Ok(())
    }

    #[test]
    fn rejects_conflicts_and_requires_advertised_support() -> Result<()> {
        for flags in [
            &["--aa", "auto"][..],
            &["--reset", "--aa", "taa"],
            &["--prewarm", "--no-prewarm"],
            &["--no-hang-reports", "--hang-reports"],
            &["--reset", "--no-hang-reports"],
        ] {
            assert!(args(flags).is_err());
        }
        let defaults = Settings::default();
        defaults.validate_for(&[])?;
        for (flag, control) in [("--prewarm", "prewarm"), ("--hang-reports", "hang-reports")] {
            let option = args(&[flag])?.apply(defaults)?;
            assert!(option.validate_for(&[]).is_err());
            option.validate_for(&[control.into()])?;
        }
        let shared = args(&["--aa", "taa-shared"])?.apply(defaults)?;
        assert!(shared.validate_for(&["aa".into()]).is_err());
        shared.validate_for(&["aa".into(), "taa-shared".into()])?;
        for aa in ["game", "taa", "taa-shared", "smaa", "fxaa", "off"] {
            let option = args(&["--aa", aa])?.apply(defaults)?;
            let raw = serde_json::to_vec(&option)?;
            assert_eq!(Settings::decode(&raw, false)?, option);
            assert_eq!(serde_json::to_value(option)?["aa"], aa);
        }
        Ok(())
    }

    #[test]
    fn malformed_records_are_never_overwritten() -> Result<()> {
        let temp = tempdir()?;
        let dir = temp.path();
        let path = dir.join(FILE);
        let mut valid = br#"{"version":1,"a\u0061":"t\u0061a"}"#.to_vec();
        valid.resize(4096, b' ');
        fs::write(&path, &valid)?;
        let aa = Settings::load(dir, false)?;
        assert_eq!(aa.aa, Aa::Taa);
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
            assert!(Settings::load(dir, false).is_err());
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
        assert!(Settings::load(dir, false).is_err());
        assert!(Settings::default().write(dir).is_err());
        fs::remove_file(&path)?;
        fs::create_dir(&path)?;
        assert!(Settings::load(dir, true).is_err());
        assert_eq!(fs::read(&original)?, b"{}");
        Ok(())
    }

    #[test]
    fn migration_keeps_aa_and_rollback_preserves_the_old_schema() -> Result<()> {
        let temp = tempdir()?;
        let dir = temp.path();
        let path = dir.join(FILE);
        let mut legacy =
            json!({"version":1,"aa":"taa","resolution":"1600x900","window":"windowed"});
        fs::write(&path, legacy.to_string())?;
        assert!(Settings::load(dir, false).is_err());
        assert!(Settings::default().write(dir).is_err());
        let migrated = Settings::load(dir, true)?;
        assert_eq!(
            serde_json::to_value(migrated)?,
            json!({"version":1,"aa":"taa"})
        );
        assert!(
            args(&["--prewarm"])?
                .apply(migrated)?
                .write_legacy(dir)
                .is_err()
        );
        Settings::default().write_legacy(dir)?;
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(&path)?)?,
            json!({"version":1,"aa":"game","resolution":"game","window":"game"})
        );
        for bad in ["640x0", "0x900", "100x100000", "0100x999", "1920x1080x32"] {
            legacy["resolution"] = json!(bad);
            fs::write(&path, legacy.to_string())?;
            assert!(Settings::load(dir, true).is_err());
        }
        Ok(())
    }
}
