//! Saved connection passwords.
//!
//! The preferred store is the operating system's credential manager
//! ([`keyring_store`]): Windows Credential Manager, macOS Keychain, or the
//! Secret Service (GNOME Keyring, KWallet, KeePassXC…) on Linux and the BSDs.
//!
//! When none is available, passwords go to a [`Vault`]: a file encrypted with
//! XChaCha20-Poly1305 under a key derived from a master password with
//! Argon2id. The master password itself is never stored.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::password::Password;

/// Service name under which passwords are filed in the OS credential store.
pub const SERVICE: &str = "MorgothStudio";

/// Minimum length accepted for a new master password.
pub const MIN_MASTER_LEN: usize = 8;

pub mod keyring_store {
    use super::*;

    fn entry(id: Uuid) -> Result<keyring::Entry> {
        keyring::Entry::new(SERVICE, &id.to_string()).map_err(|e| anyhow!("credential store: {e}"))
    }

    /// Check that a working credential store is reachable.
    pub fn probe() -> Result<()> {
        let e = keyring::Entry::new(SERVICE, "__morgothstudio_probe__").map_err(|e| anyhow!("{e}"))?;
        match e.get_password() {
            Ok(_) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(anyhow!("{e}")),
        }
    }

    pub fn get(id: Uuid) -> Result<Option<Password>> {
        match entry(id)?.get_password() {
            Ok(p) => Ok(Some(Password::new(p))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(anyhow!("reading the saved password: {e}")),
        }
    }

    pub fn set(id: Uuid, password: &str) -> Result<()> {
        entry(id)?.set_password(password).map_err(|e| anyhow!("saving the password: {e}"))
    }

    pub fn delete(id: Uuid) -> Result<()> {
        match entry(id)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(anyhow!("deleting the saved password: {e}")),
        }
    }
}

const VAULT_VERSION: u32 = 1;
const AAD: &[u8] = b"morgothstudio-vault-v1";

#[derive(Serialize, Deserialize)]
struct VaultFile {
    version: u32,
    kdf: String,
    m_cost_kib: u32,
    t_cost: u32,
    p_cost: u32,
    salt: String,
    nonce: String,
    ciphertext: String,
}

#[derive(Clone, Copy)]
struct Kdf {
    m_cost_kib: u32,
    t_cost: u32,
    p_cost: u32,
}

impl Kdf {
    /// OWASP-recommended Argon2id settings: 64 MiB, 3 passes.
    const DEFAULT: Kdf = Kdf {
        m_cost_kib: 64 * 1024,
        t_cost: 3,
        p_cost: 1,
    };

    fn derive(self, master: &str, salt: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
        let params = Params::new(self.m_cost_kib, self.t_cost, self.p_cost, Some(32)).map_err(|e| anyhow!("argon2 parameters: {e}"))?;
        let mut key = Zeroizing::new([0u8; 32]);
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(master.as_bytes(), salt, key.as_mut())
            .map_err(|e| anyhow!("deriving the vault key: {e}"))?;
        Ok(key)
    }
}

/// An unlocked password vault. Every change is written to disk at once.
pub struct Vault {
    path: PathBuf,
    kdf: Kdf,
    salt: [u8; 16],
    key: Zeroizing<[u8; 32]>,
    entries: HashMap<Uuid, Password>,
}

impl Vault {
    pub fn exists(path: &Path) -> bool {
        path.is_file()
    }

    /// Create a new, empty vault protected by `master`.
    pub fn create(path: &Path, master: &str) -> Result<Self> {
        if master.chars().count() < MIN_MASTER_LEN {
            bail!("the master password must have at least {MIN_MASTER_LEN} characters");
        }
        let mut salt = [0u8; 16];
        getrandom::fill(&mut salt).map_err(|e| anyhow!("random generator: {e}"))?;
        let kdf = Kdf::DEFAULT;
        let vault = Self {
            path: path.to_path_buf(),
            kdf,
            salt,
            key: kdf.derive(master, &salt)?,
            entries: HashMap::new(),
        };
        vault.write()?;
        Ok(vault)
    }

    /// Open an existing vault. Fails on a wrong master password.
    pub fn unlock(path: &Path, master: &str) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let file: VaultFile = serde_json::from_str(&text).context("the vault file is damaged")?;
        if file.version != VAULT_VERSION || file.kdf != "argon2id" {
            bail!("unsupported vault format (version {})", file.version);
        }
        let kdf = Kdf {
            m_cost_kib: file.m_cost_kib,
            t_cost: file.t_cost,
            p_cost: file.p_cost,
        };
        let salt: [u8; 16] = hex_decode(&file.salt)?.try_into().map_err(|_| anyhow!("the vault file is damaged"))?;
        let nonce: [u8; 24] = hex_decode(&file.nonce)?.try_into().map_err(|_| anyhow!("the vault file is damaged"))?;
        let ciphertext = hex_decode(&file.ciphertext)?;
        let key = kdf.derive(master, &salt)?;
        let cipher = XChaCha20Poly1305::new(key.as_ref().into());
        let plain = Zeroizing::new(
            cipher
                .decrypt(XNonce::from_slice(&nonce), Payload { msg: &ciphertext, aad: AAD })
                .map_err(|_| anyhow!("wrong master password (or the vault file was modified)"))?,
        );
        let raw: HashMap<Uuid, String> = serde_json::from_slice(&plain).context("the vault contents are damaged")?;
        Ok(Self {
            path: path.to_path_buf(),
            kdf,
            salt,
            key,
            entries: raw.into_iter().map(|(k, v)| (k, Password::new(v))).collect(),
        })
    }

    pub fn get(&self, id: Uuid) -> Option<Password> {
        self.entries.get(&id).cloned()
    }

    pub fn set(&mut self, id: Uuid, password: &str) -> Result<()> {
        if self.entries.get(&id).is_some_and(|p| p.as_str() == password) {
            return Ok(());
        }
        self.entries.insert(id, Password::from(password));
        self.write()
    }

    pub fn delete(&mut self, id: Uuid) -> Result<()> {
        if self.entries.remove(&id).is_some() {
            self.write()?;
        }
        Ok(())
    }

    fn write(&self) -> Result<()> {
        let view: HashMap<&Uuid, &str> = self.entries.iter().map(|(k, v)| (k, v.as_str())).collect();
        let plain = Zeroizing::new(serde_json::to_vec(&view)?);
        let mut nonce = [0u8; 24];
        getrandom::fill(&mut nonce).map_err(|e| anyhow!("random generator: {e}"))?;
        let cipher = XChaCha20Poly1305::new(self.key.as_ref().into());
        let ciphertext = cipher
            .encrypt(XNonce::from_slice(&nonce), Payload { msg: &plain, aad: AAD })
            .map_err(|_| anyhow!("encrypting the vault"))?;
        let file = VaultFile {
            version: VAULT_VERSION,
            kdf: "argon2id".into(),
            m_cost_kib: self.kdf.m_cost_kib,
            t_cost: self.kdf.t_cost,
            p_cost: self.kdf.p_cost,
            salt: hex_encode(&self.salt),
            nonce: hex_encode(&nonce),
            ciphertext: hex_encode(&ciphertext),
        };
        if let Some(dir) = self.path.parent() {
            crate::store::create_private_dir(dir)?;
        }
        crate::store::write_atomic(&self.path, serde_json::to_string_pretty(&file)?.as_bytes(), true)
    }
}

fn hex_encode(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hex_decode(s: &str) -> Result<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        bail!("the vault file is damaged");
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| anyhow!("the vault file is damaged")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs a running credential store: `cargo test -- --ignored keyring`.
    #[test]
    #[ignore]
    fn keyring_roundtrip() {
        keyring_store::probe().unwrap();
        let id = Uuid::new_v4();
        assert!(keyring_store::get(id).unwrap().is_none());
        keyring_store::set(id, "kr-secret").unwrap();
        assert_eq!(keyring_store::get(id).unwrap().unwrap(), "kr-secret");
        keyring_store::delete(id).unwrap();
        assert!(keyring_store::get(id).unwrap().is_none());
        keyring_store::delete(id).unwrap();
    }

    #[test]
    fn vault_roundtrip() {
        let dir = std::env::temp_dir().join(format!("morgoth-vault-{}", Uuid::new_v4()));
        let path = dir.join("vault.json");
        assert!(Vault::create(&path, "short").is_err());
        let id = Uuid::new_v4();
        {
            let mut v = Vault::create(&path, "correct horse battery").unwrap();
            v.set(id, "s3cret!").unwrap();
        }
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("s3cret"));
        assert!(Vault::unlock(&path, "wrong password!").is_err());
        let mut v = Vault::unlock(&path, "correct horse battery").unwrap();
        assert_eq!(v.get(id).unwrap(), "s3cret!");
        v.delete(id).unwrap();
        let v = Vault::unlock(&path, "correct horse battery").unwrap();
        assert!(v.get(id).is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        }
        // Tampering is detected.
        let mut file: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let ct = file["ciphertext"].as_str().unwrap().to_string();
        let (first, rest) = ct.split_at(1);
        let flipped = format!("{}{rest}", if first == "0" { "1" } else { "0" });
        file["ciphertext"] = flipped.into();
        std::fs::write(&path, file.to_string()).unwrap();
        assert!(Vault::unlock(&path, "correct horse battery").is_err());
        std::fs::remove_dir_all(dir).ok();
    }
}
