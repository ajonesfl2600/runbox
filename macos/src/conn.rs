//! The ssh link to the workstation. One ControlMaster connection is
//! reused for the `runbox --attach-list` polls; each attach runs in its own pty.
//!
//! Key auth only, BatchMode: no password prompts, no agent forwarding surprises. The
//! key lives in ~/.ssh or the keychain, never in the repo or config.

use std::process::{Command, Output};

use crate::config::Config;

/// A waiting request as the workstation reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub opened_at: u64,
    pub command: String,
}

/// A stable ControlPath so every poll reuses one master connection.
fn control_path() -> String {
    let dir = dirs::home_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("Library/Application Support/runbox");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("cm-%r@%h:%p").display().to_string()
}

/// The shared ssh options: one reused master, key auth, no interactive prompts.
fn ssh_opts(cfg: &Config) -> Vec<String> {
    vec![
        "-o".into(),
        "BatchMode=yes".into(),
        "-o".into(),
        "ControlMaster=auto".into(),
        "-o".into(),
        format!("ControlPath={}", control_path()),
        "-o".into(),
        "ControlPersist=60m".into(),
        "-o".into(),
        "ServerAliveInterval=15".into(),
        "-o".into(),
        "ServerAliveCountMax=3".into(),
        "-o".into(),
        "ConnectTimeout=8".into(),
        cfg.destination(),
    ]
}

fn run_ssh(cfg: &Config, remote_args: &[&str]) -> Result<Output, String> {
    let mut cmd = Command::new("ssh");
    cmd.args(ssh_opts(cfg)).args(remote_args);
    cmd.output().map_err(|e| format!("ssh: {e}"))
}

/// Poll the waiting requests. `runbox --attach-list` returns only waiting requests,
/// each `id\topened_at\tescaped-command`, which is exactly the set the Mac shows.
pub fn list(cfg: &Config) -> Result<Vec<Request>, String> {
    let out = run_ssh(cfg, &["runbox", "--attach-list"])?;
    if !out.status.success() {
        return Err(format!(
            "runbox --attach-list exited {}: {}",
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut reqs = Vec::new();
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let Some(id) = parts.next() else { continue };
        let Some(opened) = parts.next() else { continue };
        let Some(cmd) = parts.next() else { continue };
        let Ok(opened_at) = opened.parse::<u64>() else {
            continue;
        };
        reqs.push(Request {
            id: id.to_string(),
            opened_at,
            command: unescape_line(cmd),
        });
    }
    Ok(reqs)
}

/// The argv that answers a request from a terminal on the workstation. `-t` forces a
/// pty so sudo prompts and the confirm work; an edited command goes via --command-file.
pub fn attach_argv(cfg: &Config, id: &str, command_file: Option<&str>) -> Vec<String> {
    let mut argv = vec!["ssh".to_string(), "-t".to_string()];
    argv.extend(ssh_opts(cfg));
    argv.push("runbox".into());
    argv.push("--attach".into());
    argv.push(id.to_string());
    if let Some(path) = command_file {
        argv.push("--command-file".into());
        argv.push(path.to_string());
    }
    argv
}

/// Mirror of the workstation's escape_line inverse (runbox src/main.rs unescape_line).
fn unescape_line(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescape_roundtrip() {
        assert_eq!(unescape_line("echo a\\nb\\tc\\\\d"), "echo a\nb\tc\\d");
        assert_eq!(unescape_line("plain"), "plain");
        assert_eq!(unescape_line("trail\\"), "trail\\");
    }

    #[test]
    fn attach_argv_has_tty_and_id() {
        let cfg = Config::default();
        let argv = attach_argv(&cfg, "req1", None);
        assert!(argv.contains(&"-t".to_string()));
        assert!(argv.contains(&"--attach".to_string()));
        assert!(argv.contains(&"req1".to_string()));
        assert!(!argv.contains(&"--command-file".to_string()));
    }

    #[test]
    fn attach_argv_carries_command_file() {
        let cfg = Config::default();
        let argv = attach_argv(&cfg, "req1", Some("/tmp/edited"));
        let i = argv.iter().position(|a| a == "--command-file").unwrap();
        assert_eq!(argv[i + 1], "/tmp/edited");
    }
}
