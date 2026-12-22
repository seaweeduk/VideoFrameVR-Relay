//! The window's appearance and tray settings. The headless core never reads them.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// How the program lives on the desktop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Living {
    /// A tray icon; closing the window keeps the program running.
    #[default]
    InTray,
    /// No tray icon; closing the window quits.
    PlainWindow,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "rune::ColorScheme", rename_all = "snake_case")]
enum Appearance {
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub living: Living,
    #[serde(with = "Appearance")]
    pub appearance: rune::ColorScheme,
}

/// Where the settings are kept.
pub struct SettingsFile {
    path: PathBuf,
}

impl SettingsFile {
    pub fn new(folder: &Path) -> SettingsFile {
        SettingsFile {
            path: folder.join("window.json"),
        }
    }

    /// The saved settings, or the defaults when there are none or they can't be read.
    pub fn load(&self) -> Settings {
        match fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                eprintln!("relay: ignoring damaged {}: {e}", self.path.display());
                Settings::default()
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Settings::default(),
            Err(e) => {
                eprintln!("relay: can't read {}: {e}", self.path.display());
                Settings::default()
            }
        }
    }

    pub fn save(&self, settings: &Settings) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(settings).map_err(io::Error::other)?;
        let temp = self.path.with_extension("json.tmp");
        fs::write(&temp, bytes)?;
        fs::rename(&temp, &self.path)
    }
}
