//! JavaScript shell support via an external `mongosh` process.
//!
//! The script is executed with `mongosh --quiet --eval`, which prints the
//! value of the last expression the same way the interactive shell does.
//!
//! The connection string (with the password) is never put on the command
//! line, where any local user could read it with `ps`: it is handed over in
//! an environment variable, which only the same user (and root) can read,
//! and mongosh connects with `connect(process.env…)` from a first `--eval`.
//! The user's script itself is still passed as an argument, because only
//! `--eval` understands shell helpers such as `use` and `show`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

#[derive(Debug, Clone)]
pub struct ShellOutput {
    pub stdout: String,
    pub stderr: String,
    pub success: bool,
    pub elapsed: Duration,
}

/// Locate a `mongosh` executable: `$MORGOTHSTUDIO_MONGOSH`, then `PATH`, then
/// common install locations.
pub fn find_mongosh() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("MORGOTHSTUDIO_MONGOSH") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let exe = if cfg!(windows) { "mongosh.exe" } else { "mongosh" };
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(exe);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let extra: &[&str] = if cfg!(windows) {
        &[r"C:\Program Files\mongosh\mongosh.exe"]
    } else {
        &["/usr/local/bin/mongosh", "/opt/homebrew/bin/mongosh", "/usr/bin/mongosh", "/snap/bin/mongosh"]
    };
    extra.iter().map(PathBuf::from).find(|p| p.is_file())
}

/// Replace the database path segment of a connection string.
pub fn uri_with_db(uri: &str, db: &str) -> String {
    if db.is_empty() {
        return uri.to_string();
    }
    let Some((scheme, rest)) = uri.split_once("://") else {
        return uri.to_string();
    };
    let (main, query) = match rest.split_once('?') {
        Some((m, q)) => (m, Some(q)),
        None => (rest, None),
    };
    let authority = main.split_once('/').map(|(a, _)| a).unwrap_or(main);
    let mut out = format!("{scheme}://{authority}/{}", crate::connection::percent_encode(db));
    if let Some(q) = query {
        out.push('?');
        out.push_str(q);
    }
    out
}

/// Environment variable that carries the connection string to mongosh.
const URI_ENV: &str = "MORGOTHSTUDIO_MONGOSH_URI";

/// Arguments for mongosh, without any secret in them.
fn mongosh_args(script: &str) -> Vec<String> {
    vec![
        "--quiet".into(),
        "--norc".into(),
        "--nodb".into(),
        "--eval".into(),
        format!("db = connect(process.env.{URI_ENV}); delete process.env.{URI_ENV}; undefined"),
        "--eval".into(),
        script.to_string(),
    ]
}

/// Run a script and capture its output. Dropping the future kills mongosh.
pub async fn run_mongosh(mongosh: &Path, uri: &str, db: &str, script: &str, timeout: Duration) -> Result<ShellOutput> {
    let start = Instant::now();
    let uri = zeroize::Zeroizing::new(uri_with_db(uri, db));
    let mut cmd = tokio::process::Command::new(mongosh);
    cmd.args(mongosh_args(script)).env(URI_ENV, uri.as_str());
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    cmd.env("NO_COLOR", "1").env("MONGOSH_NO_UPDATE_CHECK", "1");
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let child = cmd.spawn().with_context(|| format!("starting {}", mongosh.display()))?;
    let out = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| anyhow::anyhow!("script timed out after {:?}", timeout))??;
    Ok(ShellOutput {
        stdout: strip_ansi(&String::from_utf8_lossy(&out.stdout)),
        stderr: strip_ansi(&String::from_utf8_lossy(&out.stderr)),
        success: out.status.success(),
        elapsed: start.elapsed(),
    })
}

pub async fn mongosh_version(mongosh: &Path) -> Option<String> {
    let out = tokio::process::Command::new(mongosh)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .await
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if n.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_in_uri() {
        assert_eq!(uri_with_db("mongodb://h:1/?tls=true", "app"), "mongodb://h:1/app?tls=true");
        assert_eq!(uri_with_db("mongodb://u:p@h:1/old", "new"), "mongodb://u:p@h:1/new");
        assert_eq!(uri_with_db("mongodb://h", "x"), "mongodb://h/x");
    }

    #[test]
    fn uri_never_on_command_line() {
        let args = mongosh_args("db.x.find()");
        assert!(args.iter().all(|a| !a.contains("mongodb://")));
        assert_eq!(args.last().unwrap(), "db.x.find()");
    }

    #[test]
    fn ansi() {
        assert_eq!(strip_ansi("\u{1b}[32mok\u{1b}[0m"), "ok");
    }
}
