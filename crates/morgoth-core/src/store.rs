//! Persistence of connection profiles and settings.
//!
//! Profiles live in `connections.json` inside the platform config directory:
//! - Linux/BSD: `$XDG_CONFIG_HOME/morgothstudio` (`~/.config/morgothstudio`)
//! - macOS: `~/Library/Application Support/org.MorgothStudio.MorgothStudio`
//! - Windows: `%APPDATA%\MorgothStudio\MorgothStudio\config`
//!
//! Passwords are only stored when the user ticks "save password", in a
//! separate `secrets.json` that is created with owner-only permissions on
//! Unix systems. It is NOT encrypted.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::connection::ConnectionProfile;

pub fn config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("MORGOTHSTUDIO_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    directories::ProjectDirs::from("org", "MorgothStudio", "MorgothStudio")
        .map(|d| d.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from(".morgothstudio"))
}

/// The project was called MorgothDB before; carry saved connections over once.
fn migrate_legacy_dir(new_dir: &Path) {
    if std::env::var_os("MORGOTHSTUDIO_CONFIG_DIR").is_some() || new_dir.join("connections.json").exists() {
        return;
    }
    let Some(old) = directories::ProjectDirs::from("org", "MorgothDB", "MorgothDB").map(|d| d.config_dir().to_path_buf()) else {
        return;
    };
    if old == new_dir || !old.join("connections.json").exists() {
        return;
    }
    if std::fs::create_dir_all(new_dir).is_err() {
        return;
    }
    for name in ["connections.json", "secrets.json"] {
        let from = old.join(name);
        if from.exists() {
            let _ = std::fs::copy(&from, new_dir.join(name));
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ProfilesFile {
    version: u32,
    connections: Vec<ConnectionProfile>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct SecretsFile {
    passwords: HashMap<Uuid, String>,
}

pub struct ProfileStore {
    dir: PathBuf,
}

impl ProfileStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn default_location() -> Self {
        let dir = config_dir();
        migrate_legacy_dir(&dir);
        Self::new(dir)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn profiles_path(&self) -> PathBuf {
        self.dir.join("connections.json")
    }

    fn secrets_path(&self) -> PathBuf {
        self.dir.join("secrets.json")
    }

    pub fn load(&self) -> Result<Vec<ConnectionProfile>> {
        let path = self.profiles_path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        let file: ProfilesFile = serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        let secrets = self.load_secrets();
        Ok(file
            .connections
            .into_iter()
            .map(|mut p| {
                if p.save_password
                    && let Some(pw) = secrets.passwords.get(&p.id)
                {
                    p.password = pw.clone();
                }
                p
            })
            .collect())
    }

    fn load_secrets(&self) -> SecretsFile {
        std::fs::read_to_string(self.secrets_path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, profiles: &[ConnectionProfile]) -> Result<()> {
        std::fs::create_dir_all(&self.dir).with_context(|| format!("creating {}", self.dir.display()))?;
        let file = ProfilesFile {
            version: 1,
            connections: profiles.to_vec(),
        };
        write_atomic(&self.profiles_path(), serde_json::to_string_pretty(&file)?.as_bytes(), false)?;

        let secrets = SecretsFile {
            passwords: profiles
                .iter()
                .filter(|p| p.save_password && !p.password.is_empty())
                .map(|p| (p.id, p.password.clone()))
                .collect(),
        };
        if secrets.passwords.is_empty() {
            let _ = std::fs::remove_file(self.secrets_path());
        } else {
            write_atomic(&self.secrets_path(), serde_json::to_string_pretty(&secrets)?.as_bytes(), true)?;
        }
        Ok(())
    }
}

fn write_atomic(path: &Path, data: &[u8], private: bool) -> Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = private;
        use std::io::Write;
        let mut f = opts.open(&tmp).with_context(|| format!("writing {}", tmp.display()))?;
        f.write_all(data)?;
        f.sync_all().ok();
    }
    std::fs::rename(&tmp, path).with_context(|| format!("renaming to {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_and_load() {
        let dir = std::env::temp_dir().join(format!("morgoth-store-{}", Uuid::new_v4()));
        let store = ProfileStore::new(&dir);
        assert!(store.load().unwrap().is_empty());
        let a = ConnectionProfile {
            name: "a".into(),
            password: "secret".into(),
            save_password: true,
            ..Default::default()
        };
        let b = ConnectionProfile {
            name: "b".into(),
            password: "nope".into(),
            save_password: false,
            ..Default::default()
        };
        store.save(&[a.clone(), b.clone()]).unwrap();
        let raw = std::fs::read_to_string(dir.join("connections.json")).unwrap();
        assert!(!raw.contains("secret") && !raw.contains("nope"));
        let loaded = store.load().unwrap();
        assert_eq!(loaded[0].password, "secret");
        assert_eq!(loaded[1].password, "");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("secrets.json")).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0);
        }
        std::fs::remove_dir_all(dir).ok();
    }
}
