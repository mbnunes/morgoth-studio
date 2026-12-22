//! Persistence of connection profiles and settings.
//!
//! Profiles live in `connections.json` inside the platform config directory:
//! - Linux/BSD: `$XDG_CONFIG_HOME/morgothstudio` (`~/.config/morgothstudio`)
//! - macOS: `~/Library/Application Support/org.MorgothStudio.MorgothStudio`
//! - Windows: `%APPDATA%\MorgothStudio\MorgothStudio\config`
//!
//! `connections.json` never contains passwords: saved passwords live in the
//! OS credential store or in the encrypted vault (see [`crate::secrets`]).
//! On Unix the directory is kept at mode 0700 and the files at 0600.
//!
//! Versions up to 0.1.0 kept saved passwords in a plain-text `secrets.json`;
//! [`ProfileStore::legacy_secrets`] reads it once so the app can move them to
//! a safe store, then [`ProfileStore::remove_legacy_secrets`] wipes it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::connection::ConnectionProfile;
use crate::password::Password;

pub fn config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("MORGOTHSTUDIO_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    directories::ProjectDirs::from("org", "MorgothStudio", "MorgothStudio")
        .map(|d| d.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from(".morgothstudio"))
}

fn legacy_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("org", "MorgothDB", "MorgothDB").map(|d| d.config_dir().to_path_buf())
}

/// The project was called MorgothDB before; carry saved connections over once.
fn migrate_legacy_dir(new_dir: &Path) {
    if std::env::var_os("MORGOTHSTUDIO_CONFIG_DIR").is_some() || new_dir.join("connections.json").exists() {
        return;
    }
    let Some(old) = legacy_dir() else {
        return;
    };
    if old == new_dir || !old.join("connections.json").exists() {
        return;
    }
    if create_private_dir(new_dir).is_err() {
        return;
    }
    for name in ["connections.json", "secrets.json"] {
        let from = old.join(name);
        if from.exists() {
            let to = new_dir.join(name);
            if std::fs::copy(&from, &to).is_ok() {
                restrict_file(&to);
            }
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ProfilesFile {
    version: u32,
    connections: Vec<ConnectionProfile>,
}

#[derive(Default, Deserialize)]
struct LegacySecretsFile {
    passwords: HashMap<Uuid, String>,
}

/// Profiles read from disk.
pub struct Loaded {
    pub profiles: Vec<ConnectionProfile>,
    /// Profiles whose saved URI still contained a password. It was moved to
    /// `password`; the caller must store it safely and save the profiles again.
    pub uri_passwords: Vec<Uuid>,
}

pub struct ProfileStore {
    dir: PathBuf,
    /// Also clean up the pre-rename `MorgothDB` directory (default location only).
    legacy_dir: Option<PathBuf>,
}

impl ProfileStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            legacy_dir: None,
        }
    }

    pub fn default_location() -> Self {
        let dir = config_dir();
        migrate_legacy_dir(&dir);
        let legacy_dir = if std::env::var_os("MORGOTHSTUDIO_CONFIG_DIR").is_none() {
            legacy_dir().filter(|d| *d != dir)
        } else {
            None
        };
        Self { dir, legacy_dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn vault_path(&self) -> PathBuf {
        self.dir.join("vault.json")
    }

    fn profiles_path(&self) -> PathBuf {
        self.dir.join("connections.json")
    }

    fn legacy_secret_paths(&self) -> Vec<PathBuf> {
        let mut v = vec![self.dir.join("secrets.json")];
        if let Some(old) = &self.legacy_dir {
            v.push(old.join("secrets.json"));
        }
        v
    }

    pub fn load(&self) -> Result<Loaded> {
        // Tighten permissions left by older versions (0755 / 0644).
        if self.dir.is_dir() {
            restrict_dir(&self.dir);
        }
        let path = self.profiles_path();
        if !path.exists() {
            return Ok(Loaded {
                profiles: Vec::new(),
                uri_passwords: Vec::new(),
            });
        }
        restrict_file(&path);
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        let file: ProfilesFile = serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        let mut uri_passwords = Vec::new();
        let profiles = file
            .connections
            .into_iter()
            .map(|mut p| {
                if p.take_uri_password() {
                    p.save_password = true;
                    uri_passwords.push(p.id);
                }
                p
            })
            .collect();
        Ok(Loaded { profiles, uri_passwords })
    }

    /// Passwords saved in plain text by older versions, if any.
    pub fn legacy_secrets(&self) -> HashMap<Uuid, Password> {
        let mut out = HashMap::new();
        for path in self.legacy_secret_paths() {
            if let Some(file) = std::fs::read_to_string(&path)
                .ok()
                .and_then(|t| serde_json::from_str::<LegacySecretsFile>(&t).ok())
            {
                for (id, pw) in file.passwords {
                    out.entry(id).or_insert_with(|| Password::new(pw));
                }
            }
        }
        out
    }

    /// Overwrite and delete the plain-text secrets files of older versions.
    pub fn remove_legacy_secrets(&self) -> Result<()> {
        for path in self.legacy_secret_paths() {
            if let Ok(meta) = std::fs::metadata(&path) {
                let zeros = vec![0u8; meta.len() as usize];
                let _ = std::fs::write(&path, &zeros);
                std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
            }
        }
        Ok(())
    }

    /// Write the profiles. Passwords are never included, and a password typed
    /// inside a connection string is stripped from it.
    pub fn save(&self, profiles: &[ConnectionProfile]) -> Result<()> {
        create_private_dir(&self.dir)?;
        let connections = profiles
            .iter()
            .map(|p| {
                let mut p = p.clone();
                p.take_uri_password();
                p
            })
            .collect();
        let file = ProfilesFile { version: 1, connections };
        write_atomic(&self.profiles_path(), serde_json::to_string_pretty(&file)?.as_bytes(), true)
    }
}

/// Create `dir` (and parents) and make it accessible to the owner only.
pub(crate) fn create_private_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    restrict_dir(dir);
    Ok(())
}

fn restrict_dir(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(m) = std::fs::metadata(dir)
            && m.permissions().mode() & 0o077 != 0
        {
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
}

fn restrict_file(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(m) = std::fs::metadata(path)
            && m.permissions().mode() & 0o077 != 0
        {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Write through a fresh temporary file and rename it into place, so a crash
/// never leaves a half-written file. With `private` the file is created with
/// mode 0600 on Unix.
pub(crate) fn write_atomic(path: &Path, data: &[u8], private: bool) -> Result<()> {
    let tmp = path.with_extension("tmp");
    // A stale temp file could have looser permissions: never reuse it.
    let _ = std::fs::remove_file(&tmp);
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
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
        assert!(store.load().unwrap().profiles.is_empty());
        let a = ConnectionProfile {
            name: "a".into(),
            password: "secret".into(),
            save_password: true,
            ..Default::default()
        };
        let b = ConnectionProfile {
            name: "b".into(),
            use_uri: true,
            uri: "mongodb://bob:inuri@h/db".into(),
            ..Default::default()
        };
        store.save(&[a.clone(), b.clone()]).unwrap();
        let raw = std::fs::read_to_string(dir.join("connections.json")).unwrap();
        assert!(!raw.contains("secret") && !raw.contains("inuri"), "{raw}");
        let loaded = store.load().unwrap();
        assert_eq!(loaded.profiles[0].password, "");
        assert_eq!(loaded.profiles[1].uri, "mongodb://bob@h/db");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o077;
            assert_eq!(mode(&dir.join("connections.json")), 0);
            assert_eq!(mode(&dir), 0);
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn uri_password_on_disk_is_migrated() {
        let dir = std::env::temp_dir().join(format!("morgoth-store-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = ConnectionProfile {
            use_uri: true,
            uri: "mongodb://bob:old@h/db".into(),
            ..Default::default()
        };
        let file = ProfilesFile {
            version: 1,
            connections: vec![p.clone()],
        };
        std::fs::write(dir.join("connections.json"), serde_json::to_string(&file).unwrap()).unwrap();
        std::fs::write(dir.join("secrets.json"), format!(r#"{{"passwords":{{"{}":"legacy"}}}}"#, p.id)).unwrap();
        let store = ProfileStore::new(&dir);
        let loaded = store.load().unwrap();
        assert_eq!(loaded.uri_passwords, vec![p.id]);
        assert_eq!(loaded.profiles[0].password, "old");
        assert!(loaded.profiles[0].save_password);
        assert_eq!(store.legacy_secrets().get(&p.id).unwrap().as_str(), "legacy");
        store.remove_legacy_secrets().unwrap();
        assert!(!dir.join("secrets.json").exists());
        std::fs::remove_dir_all(dir).ok();
    }
}
