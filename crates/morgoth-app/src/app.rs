//! Main window: menu, toolbar, connection tree, dock area and status bar.

use std::collections::HashMap;

use egui::{Id, RichText, Ui};
use egui_dock::{DockArea, DockState, TabViewer};
use egui_phosphor::regular as icon;
use morgoth_core::connection::ConnectionProfile;
use morgoth_core::ejson;
use morgoth_core::password::Password;
use morgoth_core::store::ProfileStore;
use serde::{Deserialize, Serialize};

use crate::backend::{Backend, ConnId, Mutation, Reply, ReqId, Request};
use crate::secrets::{Cmd, Event, Secrets};
use crate::ui::conn_dialogs::{ConnManager, ManagerAction};
use crate::ui::results::ViewMode;
use crate::ui::tabs::{AggregateTab, CollectionTab, ShellTab, Tab, TabKind};
use crate::ui::tools::{self, ExportDialog, ImportDialog, Outcome, UsersWindow};
use crate::ui::tree::{ConnNode, ConnState, Load, Tree};
use crate::ui::{AppAction, Confirm, Ctx, IndexDialog, Prompt, PromptKind, Route, Status, view_mode_key, widgets};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
pub enum Theme {
    #[default]
    Dark,
    Light,
}

/// Tab opened by double-clicking a collection in the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DefaultTab {
    #[default]
    Collection,
    Shell,
    Aggregate,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: Theme,
    pub page_size: u64,
    pub font_scale: f32,
    /// Result view mode last picked per collection (see `view_mode_key`).
    pub view_modes: HashMap<String, ViewMode>,
    /// Mode for collections that have none remembered yet: the last one picked.
    pub default_view_mode: ViewMode,
    pub default_tab: DefaultTab,
}

impl Settings {
    fn view_mode(&self, conn: ConnId, db: &str, coll: &str) -> ViewMode {
        self.view_modes.get(&view_mode_key(conn, db, coll)).copied().unwrap_or(self.default_view_mode)
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::Dark,
            page_size: 50,
            font_scale: 1.0,
            view_modes: HashMap::new(),
            default_view_mode: ViewMode::Tree,
            default_tab: DefaultTab::Collection,
        }
    }
}

const SETTINGS_KEY: &str = "morgothstudio.settings";

pub struct MorgothApp {
    backend: Backend,
    store: ProfileStore,
    profiles: Vec<ConnectionProfile>,
    settings: Settings,
    tree: Tree,
    dock: DockState<Tab>,
    next_tab_id: u64,
    routes: HashMap<ReqId, Route>,
    status: Status,
    manager: ConnManager,
    prompt: Option<Prompt>,
    prompt_error: Option<String>,
    confirm: Option<Confirm>,
    index_dialog: Option<IndexDialog>,
    show_about: bool,
    show_prefs: bool,
    applied_theme: Option<(Theme, f32)>,
    secrets: Secrets,
    /// `save_password` of each profile as of the last save, to know which
    /// stored passwords must be deleted.
    saved_flags: HashMap<ConnId, bool>,
    /// Passwords last sent to the secret store, to skip redundant writes.
    stored: HashMap<ConnId, Password>,
    vault_dialog: Option<VaultDialog>,
    export_dialog: Option<ExportDialog>,
    import_dialog: Option<ImportDialog>,
    users: Option<UsersWindow>,
    show_tasks: bool,
}

/// Master password prompt for the encrypted vault.
#[derive(Default)]
struct VaultDialog {
    exists: bool,
    master: Password,
    confirm: Password,
    error: Option<String>,
    busy: bool,
}

impl MorgothApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut fonts = egui::FontDefinitions::default();
        egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
        cc.egui_ctx.set_fonts(fonts);

        let settings: Settings = cc.storage.and_then(|s| eframe::get_value(s, SETTINGS_KEY)).unwrap_or_default();
        let store = ProfileStore::default_location();
        let mut status = Status::default();
        let (mut profiles, uri_passwords) = match store.load() {
            Ok(l) => (l.profiles, l.uri_passwords),
            Err(e) => {
                status.error(format!("Could not load saved connections: {e:#}"));
                (Vec::new(), Vec::new())
            }
        };
        let secrets = Secrets::start(store.vault_path(), cc.egui_ctx.clone());
        // Move passwords that older versions left in plain text to the safe store.
        let legacy = store.legacy_secrets();
        let mut migrate: Vec<(ConnId, Password)> = Vec::new();
        for p in &mut profiles {
            if uri_passwords.contains(&p.id) {
                migrate.push((p.id, p.password.clone()));
            } else if p.save_password
                && let Some(pw) = legacy.get(&p.id)
            {
                p.password = pw.clone();
                migrate.push((p.id, pw.clone()));
            }
        }
        if !migrate.is_empty() || !legacy.is_empty() {
            secrets.send(Cmd::Migrate(migrate));
        }
        let to_load: Vec<ConnId> = profiles.iter().filter(|p| p.save_password && p.password.is_empty()).map(|p| p.id).collect();
        if !to_load.is_empty() {
            secrets.send(Cmd::Load(to_load));
        }
        let saved_flags = profiles.iter().map(|p| (p.id, p.save_password)).collect();
        let stored = profiles
            .iter()
            .filter(|p| p.save_password && !p.password.is_empty())
            .map(|p| (p.id, p.password.clone()))
            .collect();
        let backend = Backend::start(cc.egui_ctx.clone());
        let manager = ConnManager::opened();
        Self {
            backend,
            store,
            profiles,
            settings,
            tree: Tree::default(),
            dock: DockState::new(vec![Tab { id: 0, kind: TabKind::Welcome }]),
            next_tab_id: 1,
            routes: HashMap::new(),
            status,
            manager,
            prompt: None,
            prompt_error: None,
            confirm: None,
            index_dialog: None,
            show_about: false,
            show_prefs: false,
            applied_theme: None,
            secrets,
            saved_flags,
            stored,
            vault_dialog: None,
            export_dialog: None,
            import_dialog: None,
            users: None,
            show_tasks: false,
        }
    }

    fn process_secret_events(&mut self) {
        for ev in self.secrets.poll() {
            match ev {
                Event::Ready(_) => {}
                Event::Loaded(found) => {
                    for (id, pw) in found {
                        if let Some(p) = self.profiles.iter_mut().find(|p| p.id == id)
                            && p.password.is_empty()
                        {
                            p.password = pw.clone();
                        }
                        self.stored.insert(id, pw);
                    }
                }
                Event::NeedVault { exists } => {
                    if self.vault_dialog.is_none() {
                        self.vault_dialog = Some(VaultDialog { exists, ..Default::default() });
                    }
                }
                Event::Unlocked => {
                    self.vault_dialog = None;
                    self.status.info("Saved passwords unlocked");
                }
                Event::UnlockFailed(e) => {
                    if let Some(d) = &mut self.vault_dialog {
                        d.busy = false;
                        d.error = Some(e);
                    }
                }
                Event::Migrated => {
                    // The passwords are safe now: drop the plain-text copies.
                    let mut res = self.store.remove_legacy_secrets();
                    if res.is_ok() {
                        res = self.store.save(&self.profiles);
                    }
                    match res {
                        Ok(()) => self.status.info("Saved passwords were moved out of plain-text files"),
                        Err(e) => self.status.error(format!("Could not remove old plain-text passwords: {e:#}")),
                    }
                }
                Event::Error(e) => self.status.error(e),
            }
        }
    }

    fn apply_theme(&mut self, ctx: &egui::Context) {
        let want = (self.settings.theme, self.settings.font_scale);
        if self.applied_theme == Some(want) {
            return;
        }
        self.applied_theme = Some(want);
        match self.settings.theme {
            Theme::Dark => ctx.set_visuals(egui::Visuals::dark()),
            Theme::Light => ctx.set_visuals(egui::Visuals::light()),
        }
        ctx.set_zoom_factor(self.settings.font_scale);
    }

    fn save_profiles(&mut self) {
        for p in &mut self.profiles {
            p.take_uri_password();
        }
        if let Err(e) = self.store.save(&self.profiles) {
            self.status.error(format!("Could not save connections: {e:#}"));
        }
        // Passwords go to the keyring / vault, never to connections.json.
        for p in &self.profiles {
            if p.save_password && !p.password.is_empty() && self.stored.get(&p.id) != Some(&p.password) {
                self.secrets.send(Cmd::Set(p.id, p.password.clone()));
                self.stored.insert(p.id, p.password.clone());
            }
        }
        let now: HashMap<ConnId, bool> = self.profiles.iter().map(|p| (p.id, p.save_password)).collect();
        for (id, was_saved) in &self.saved_flags {
            if *was_saved && !now.get(id).copied().unwrap_or(false) {
                self.secrets.send(Cmd::Delete(*id));
                self.stored.remove(id);
            }
        }
        self.saved_flags = now;
    }

    fn conn_names(&self) -> HashMap<ConnId, String> {
        self.tree.conns.iter().map(|c| (c.profile.id, c.profile.name.clone())).collect()
    }

    fn add_tab(&mut self, kind: TabKind) {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.dock.push_to_focused_leaf(Tab { id, kind });
    }

    /// Focus an existing tab matching the predicate, returning whether one was found.
    fn focus_tab(&mut self, pred: impl Fn(&Tab) -> bool) -> bool {
        if let Some(path) = self.dock.find_tab_from(|t| pred(t)) {
            let _ = self.dock.set_active_tab(path);
            true
        } else {
            false
        }
    }

    fn connect(&mut self, profile: ConnectionProfile) {
        if self.tree.is_open(profile.id) {
            self.status.info(format!("'{}' is already open", profile.name));
            return;
        }
        let needs_pw = if profile.use_uri {
            // user@ without password in the URI
            let rest = profile.uri.split_once("://").map(|(_, r)| r).unwrap_or("");
            let authority = rest.split('/').next().unwrap_or("");
            authority.rfind('@').is_some_and(|at| !authority[..at].contains(':'))
        } else {
            profile.auth.needs_password() && !profile.username.is_empty()
        };
        if needs_pw && profile.password.is_empty() {
            self.prompt = Some(Prompt {
                title: format!("Password for {}", profile.name),
                label: format!(
                    "Password for user '{}'",
                    if profile.use_uri {
                        "(from URI)".to_string()
                    } else {
                        profile.username.clone()
                    }
                ),
                value: String::new(),
                second: None,
                kind: PromptKind::Password { profile: Box::new(profile) },
                password: true,
            });
            return;
        }
        let conn = profile.id;
        self.status.info(format!("Connecting to {}…", profile.name));
        self.tree.conns.push(ConnNode {
            profile: profile.clone(),
            state: ConnState::Connecting,
            dbs: Load::Idle,
        });
        let id = self.backend.send(Request::Connect { profile });
        self.routes.insert(id, Route::Connect(conn));
    }

    fn disconnect(&mut self, conn: ConnId) {
        // Close tabs bound to the connection, cancelling their requests.
        let mut to_cancel = Vec::new();
        self.dock.retain_tabs(|t| {
            if t.conn() == Some(conn) {
                to_cancel.extend(t.pending());
                false
            } else {
                true
            }
        });
        for id in to_cancel {
            self.backend.cancel(id);
        }
        if let Some(u) = self.users.take_if(|u| u.conn == conn) {
            to_cancel_late(&self.backend, u.pending());
        }
        if self.export_dialog.as_ref().is_some_and(|d| d.conn == conn) {
            self.export_dialog = None;
        }
        if self.import_dialog.as_ref().is_some_and(|d| d.conn == conn) {
            self.import_dialog = None;
        }
        self.tree.remove(conn);
        let id = self.backend.send(Request::Disconnect { conn });
        self.routes.insert(id, Route::Disconnect);
    }

    fn process_responses(&mut self) {
        let responses = self.backend.poll();
        if responses.is_empty() {
            return;
        }
        let conn_names = self.conn_names();
        let mut actions = Vec::new();
        for resp in responses {
            let Some(route) = self.routes.remove(&resp.id) else { continue };
            let mut ctx = Ctx {
                backend: &self.backend,
                routes: &mut self.routes,
                actions: &mut actions,
                status: &mut self.status,
                conn_names: &conn_names,
            };
            match route {
                Route::Tab(tab_id) => {
                    if let Some((_, tab)) = self.dock.iter_all_tabs_mut().find(|(_, t)| t.id == tab_id) {
                        tab.on_response(resp.id, resp.result, &mut ctx);
                    }
                }
                Route::Tree(conn) => {
                    if let Err(e) = &resp.result {
                        ctx.status.error(e.clone());
                    }
                    self.tree.on_response(conn, resp.result);
                }
                Route::TreeMutation { conn, refresh_db } => match resp.result {
                    Ok(Reply::Mutated(msg)) => {
                        ctx.status.info(msg);
                        match refresh_db {
                            Some(db) => self.tree.refresh_collections(conn, &db, &mut ctx),
                            None => self.tree.refresh_databases(conn, &mut ctx),
                        }
                    }
                    Ok(_) => {}
                    Err(e) => ctx.status.error(e),
                },
                Route::Connect(conn) => {
                    let Some(node) = self.tree.find_mut(conn) else { continue };
                    match resp.result {
                        Ok(Reply::Connected(info)) => {
                            ctx.status
                                .info(format!("Connected to {} (MongoDB {}, {} ms)", node.profile.name, info.version, info.latency_ms));
                            node.state = ConnState::Connected(info);
                            node.dbs = Load::Loading;
                            ctx.send(Route::Tree(conn), Request::ListDatabases { conn });
                        }
                        Ok(_) => {}
                        Err(e) => {
                            ctx.status.error(format!("Connection to {} failed: {e}", node.profile.name));
                            node.state = ConnState::Failed(e);
                        }
                    }
                }
                Route::Background { conn, refresh_db } => match resp.result {
                    Ok(Reply::Exported(n)) => ctx.status.info(format!("{n} document(s) exported")),
                    Ok(Reply::Imported(n)) => {
                        ctx.status.info(format!("{n} document(s) imported"));
                        if let Some(db) = refresh_db
                            && self.tree.find_mut(conn).is_some()
                        {
                            self.tree.refresh_collections(conn, &db, &mut ctx);
                        }
                    }
                    Ok(Reply::Cancelled) => ctx.status.info("Task cancelled"),
                    Ok(_) => {}
                    Err(e) => ctx.status.error(e),
                },
                Route::Users => {
                    if let Some(u) = &mut self.users {
                        u.on_response(resp.id, resp.result, &mut ctx);
                    }
                }
                Route::Disconnect => {}
                Route::TestConnection => {
                    if let Some(ed) = &mut self.manager.editor {
                        ed.on_test_result(resp.id, resp.result);
                    }
                }
            }
        }
        self.handle_actions(actions);
    }

    fn handle_actions(&mut self, actions: Vec<AppAction>) {
        for a in actions {
            match a {
                AppAction::OpenCollection { conn, db, coll } => {
                    let found = self.focus_tab(|t| matches!(&t.kind, TabKind::Collection(c) if c.conn == conn && c.db == db && c.coll == coll));
                    if !found {
                        self.add_tab(TabKind::Collection(Box::new({
                            let mode = self.settings.view_mode(conn, &db, &coll);
                            CollectionTab::new(conn, db, coll, self.settings.page_size, mode)
                        })));
                    }
                }
                AppAction::OpenAggregate { conn, db, coll } => {
                    let mode = self.settings.view_mode(conn, &db, &coll);
                    self.add_tab(TabKind::Aggregate(Box::new(AggregateTab::new(conn, db, coll, mode))));
                }
                AppAction::OpenShell { conn, db } => self.add_tab(TabKind::Shell(Box::new(ShellTab::new(conn, db)))),
                AppAction::OpenDefault { conn, db, coll } => {
                    let action = match self.settings.default_tab {
                        DefaultTab::Collection => AppAction::OpenCollection { conn, db, coll },
                        DefaultTab::Aggregate => AppAction::OpenAggregate { conn, db, coll },
                        DefaultTab::Shell => {
                            self.add_tab(TabKind::Shell(Box::new(ShellTab::for_collection(conn, db, &coll))));
                            continue;
                        }
                    };
                    self.handle_actions(vec![action]);
                }
                AppAction::RememberViewMode { key, mode } => {
                    self.settings.view_modes.insert(key, mode);
                    self.settings.default_view_mode = mode;
                }
                AppAction::Prompt(p) => {
                    self.prompt = Some(p);
                    self.prompt_error = None;
                }
                AppAction::Confirm(c) => self.confirm = Some(c),
                AppAction::CreateIndex { conn, db, coll } => {
                    self.index_dialog = Some(IndexDialog {
                        conn,
                        db,
                        coll,
                        keys: "{ field: 1 }".into(),
                        name: String::new(),
                        unique: false,
                        sparse: false,
                        error: None,
                    })
                }
                AppAction::RefreshDatabases(conn) => self.with_ctx(|tree, ctx| tree.refresh_databases(conn, ctx)),
                AppAction::RefreshCollections { conn, db } => self.with_ctx(|tree, ctx| tree.refresh_collections(conn, &db, ctx)),
                AppAction::Disconnect(conn) => self.disconnect(conn),
                AppAction::ShowConnectionManager => self.manager.open = true,
                AppAction::Export {
                    conn,
                    db,
                    coll,
                    filter,
                    projection,
                    sort,
                } => self.export_dialog = Some(ExportDialog::new(conn, db, coll, filter, projection, sort)),
                AppAction::Import { conn, db, coll } => self.import_dialog = Some(ImportDialog::new(conn, db, coll)),
                AppAction::ShowUsers { conn, db } => {
                    if let Some(old) = self.users.take() {
                        to_cancel_late(&self.backend, old.pending());
                    }
                    self.users = Some(UsersWindow::new(conn, db));
                }
            }
        }
    }

    /// Run a closure with the tree and a fresh context (for out-of-frame calls).
    fn with_ctx(&mut self, f: impl FnOnce(&mut Tree, &mut Ctx)) {
        let names = self.conn_names();
        let mut actions = Vec::new();
        let mut ctx = Ctx {
            backend: &self.backend,
            routes: &mut self.routes,
            actions: &mut actions,
            status: &mut self.status,
            conn_names: &names,
        };
        f(&mut self.tree, &mut ctx);
        if !actions.is_empty() {
            self.handle_actions(actions);
        }
    }

    fn tree_mutation(&mut self, conn: ConnId, op: Mutation, refresh_db: Option<String>) {
        let id = self.backend.send(Request::Mutate { conn, op });
        self.routes.insert(id, Route::TreeMutation { conn, refresh_db });
    }

    fn menu_bar(&mut self, ui: &mut Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button(format!("{} Connection Manager…", icon::PLUGS_CONNECTED)).clicked() {
                    self.manager.open = true;
                    ui.close();
                }
                let open: Vec<(ConnId, String)> = self.tree.conns.iter().map(|c| (c.profile.id, c.profile.name.clone())).collect();
                if !open.is_empty() {
                    ui.menu_button(format!("{} Disconnect", icon::PLUGS), |ui| {
                        for (id, name) in open {
                            if ui.button(name).clicked() {
                                self.disconnect(id);
                                ui.close();
                            }
                        }
                    });
                }
                ui.separator();
                if ui.button(format!("{} Preferences…", icon::GEAR)).clicked() {
                    self.show_prefs = true;
                    ui.close();
                }
                ui.separator();
                if ui.button(format!("{} Quit", icon::SIGN_OUT)).clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("View", |ui| {
                ui.label("Theme");
                ui.radio_value(&mut self.settings.theme, Theme::Dark, "Dark");
                ui.radio_value(&mut self.settings.theme, Theme::Light, "Light");
                ui.separator();
                ui.label("Zoom");
                ui.add(egui::Slider::new(&mut self.settings.font_scale, 0.7..=2.0).step_by(0.05));
                ui.separator();
                ui.label("Default page size");
                egui::ComboBox::from_id_salt("default_page_size")
                    .selected_text(self.settings.page_size.to_string())
                    .show_ui(ui, |ui| {
                        for n in [20, 50, 100, 200, 500] {
                            ui.selectable_value(&mut self.settings.page_size, n, n.to_string());
                        }
                    });
            });
            ui.menu_button("Help", |ui| {
                if ui.button(format!("{} About MorgothStudio", icon::INFO)).clicked() {
                    self.show_about = true;
                    ui.close();
                }
            });
        });
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        let sel = self.tree.selected.clone();
        let connected = sel
            .conn
            .is_some_and(|c| self.tree.conns.iter().any(|n| n.profile.id == c && matches!(n.state, ConnState::Connected(_))));
        let coll_sel = sel.coll.is_some() && connected;
        let a = |ui: &Ui, d: (u8, u8, u8), l: (u8, u8, u8)| widgets::accent(ui, d, l);
        let mut actions = Vec::new();
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if widgets::tool_button(ui, icon::PLUGS_CONNECTED, "Connect", true, a(ui, (90, 170, 240), (30, 100, 190)))
                .on_hover_text("Open the Connection Manager")
                .clicked()
            {
                self.manager.open = true;
            }
            ui.separator();
            if widgets::tool_button(ui, icon::TABLE, "Collection", coll_sel, a(ui, (200, 200, 210), (80, 80, 95)))
                .on_hover_text("Open the selected collection")
                .on_disabled_hover_text("Select a collection in the tree")
                .clicked()
            {
                actions.push(AppAction::OpenCollection {
                    conn: sel.conn.unwrap(),
                    db: sel.db.clone().unwrap(),
                    coll: sel.coll.clone().unwrap(),
                });
            }
            if widgets::tool_button(ui, icon::TERMINAL_WINDOW, "IntelliShell", connected, a(ui, (220, 220, 220), (60, 60, 60)))
                .on_hover_text("Open a shell (mongosh with autocompletion) for the selection")
                .on_disabled_hover_text("Select a connected server in the tree")
                .clicked()
            {
                actions.push(AppAction::OpenShell {
                    conn: sel.conn.unwrap(),
                    db: sel.db.clone().unwrap_or_default(),
                });
            }
            if widgets::tool_button(ui, icon::FLOW_ARROW, "Aggregate", coll_sel, a(ui, (230, 120, 110), (190, 60, 50)))
                .on_hover_text("Aggregation editor for the selected collection")
                .on_disabled_hover_text("Select a collection in the tree")
                .clicked()
            {
                actions.push(AppAction::OpenAggregate {
                    conn: sel.conn.unwrap(),
                    db: sel.db.clone().unwrap(),
                    coll: sel.coll.clone().unwrap(),
                });
            }
            ui.separator();
            if widgets::tool_button(ui, icon::LIST_CHECKS, &self.tasks_label(), true, a(ui, (120, 170, 230), (40, 90, 170)))
                .on_hover_text("Show running and finished operations")
                .clicked()
            {
                self.show_tasks = !self.show_tasks;
            }
            if widgets::tool_button(ui, icon::EXPORT, "Export", coll_sel, a(ui, (120, 200, 120), (30, 130, 50)))
                .on_hover_text("Export the selected collection to JSON or CSV")
                .on_disabled_hover_text("Select a collection in the tree")
                .clicked()
            {
                actions.push(AppAction::Export {
                    conn: sel.conn.unwrap(),
                    db: sel.db.clone().unwrap(),
                    coll: sel.coll.clone().unwrap(),
                    filter: String::new(),
                    projection: String::new(),
                    sort: String::new(),
                });
            }
            let db_sel = sel.db.is_some() && connected;
            if widgets::tool_button(ui, icon::DOWNLOAD_SIMPLE, "Import", db_sel, a(ui, (110, 170, 240), (30, 90, 180)))
                .on_hover_text("Import a JSON or CSV file into the selected database")
                .on_disabled_hover_text("Select a database or collection in the tree")
                .clicked()
            {
                actions.push(AppAction::Import {
                    conn: sel.conn.unwrap(),
                    db: sel.db.clone().unwrap(),
                    coll: sel.coll.clone(),
                });
            }
            ui.separator();
            if widgets::tool_button(ui, icon::USERS, "Users", connected, a(ui, (110, 160, 230), (40, 90, 170)))
                .on_hover_text("Manage the users of a database")
                .on_disabled_hover_text("Select a connected server in the tree")
                .clicked()
            {
                actions.push(AppAction::ShowUsers {
                    conn: sel.conn.unwrap(),
                    db: sel.db.clone().unwrap_or_default(),
                });
            }
            ui.separator();
            if widgets::tool_button(ui, icon::ARROW_CLOCKWISE, "Refresh", connected, a(ui, (200, 200, 210), (80, 80, 95)))
                .on_hover_text("Refresh the selected tree node")
                .clicked()
            {
                let conn = sel.conn.unwrap();
                match sel.db.clone() {
                    Some(db) => actions.push(AppAction::RefreshCollections { conn, db }),
                    None => actions.push(AppAction::RefreshDatabases(conn)),
                }
            }
            if widgets::tool_button(ui, icon::PLUGS, "Disconnect", sel.conn.is_some(), a(ui, (220, 140, 90), (180, 90, 30)))
                .on_hover_text("Close the selected connection")
                .clicked()
            {
                actions.push(AppAction::Disconnect(sel.conn.unwrap()));
            }
        });
        self.handle_actions(actions);
    }

    fn tasks_label(&self) -> String {
        match self.backend.running_tasks() {
            0 => "Tasks".into(),
            n => format!("Tasks ({n})"),
        }
    }

    /// Names of the databases of a connection known to the tree.
    fn db_names(&self, conn: ConnId) -> Vec<String> {
        match self.tree.conns.iter().find(|c| c.profile.id == conn).map(|c| &c.dbs) {
            Some(Load::Ready(dbs)) => dbs.iter().map(|d| d.info.name.clone()).collect(),
            _ => Vec::new(),
        }
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let pending = self.routes.len();
            if pending > 0 {
                ui.spinner();
            }
            let text = if self.status.message.is_empty() {
                "Ready".to_string()
            } else {
                self.status.message.clone()
            };
            let rt = if self.status.is_error {
                RichText::new(format!("{} {text}", icon::WARNING_CIRCLE)).color(ui.visuals().error_fg_color)
            } else {
                RichText::new(text)
            };
            ui.add(egui::Label::new(rt).truncate());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let n = self.tree.conns.iter().filter(|c| matches!(c.state, ConnState::Connected(_))).count();
                ui.label(widgets::muted(ui, format!("{} {n} connection(s)", icon::PLUGS_CONNECTED)));
                if let Some(sel) = &self.tree.selected.conn
                    && let Some(node) = self.tree.conns.iter().find(|c| c.profile.id == *sel)
                    && let ConnState::Connected(info) = &node.state
                {
                    ui.separator();
                    ui.label(widgets::muted(
                        ui,
                        format!("{} — MongoDB {} ({})", node.profile.name, info.version, info.topology),
                    ));
                }
            });
        });
    }

    fn vault_dialog(&mut self, ectx: &egui::Context) {
        let Some(d) = &mut self.vault_dialog else { return };
        let mut close = false;
        egui::Modal::new(Id::unique("vault")).show(ectx, |ui| {
            ui.set_max_width(420.0);
            if d.exists {
                ui.heading(format!("{} Unlock saved passwords", icon::LOCK_KEY));
                ui.label("Your saved passwords are in an encrypted vault. Enter the master password to use them.");
            } else {
                ui.heading(format!("{} Protect saved passwords", icon::LOCK_KEY));
                ui.label(
                    "No system keyring (Secret Service / KWallet / Credential Manager) is available, so saved \
                     passwords are kept in a file encrypted with a master password (Argon2id + XChaCha20-Poly1305).",
                );
                ui.label(widgets::muted(
                    ui,
                    "The master password is never stored: if you forget it, the saved passwords are lost (connections are kept).",
                ));
            }
            ui.add_space(6.0);
            let r = ui.add(
                egui::TextEdit::singleline(&mut *d.master)
                    .password(true)
                    .hint_text("Master password")
                    .desired_width(f32::INFINITY),
            );
            if !d.busy && d.master.is_empty() && !r.has_focus() {
                r.request_focus();
            }
            let mut enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if !d.exists {
                let r2 = ui.add(
                    egui::TextEdit::singleline(&mut *d.confirm)
                        .password(true)
                        .hint_text("Repeat the master password")
                        .desired_width(f32::INFINITY),
                );
                enter = r2.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            }
            if let Some(e) = &d.error {
                widgets::error_label(ui, e);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if d.busy {
                    ui.spinner();
                    ui.label("Deriving key…");
                    return;
                }
                let label = if d.exists { "Unlock" } else { "Create vault" };
                if ui.button(RichText::new(label).strong()).clicked() || enter {
                    if !d.exists && d.master != d.confirm {
                        d.error = Some("The passwords do not match".into());
                    } else if !d.exists && d.master.chars().count() < morgoth_core::secrets::MIN_MASTER_LEN {
                        d.error = Some(format!("Use at least {} characters", morgoth_core::secrets::MIN_MASTER_LEN));
                    } else {
                        d.error = None;
                        d.busy = true;
                        let master = std::mem::take(&mut d.master);
                        d.confirm = Password::default();
                        self.secrets.send(if d.exists { Cmd::Unlock(master) } else { Cmd::Create(master) });
                    }
                }
                let skip = if d.exists { "Skip" } else { "Don't save passwords now" };
                if ui.button(skip).clicked() {
                    close = true;
                }
            });
        });
        if close {
            self.vault_dialog = None;
            self.status.info("Saved passwords are locked: you will be asked for connection passwords");
        }
    }

    fn tool_dialogs(&mut self, ectx: &egui::Context) {
        if let Some(d) = &mut self.export_dialog {
            match d.show(ectx) {
                Some(Outcome::Submit(req)) => {
                    let conn = d.conn;
                    self.export_dialog = None;
                    let id = self.backend.send(*req);
                    self.routes.insert(id, Route::Background { conn, refresh_db: None });
                    self.status.info("Exporting…");
                    self.show_tasks = true;
                }
                Some(Outcome::Cancel) => self.export_dialog = None,
                None => {}
            }
        }
        if let Some(d) = &mut self.import_dialog {
            match d.show(ectx) {
                Some(Outcome::Submit(req)) => {
                    let refresh_db = match &*req {
                        Request::Import { db, .. } => Some(db.clone()),
                        _ => None,
                    };
                    let conn = d.conn;
                    self.import_dialog = None;
                    let id = self.backend.send(*req);
                    self.routes.insert(id, Route::Background { conn, refresh_db });
                    self.status.info("Importing…");
                    self.show_tasks = true;
                }
                Some(Outcome::Cancel) => self.import_dialog = None,
                None => {}
            }
        }
        if self.users.is_some() {
            let dbs = self.db_names(self.users.as_ref().unwrap().conn);
            let names = self.conn_names();
            let mut actions = Vec::new();
            let mut ctx = Ctx {
                backend: &self.backend,
                routes: &mut self.routes,
                actions: &mut actions,
                status: &mut self.status,
                conn_names: &names,
            };
            let open = self.users.as_mut().unwrap().show(ectx, &mut ctx, &dbs);
            if !open && let Some(u) = self.users.take() {
                to_cancel_late(&self.backend, u.pending());
            }
            self.handle_actions(actions);
        }
    }

    fn dialogs(&mut self, ectx: &egui::Context) {
        self.vault_dialog(ectx);
        self.tool_dialogs(ectx);
        self.manager.secrets_label = self.secrets.label();
        // Connection manager / editor.
        let names = self.conn_names();
        let mut actions = Vec::new();
        let manager_actions = {
            let mut ctx = Ctx {
                backend: &self.backend,
                routes: &mut self.routes,
                actions: &mut actions,
                status: &mut self.status,
                conn_names: &names,
            };
            self.manager.show(ectx, &mut self.profiles, &mut ctx)
        };
        for a in manager_actions {
            match a {
                ManagerAction::Changed => self.save_profiles(),
                ManagerAction::Connect(p) => self.connect(*p),
            }
        }
        self.handle_actions(actions);

        // Text prompt.
        if let Some(p) = &mut self.prompt {
            let mut done: Option<bool> = None;
            let m = egui::Modal::new(Id::unique("prompt")).show(ectx, |ui| {
                ui.set_min_width(340.0);
                ui.heading(&p.title);
                ui.label(&p.label);
                let r = ui.add(egui::TextEdit::singleline(&mut p.value).password(p.password).desired_width(f32::INFINITY));
                if !r.has_focus() && p.value.is_empty() && p.second.is_none() {
                    r.request_focus();
                }
                let mut enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if let Some((label, value)) = &mut p.second {
                    ui.label(label.as_str());
                    let r2 = ui.add(egui::TextEdit::singleline(value).desired_width(f32::INFINITY));
                    enter |= r2.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                }
                if let Some(e) = &self.prompt_error {
                    widgets::error_label(ui, e);
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() || enter {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        done = Some(false);
                    }
                });
            });
            if m.should_close() {
                done = Some(false);
            }
            match done {
                Some(true) => {
                    let p = self.prompt.take().unwrap();
                    self.prompt_error = None;
                    self.finish_prompt(p);
                }
                Some(false) => {
                    self.prompt = None;
                    self.prompt_error = None;
                }
                None => {}
            }
        }

        // Confirmation of destructive tree operations.
        if let Some(c) = &self.confirm {
            let mut choice = None;
            let m = egui::Modal::new(Id::unique("confirm")).show(ectx, |ui| {
                ui.set_max_width(420.0);
                ui.heading(&c.title);
                ui.label(&c.message);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .button(RichText::new(format!("{} {}", icon::TRASH, c.title)).color(ui.visuals().error_fg_color))
                        .clicked()
                    {
                        choice = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(false);
                    }
                });
            });
            if m.should_close() {
                choice = Some(false);
            }
            match choice {
                Some(true) => {
                    let c = self.confirm.take().unwrap();
                    // Close tabs of a dropped collection / database.
                    let (drop_db, drop_coll) = match &c.op {
                        Mutation::DropDatabase { db } => (Some(db.clone()), None),
                        Mutation::DropCollection { db, coll } => (Some(db.clone()), Some(coll.clone())),
                        _ => (None, None),
                    };
                    if let Some(db) = drop_db {
                        let conn = c.conn;
                        self.dock.retain_tabs(|t| match &t.kind {
                            TabKind::Collection(x) => !(x.conn == conn && x.db == db && drop_coll.as_ref().is_none_or(|c| *c == x.coll)),
                            TabKind::Aggregate(x) => !(x.conn == conn && x.db == db && drop_coll.as_ref().is_none_or(|c| *c == x.coll)),
                            _ => true,
                        });
                    }
                    self.tree_mutation(c.conn, c.op, c.refresh_db);
                }
                Some(false) => self.confirm = None,
                None => {}
            }
        }

        // Create index.
        if let Some(d) = &mut self.index_dialog {
            let mut done: Option<bool> = None;
            let m = egui::Modal::new(Id::unique("index_dialog")).show(ectx, |ui| {
                ui.set_min_width(420.0);
                ui.heading(format!("Add Index — {}.{}", d.db, d.coll));
                ui.label("Keys");
                widgets::code_editor(ui, Id::unique("index_keys"), &mut d.keys, "json", 3);
                ui.label(widgets::muted(
                    ui,
                    "e.g. { name: 1, age: -1 }, { location: \"2dsphere\" }, { \"$**\": \"text\" }",
                ));
                ui.horizontal(|ui| {
                    ui.label("Name");
                    ui.add(egui::TextEdit::singleline(&mut d.name).hint_text("(generated)"));
                });
                ui.checkbox(&mut d.unique, "Unique");
                ui.checkbox(&mut d.sparse, "Sparse");
                if let Some(e) = &d.error {
                    widgets::error_label(ui, e);
                }
                ui.horizontal(|ui| {
                    if ui.button(format!("{} Create", icon::PLUS)).clicked() {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        done = Some(false);
                    }
                });
            });
            if m.should_close() {
                done = Some(false);
            }
            match done {
                Some(true) => match ejson::parse_document(&d.keys) {
                    Ok(keys) if !keys.is_empty() => {
                        let d = self.index_dialog.take().unwrap();
                        let op = Mutation::CreateIndex {
                            db: d.db.clone(),
                            coll: d.coll,
                            keys,
                            name: d.name,
                            unique: d.unique,
                            sparse: d.sparse,
                        };
                        self.tree_mutation(d.conn, op, Some(d.db));
                    }
                    Ok(_) => d.error = Some("Specify at least one key".into()),
                    Err(e) => d.error = Some(e.to_string()),
                },
                Some(false) => self.index_dialog = None,
                None => {}
            }
        }

        if self.show_prefs {
            let settings = &mut self.settings;
            egui::Window::new(format!("{} Preferences", icon::GEAR))
                .collapsible(false)
                .resizable(false)
                .open(&mut self.show_prefs)
                .show(ectx, |ui| {
                    ui.strong("Opening a collection");
                    ui.label(widgets::muted(ui, "Tab opened when you double-click a collection in the tree:"));
                    ui.add_space(4.0);
                    ui.radio_value(
                        &mut settings.default_tab,
                        DefaultTab::Collection,
                        format!("{} Collection (documents)", icon::TABLE),
                    );
                    ui.radio_value(
                        &mut settings.default_tab,
                        DefaultTab::Shell,
                        format!("{} Shell (mongosh)", icon::TERMINAL_WINDOW),
                    );
                    ui.radio_value(&mut settings.default_tab, DefaultTab::Aggregate, format!("{} Aggregate", icon::FUNNEL));
                    ui.add_space(4.0);
                    ui.label(widgets::muted(ui, "The toolbar and the right-click menu still open any of them."));
                });
        }

        if self.show_about {
            egui::Window::new("About MorgothStudio")
                .collapsible(false)
                .resizable(false)
                .open(&mut self.show_about)
                .show(ectx, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(icon::DATABASE).size(40.0));
                        ui.heading(format!("MorgothStudio {}", env!("CARGO_PKG_VERSION")));
                        ui.label("A cross-platform MongoDB GUI written in Rust + egui.");
                        ui.label(widgets::muted(ui, "Windows · Linux · macOS · FreeBSD"));
                        ui.add_space(6.0);
                        ui.label(widgets::muted(ui, format!("Config: {}", self.store.dir().display())));
                        match &self.backend.mongosh {
                            Some(p) => ui.label(widgets::muted(ui, format!("mongosh: {}", p.display()))),
                            None => ui.label(widgets::muted(ui, "mongosh: not found")),
                        };
                    });
                });
        }
    }

    fn finish_prompt(&mut self, p: Prompt) {
        let value = p.value.trim().to_string();
        match p.kind {
            PromptKind::Password { mut profile } => {
                profile.password = Password::new(p.value);
                self.connect(*profile);
            }
            PromptKind::CreateCollection { conn, db } => {
                if value.is_empty() {
                    return;
                }
                self.tree_mutation(conn, Mutation::CreateCollection { db: db.clone(), coll: value }, Some(db));
            }
            PromptKind::RenameCollection { conn, db, from } => {
                if value.is_empty() || value == from {
                    return;
                }
                let old = from.clone();
                self.dock
                    .retain_tabs(|t| !matches!(&t.kind, TabKind::Collection(x) if x.conn == conn && x.db == db && x.coll == old));
                self.tree_mutation(
                    conn,
                    Mutation::RenameCollection {
                        db: db.clone(),
                        from,
                        to: value,
                    },
                    Some(db),
                );
            }
            PromptKind::CreateDatabase { conn } => {
                if let Err(e) = morgoth_core::client::validate_database_name(&value) {
                    self.prompt_error = Some(e.to_string());
                    self.prompt = Some(Prompt {
                        kind: PromptKind::CreateDatabase { conn },
                        ..p
                    });
                    return;
                }
                // A database exists once it has a collection.
                let coll = p
                    .second
                    .map(|(_, v)| v.trim().to_string())
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| "collection1".into());
                self.tree_mutation(conn, Mutation::CreateCollection { db: value, coll }, None);
            }
        }
    }
}

struct Viewer<'a, 'b> {
    ctx: &'a mut Ctx<'b>,
}

impl TabViewer for Viewer<'_, '_> {
    type Tab = Tab;

    fn id(&mut self, tab: &mut Tab) -> Id {
        Id::unique(("tab", tab.id))
    }

    fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
        tab.title().into()
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut Tab) {
        tab.ui(ui, self.ctx);
    }

    fn on_close(&mut self, tab: &mut Tab) -> egui_dock::widgets::tab_viewer::OnCloseResponse {
        for id in tab.pending() {
            self.ctx.cancel(id);
        }
        egui_dock::widgets::tab_viewer::OnCloseResponse::Close
    }

    fn scroll_bars(&self, _tab: &Tab) -> [bool; 2] {
        [false, false]
    }
}

impl eframe::App for MorgothApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.apply_theme(ctx);
        self.process_secret_events();
        self.process_responses();
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui));
        egui::Panel::top("toolbar").show(ui, |ui| self.toolbar(ui));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        if self.show_tasks {
            let names = self.conn_names();
            egui::Panel::bottom("tasks").resizable(true).default_size(170.0).min_size(80.0).show(ui, |ui| {
                if !tools::tasks_panel(ui, &self.backend, &names) {
                    self.show_tasks = false;
                }
            });
        }

        let names = self.conn_names();
        let mut actions = Vec::new();
        {
            let mut ctx = Ctx {
                backend: &self.backend,
                routes: &mut self.routes,
                actions: &mut actions,
                status: &mut self.status,
                conn_names: &names,
            };
            egui::Panel::left("tree").resizable(true).default_size(280.0).min_size(160.0).show(ui, |ui| {
                ui.add_space(4.0);
                self.tree.ui(ui, &mut ctx);
            });
            egui::CentralPanel::default().show(ui, |ui| {
                let style = egui_dock::Style::from_egui(ui.style());
                let mut viewer = Viewer { ctx: &mut ctx };
                DockArea::new(&mut self.dock)
                    .style(style)
                    .show_leaf_collapse_buttons(false)
                    .show_inside(ui, &mut viewer);
            });
        }
        self.handle_actions(actions);
        let ectx = ui.ctx().clone();
        self.dialogs(&ectx);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, SETTINGS_KEY, &self.settings);
    }
}

/// Cancel requests whose owner went away (their responses are dropped).
fn to_cancel_late(backend: &Backend, ids: Vec<ReqId>) {
    for id in ids {
        backend.cancel(id);
    }
}
