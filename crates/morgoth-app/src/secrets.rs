//! Background worker for saved passwords.
//!
//! Talking to the OS credential store can block (the desktop may show its
//! own unlock dialog) and deriving the vault key takes a moment, so all of it
//! runs on a dedicated thread. The UI sends [`Cmd`]s and polls [`Event`]s.

use std::path::PathBuf;
use std::sync::mpsc;

use morgoth_core::password::Password;
use morgoth_core::secrets::{Vault, keyring_store};
use uuid::Uuid;

pub enum Cmd {
    /// Read the saved passwords of these profiles.
    Load(Vec<Uuid>),
    Set(Uuid, Password),
    Delete(Uuid),
    /// Store passwords found in plain text on disk (old `secrets.json` or a
    /// password inside a saved URI); answered with [`Event::Migrated`].
    Migrate(Vec<(Uuid, Password)>),
    Unlock(Password),
    Create(Password),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreKind {
    Keyring,
    Vault,
}

pub enum Event {
    Ready(StoreKind),
    Loaded(Vec<(Uuid, Password)>),
    /// The vault must be unlocked (or created) before passwords can be used.
    NeedVault {
        exists: bool,
    },
    Unlocked,
    UnlockFailed(String),
    /// The plain-text copies can now be deleted.
    Migrated,
    Error(String),
}

pub struct Secrets {
    tx: mpsc::Sender<Cmd>,
    rx: mpsc::Receiver<Event>,
    pub kind: Option<StoreKind>,
}

impl Secrets {
    pub fn start(vault_path: PathBuf, ctx: egui::Context) -> Self {
        let (tx, cmd_rx) = mpsc::channel::<Cmd>();
        let (ev_tx, rx) = mpsc::channel::<Event>();
        std::thread::Builder::new()
            .name("morgoth-secrets".into())
            .spawn(move || {
                let send = |e: Event| {
                    let _ = ev_tx.send(e);
                    ctx.request_repaint();
                };
                Worker::new(vault_path, &send).run(cmd_rx, &send);
            })
            .expect("spawn secrets thread");
        Self { tx, rx, kind: None }
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    pub fn poll(&mut self) -> Vec<Event> {
        let events: Vec<Event> = self.rx.try_iter().collect();
        for e in &events {
            if let Event::Ready(k) = e {
                self.kind = Some(*k);
            }
        }
        events
    }

    pub fn label(&self) -> &'static str {
        match self.kind {
            Some(StoreKind::Keyring) => "Stored in the system keyring (Credential Manager / Keychain / Secret Service).",
            Some(StoreKind::Vault) => "No system keyring available: stored in an encrypted vault protected by a master password.",
            None => "Stored in the system keyring, or in an encrypted vault when none is available.",
        }
    }
}

enum Store {
    Keyring,
    Vault(Option<Vault>),
}

struct Worker {
    path: PathBuf,
    store: Store,
    /// Commands waiting for the vault to be unlocked.
    queued: Vec<Cmd>,
}

impl Worker {
    fn new(path: PathBuf, send: &impl Fn(Event)) -> Self {
        let store = match keyring_store::probe() {
            Ok(()) => {
                send(Event::Ready(StoreKind::Keyring));
                Store::Keyring
            }
            Err(e) => {
                tracing::info!("system keyring unavailable ({e}); using the encrypted vault");
                send(Event::Ready(StoreKind::Vault));
                Store::Vault(None)
            }
        };
        Self {
            path,
            store,
            queued: Vec::new(),
        }
    }

    fn run(mut self, rx: mpsc::Receiver<Cmd>, send: &impl Fn(Event)) {
        while let Ok(cmd) = rx.recv() {
            self.handle(cmd, send);
        }
    }

    fn handle(&mut self, cmd: Cmd, send: &impl Fn(Event)) {
        match cmd {
            Cmd::Unlock(master) | Cmd::Create(master) if !matches!(self.store, Store::Vault(_)) => {
                drop(master);
            }
            Cmd::Unlock(master) => self.open(Vault::unlock(&self.path, &master), send),
            Cmd::Create(master) => self.open(Vault::create(&self.path, &master), send),
            cmd => {
                if matches!(self.store, Store::Vault(None)) {
                    self.while_locked(cmd, send);
                } else {
                    self.execute(cmd, send);
                }
            }
        }
    }

    fn open(&mut self, result: anyhow::Result<Vault>, send: &impl Fn(Event)) {
        match result {
            Ok(v) => {
                self.store = Store::Vault(Some(v));
                send(Event::Unlocked);
                for cmd in std::mem::take(&mut self.queued) {
                    self.execute(cmd, send);
                }
            }
            Err(e) => send(Event::UnlockFailed(format!("{e:#}"))),
        }
    }

    fn while_locked(&mut self, cmd: Cmd, send: &impl Fn(Event)) {
        let exists = Vault::exists(&self.path);
        match cmd {
            // Nothing can be stored in a vault that does not exist yet.
            Cmd::Load(_) if !exists => send(Event::Loaded(Vec::new())),
            Cmd::Delete(_) if !exists => {}
            // Deletes wait silently: no reason to ask for the master password.
            Cmd::Delete(_) => self.queued.push(cmd),
            cmd => {
                self.queued.push(cmd);
                send(Event::NeedVault { exists });
            }
        }
    }

    fn execute(&mut self, cmd: Cmd, send: &impl Fn(Event)) {
        let result: anyhow::Result<()> = (|| {
            match cmd {
                Cmd::Load(ids) => {
                    let mut found = Vec::new();
                    for id in ids {
                        if let Some(p) = self.get(id)? {
                            found.push((id, p));
                        }
                    }
                    send(Event::Loaded(found));
                }
                Cmd::Set(id, pw) => self.set(id, &pw)?,
                Cmd::Delete(id) => self.delete(id)?,
                Cmd::Migrate(items) => {
                    for (id, pw) in &items {
                        self.set(*id, pw)?;
                    }
                    send(Event::Migrated);
                }
                Cmd::Unlock(_) | Cmd::Create(_) => {}
            }
            Ok(())
        })();
        if let Err(e) = result {
            send(Event::Error(format!("Saved passwords: {e:#}")));
        }
    }

    fn get(&self, id: Uuid) -> anyhow::Result<Option<Password>> {
        match &self.store {
            Store::Keyring => keyring_store::get(id),
            Store::Vault(Some(v)) => Ok(v.get(id)),
            Store::Vault(None) => Ok(None),
        }
    }

    fn set(&mut self, id: Uuid, pw: &str) -> anyhow::Result<()> {
        match &mut self.store {
            Store::Keyring => keyring_store::set(id, pw),
            Store::Vault(Some(v)) => v.set(id, pw),
            Store::Vault(None) => Ok(()),
        }
    }

    fn delete(&mut self, id: Uuid) -> anyhow::Result<()> {
        match &mut self.store {
            Store::Keyring => keyring_store::delete(id),
            Store::Vault(Some(v)) => v.delete(id),
            Store::Vault(None) => Ok(()),
        }
    }
}
