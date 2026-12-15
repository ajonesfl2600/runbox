//! Config for the macOS client. One host to reach the workstation.
//!
//! Lives at `~/Library/Application Support/runbox/config.toml`. Only the host is
//! required; everything else has a sensible default. The ssh key stays in ~/.ssh or
//! the keychain, never here.

use std::path::PathBuf;

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(default)]
pub struct Config {
    /// The workstation's Tailscale name (or any ssh host alias).
    pub host: String,
    /// The login on the workstation that owns the runbox requests.
    pub user: String,
    /// Seconds between `runbox --list` polls.
    pub poll_secs: u64,
    /// Seconds between quiet reconnect attempts while offline.
    pub retry_secs: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            host: "devdesktop.tail472a26.ts.net".to_string(),
            user: "ajones".to_string(),
            poll_secs: 2,
            retry_secs: 10,
        }
    }
}

pub fn path() -> PathBuf {
    let base = dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Library/Application Support/runbox");
    base.join("config.toml")
}

/// Load the config, falling back to defaults when the file is absent. A present but
/// broken file is an error the app shows, not a silent default.
pub fn load() -> Result<Config, String> {
    let p = path();
    match std::fs::read_to_string(&p) {
        Ok(text) => toml::from_str(&text).map_err(|e| format!("{}: {e}", p.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

impl Config {
    /// `user@host` for ssh.
    pub fn destination(&self) -> String {
        format!("{}@{}", self.user, self.host)
    }
}
