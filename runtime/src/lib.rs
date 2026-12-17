//! Native startup, optional settings panel and persistent renderer options.
pub mod launcher;
pub mod options;

use anyhow::{Result, ensure};

#[derive(Clone, Copy, Debug)]
pub struct Player<'a> {
    pub product: &'a str,
    pub executable: &'a str,
    pub identifier: &'a str,
    pub steam_id: &'a str,
}

impl Player<'_> {
    pub fn log_directory(&self) -> String {
        format!("UnityPort-{}", self.identifier)
    }

    pub fn validate(&self) -> Result<()> {
        for name in [self.product, self.executable] {
            ensure!(
                !matches!(name, "" | "." | "..")
                    && !name.contains(['/', '\\'])
                    && !name.chars().any(char::is_control),
                "expected a single player name, got {name:?}"
            );
        }
        ensure!(
            !self.identifier.is_empty()
                && self.log_directory().len() <= 255
                && !self.identifier.starts_with('.')
                && self
                    .identifier
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-')),
            "invalid player bundle identifier"
        );
        ensure!(
            self.steam_id
                .parse::<u32>()
                .is_ok_and(|id| id > 0 && id.to_string() == self.steam_id),
            "invalid Steam app ID"
        );
        Ok(())
    }
}
