//! What the person chose for every transfer of this computer, kept between
//! runs: the port, whether the router is asked to open it, and when a send
//! stops being offered.
//!
//! The window shows them under Settings, and the terminal goes by them too.
//! An option of the terminal, or a variable such as `CARRICK_PORT`, goes
//! before what is saved here. They live in `carrick.choices` in Carrick's
//! data folder, one `name=value` per line. Out of the box, and for any line
//! that is missing or makes no sense, Carrick does what it did before there
//! was anything to choose. What is chosen holds for the transfers started
//! after, not for those already running.

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::home::Home;

/// The ports that can be chosen: those below are for the system's services.
pub const PORTS: std::ops::RangeInclusive<u16> = 1024..=65535;

/// The port offered first when the person chooses to set one.
pub const FIRST_PORT: u16 = 47820;

/// When a send stops being offered by itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Expiry {
    #[default]
    Never,
    /// An hour after it was ready.
    Hour,
    /// 24 hours after it was ready.
    Day,
    /// Once someone has everything.
    FirstCopy,
}

impl Expiry {
    pub const ALL: [Expiry; 4] = [Expiry::Never, Expiry::Hour, Expiry::Day, Expiry::FirstCopy];

    /// How it is saved, and written in the terminal.
    pub fn name(self) -> &'static str {
        match self {
            Expiry::Never => "never",
            Expiry::Hour => "1h",
            Expiry::Day => "24h",
            Expiry::FirstCopy => "first-copy",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.name() == name.trim())
    }

    /// How long it is offered, in seconds, when that is what ends it.
    pub fn seconds(self) -> Option<u64> {
        match self {
            Expiry::Hour => Some(60 * 60),
            Expiry::Day => Some(24 * 60 * 60),
            Expiry::Never | Expiry::FirstCopy => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choices {
    /// The UDP port transfers listen on; None: a random one each time.
    pub port: Option<u16>,
    /// Whether the router is asked to open the port (UPnP, PCP, NAT-PMP).
    pub upnp: bool,
    pub expires: Expiry,
    /// Whether the person who sends is asked before anyone receives.
    pub approve: bool,
}

impl Default for Choices {
    fn default() -> Self {
        Self { port: None, upnp: true, expires: Expiry::Never, approve: false }
    }
}

impl Choices {
    fn file(home: &Home) -> PathBuf {
        home.root().join("carrick.choices")
    }

    pub fn read(home: &Home) -> Self {
        let mut choices = Self::default();
        let Ok(text) = std::fs::read_to_string(Self::file(home)) else { return choices };
        for line in text.lines() {
            let Some((name, value)) = line.split_once('=') else { continue };
            let value = value.trim();
            match name.trim() {
                "port" => choices.port = value.parse().ok().filter(|p| PORTS.contains(p)),
                "upnp" => choices.upnp = value != "off",
                "approve" => choices.approve = value == "on",
                "expires" => choices.expires = Expiry::parse(value).unwrap_or_default(),
                _ => {}
            }
        }
        choices
    }

    /// Saves them so that a crash leaves either the old ones or the new.
    pub fn write(&self, home: &Home) -> Result<()> {
        let text = format!(
            "port={}\nupnp={}\nexpires={}\napprove={}\n",
            self.port.map_or_else(|| "auto".to_string(), |p| p.to_string()),
            if self.upnp { "on" } else { "off" },
            self.expires.name(),
            if self.approve { "on" } else { "off" }
        );
        let path = Self::file(home);
        let tmp = path.with_extension("choices.tmp");
        std::fs::write(&tmp, text).with_context(|| format!("write {}", tmp.display()))?;
        std::fs::rename(&tmp, &path).with_context(|| format!("replace {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_are_kept_and_nonsense_leaves_things_as_they_were() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path()).unwrap();
        assert_eq!(Choices::read(&home), Choices { port: None, upnp: true, expires: Expiry::Never, approve: false });
        for expires in Expiry::ALL {
            let chosen = Choices { port: Some(41641), upnp: false, expires, approve: true };
            chosen.write(&home).unwrap();
            assert_eq!(Choices::read(&home), chosen);
        }
        Choices::default().write(&home).unwrap();
        assert_eq!(Choices::read(&home), Choices::default());
        for odd in ["port=80\n", "port=70000\n", "port=\n", "upnp=perhaps\n", "expires=tomorrow\n", "\u{0}\u{1}"] {
            std::fs::write(Choices::file(&home), odd).unwrap();
            assert_eq!(Choices::read(&home), Choices::default(), "{odd:?}");
        }
    }
}
