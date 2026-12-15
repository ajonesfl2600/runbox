//! Cross-user transport.
//!
//! GApplication's command-line IPC rides the per-user D-Bus session bus, so a request
//! from another uid (e.g. a confined agent account) cannot reach the owner's window
//! process. This adds a shared unix socket the primary listens on and any runbox-group
//! member can call, carrying the same invocations. The session bus stays the same-user
//! path; the socket is the cross-user fallback.
//!
//! Protocol (one line each way, fields split by US = 0x1f, no new deps):
//!   request:  arg0 US arg1 US ... \n
//!   response: code US stdout US stderr \n   (stdout/stderr escape \n and US)
//!
//! The socket lives at RUNBOX_SOCKET or /run/runbox/hub.sock. The directory is created
//! group-writable (runbox group, 0770) by tmpfiles; the socket is 0660. Only runbox-group
//! members can submit; requests still need the owner's Enter/attach to run.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;

pub const US: char = '\u{1f}';

pub fn socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("RUNBOX_SOCKET") {
        return PathBuf::from(p);
    }
    PathBuf::from("/run/runbox/hub.sock")
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace(US, "\\u")
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('u') => out.push(US),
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

/// Client side: send the args to the primary over the shared socket, get (code, out, err).
pub fn call(args: &[String]) -> Result<(i32, String, String), String> {
    let path = socket_path();
    let mut stream =
        UnixStream::connect(&path).map_err(|e| format!("connect {}: {e}", path.display()))?;
    let line = args.join(&US.to_string());
    writeln!(stream, "{line}").map_err(|e| format!("write: {e}"))?;
    stream.flush().map_err(|e| format!("flush: {e}"))?;
    let mut resp = String::new();
    BufReader::new(stream)
        .read_line(&mut resp)
        .map_err(|e| format!("read: {e}"))?;
    let mut parts = resp.trim_end_matches('\n').splitn(3, US);
    let code = parts.next().unwrap_or("1").parse::<i32>().unwrap_or(1);
    let out = unescape(parts.next().unwrap_or(""));
    let err = unescape(parts.next().unwrap_or(""));
    Ok((code, out, err))
}

/// True when the shared socket exists and accepts a connection (a primary is listening).
pub fn socket_live() -> bool {
    UnixStream::connect(socket_path()).is_ok()
}

/// Server side: bind the shared socket and serve invocations. `dispatch` runs on the GTK
/// main loop (the caller marshals it there) and returns (code, out, err) for the args.
/// Each connection is handled on its own thread; the dispatch closure must be Send +
/// callable from a worker (it marshals to the main loop internally).
pub fn serve<F>(dispatch: F) -> std::io::Result<()>
where
    F: Fn(Vec<String>) -> (i32, String, String) + Send + Sync + 'static,
{
    let path = socket_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::remove_file(&path); // stale socket from a dead primary
    let listener = UnixListener::bind(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o660));
    }
    let dispatch = std::sync::Arc::new(dispatch);
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(stream) = conn else { continue };
            let dispatch = dispatch.clone();
            std::thread::spawn(move || {
                let _ = handle_conn(stream, dispatch);
            });
        }
    });
    Ok(())
}

fn handle_conn<F>(stream: UnixStream, dispatch: std::sync::Arc<F>) -> std::io::Result<()>
where
    F: Fn(Vec<String>) -> (i32, String, String),
{
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let args: Vec<String> = line
        .trim_end_matches('\n')
        .split(US)
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let (code, out, err) = dispatch(args);
    let mut writer = stream;
    writeln!(writer, "{code}{US}{}{US}{}", escape(&out), escape(&err))?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_roundtrip() {
        let s = "a\nb\u{1f}c\\d";
        assert_eq!(unescape(&escape(s)), s);
    }

    #[test]
    fn socket_path_env_override() {
        // SAFETY: single-threaded test touching an env var no other thread reads here.
        unsafe { std::env::set_var("RUNBOX_SOCKET", "/tmp/rb-test.sock") };
        assert_eq!(socket_path(), PathBuf::from("/tmp/rb-test.sock"));
        unsafe { std::env::remove_var("RUNBOX_SOCKET") };
    }
}
