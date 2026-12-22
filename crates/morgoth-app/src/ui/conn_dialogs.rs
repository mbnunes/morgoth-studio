//! Connection Manager and the tabbed connection editor.

use egui::{Context, Id, RichText, Ui};
use egui_extras::{Column, TableBuilder};
use egui_phosphor::regular as icon;
use morgoth_core::client::ServerInfo;
use morgoth_core::connection::{AuthMode, ConnectionKind, ConnectionProfile, ReadPref};
use uuid::Uuid;

use super::{Ctx, Route, widgets};
use crate::backend::{Reply, ReqId, Request};

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditorTab {
    Server,
    Auth,
    Tls,
    Advanced,
    Uri,
}

pub enum TestState {
    None,
    Running(ReqId),
    Ok(ServerInfo),
    Failed(String),
}

pub struct ConnEditor {
    pub profile: ConnectionProfile,
    is_new: bool,
    tab: EditorTab,
    hosts_text: String,
    uri_import: String,
    pub test: TestState,
    error: Option<String>,
    show_password: bool,
}

impl ConnEditor {
    fn new(profile: ConnectionProfile, is_new: bool) -> Self {
        let hosts_text = profile.hosts.join("\n");
        let uri_import = if profile.use_uri { profile.uri.clone() } else { String::new() };
        Self {
            profile,
            is_new,
            tab: EditorTab::Server,
            hosts_text,
            uri_import,
            test: TestState::None,
            error: None,
            show_password: false,
        }
    }

    fn sync_hosts(&mut self) {
        self.profile.hosts = self.hosts_text.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    }

    pub fn on_test_result(&mut self, req: ReqId, result: Result<Reply, String>) {
        if !matches!(self.test, TestState::Running(id) if id == req) {
            return;
        }
        self.test = match result {
            Ok(Reply::Tested(info)) => TestState::Ok(info),
            Ok(_) => TestState::None,
            Err(e) => TestState::Failed(e),
        };
    }
}

#[derive(Default)]
pub struct ConnManager {
    pub open: bool,
    selected: Option<Uuid>,
    pub editor: Option<ConnEditor>,
    confirm_delete: Option<Uuid>,
    /// Where "Save password" keeps passwords, for the tooltip.
    pub secrets_label: &'static str,
}

pub enum ManagerAction {
    Connect(Box<ConnectionProfile>),
    /// Profiles were added, edited or removed: persist them.
    Changed,
}

impl ConnManager {
    pub fn opened() -> Self {
        Self {
            open: true,
            ..Default::default()
        }
    }

    pub fn show(&mut self, ectx: &Context, profiles: &mut Vec<ConnectionProfile>, ctx: &mut Ctx) -> Vec<ManagerAction> {
        let mut actions = Vec::new();
        if self.open {
            let mut open = true;
            egui::Window::new(format!("{} Connection Manager", icon::PLUGS_CONNECTED))
                .id(Id::unique("conn_manager"))
                .open(&mut open)
                .default_size([720.0, 420.0])
                .collapsible(false)
                .show(ectx, |ui| self.list_ui(ui, profiles, &mut actions));
            if !open {
                self.open = false;
            }
        }
        if let Some(del) = self.confirm_delete {
            let name = profiles.iter().find(|p| p.id == del).map(|p| p.name.clone()).unwrap_or_default();
            let m = egui::Modal::new(Id::unique("confirm_delete_conn")).show(ectx, |ui| {
                ui.heading("Delete connection?");
                ui.label(format!("Delete the saved connection '{name}'?"));
                let mut choice = None;
                ui.horizontal(|ui| {
                    if ui.button("Delete").clicked() {
                        choice = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(false);
                    }
                });
                choice
            });
            match if m.should_close() { Some(false) } else { m.inner } {
                Some(true) => {
                    profiles.retain(|p| p.id != del);
                    self.confirm_delete = None;
                    self.selected = None;
                    actions.push(ManagerAction::Changed);
                }
                Some(false) => self.confirm_delete = None,
                None => {}
            }
        }
        if self.editor.is_some() {
            self.editor_window(ectx, profiles, ctx, &mut actions);
        }
        actions
    }

    fn list_ui(&mut self, ui: &mut Ui, profiles: &mut Vec<ConnectionProfile>, actions: &mut Vec<ManagerAction>) {
        ui.horizontal(|ui| {
            if ui.button(format!("{} New Connection", icon::PLUS)).clicked() {
                self.editor = Some(ConnEditor::new(ConnectionProfile::default(), true));
            }
            let sel = self.selected.and_then(|id| profiles.iter().position(|p| p.id == id));
            if ui
                .add_enabled(sel.is_some(), egui::Button::new(format!("{} Edit", icon::PENCIL_SIMPLE)))
                .clicked()
                && let Some(i) = sel
            {
                self.editor = Some(ConnEditor::new(profiles[i].clone(), false));
            }
            if ui.add_enabled(sel.is_some(), egui::Button::new(format!("{} Clone", icon::COPY))).clicked()
                && let Some(i) = sel
            {
                let mut p = profiles[i].clone();
                p.id = Uuid::new_v4();
                p.name = format!("{} (copy)", p.name);
                self.selected = Some(p.id);
                profiles.push(p);
                actions.push(ManagerAction::Changed);
            }
            if ui.add_enabled(sel.is_some(), egui::Button::new(format!("{} Delete", icon::TRASH))).clicked() {
                self.confirm_delete = self.selected;
            }
        });
        ui.separator();
        let mut connect: Option<usize> = None;
        let avail = ui.available_height() - 40.0;
        TableBuilder::new(ui)
            .id_salt("conn_table")
            .striped(true)
            .sense(egui::Sense::click())
            .max_scroll_height(avail.max(100.0))
            .column(Column::initial(200.0).at_least(80.0).clip(true))
            .column(Column::remainder().at_least(120.0).clip(true))
            .column(Column::initial(130.0).clip(true))
            .header(22.0, |mut h| {
                h.col(|ui| {
                    ui.strong("Name");
                });
                h.col(|ui| {
                    ui.strong("Server");
                });
                h.col(|ui| {
                    ui.strong("Authentication");
                });
            })
            .body(|body| {
                body.rows(22.0, profiles.len(), |mut row| {
                    let p = &profiles[row.index()];
                    row.set_selected(self.selected == Some(p.id));
                    row.col(|ui| {
                        ui.label(format!("{} {}", icon::PLUGS_CONNECTED, p.name));
                    });
                    row.col(|ui| {
                        ui.label(p.summary());
                    });
                    row.col(|ui| {
                        let auth = if p.use_uri { "(from URI)".to_string() } else { p.auth.label().to_string() };
                        ui.label(auth);
                    });
                    let r = row.response();
                    if r.clicked() {
                        self.selected = Some(p.id);
                    }
                    if r.double_clicked() {
                        connect = Some(row.index());
                    }
                });
            });
        if profiles.is_empty() {
            ui.label(widgets::muted(ui, "No saved connections yet. Click \"New Connection\" to add one."));
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::RIGHT), |ui| {
            ui.horizontal(|ui| {
                let sel = self.selected.and_then(|id| profiles.iter().position(|p| p.id == id));
                if ui
                    .add_enabled(
                        sel.is_some(),
                        egui::Button::new(RichText::new(format!("{} Connect", icon::PLUGS_CONNECTED)).strong()),
                    )
                    .clicked()
                {
                    connect = sel;
                }
                if ui.button("Close").clicked() {
                    self.open = false;
                }
            });
        });
        if let Some(i) = connect {
            actions.push(ManagerAction::Connect(Box::new(profiles[i].clone())));
            self.open = false;
        }
    }

    fn editor_window(&mut self, ectx: &Context, profiles: &mut Vec<ConnectionProfile>, ctx: &mut Ctx, actions: &mut Vec<ManagerAction>) {
        let secrets_label = self.secrets_label;
        let ed = self.editor.as_mut().unwrap();
        let mut open = true;
        let mut close = false;
        let title = if ed.is_new {
            "New Connection".to_string()
        } else {
            format!("Edit Connection — {}", ed.profile.name)
        };
        egui::Window::new(title)
            .id(Id::unique("conn_editor"))
            .open(&mut open)
            .default_size([560.0, 460.0])
            .collapsible(false)
            .show(ectx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Name");
                    ui.add(egui::TextEdit::singleline(&mut ed.profile.name).desired_width(f32::INFINITY));
                });
                ui.horizontal(|ui| {
                    ui.radio_value(&mut ed.profile.use_uri, false, "Configure manually");
                    ui.radio_value(&mut ed.profile.use_uri, true, "Use a connection string (URI)");
                });
                ui.separator();
                ui.horizontal(|ui| {
                    for (t, label) in [
                        (EditorTab::Server, format!("{} Server", icon::HARD_DRIVES)),
                        (EditorTab::Auth, format!("{} Authentication", icon::KEY)),
                        (EditorTab::Tls, format!("{} SSL / TLS", icon::LOCK)),
                        (EditorTab::Advanced, format!("{} Advanced", icon::SLIDERS)),
                        (EditorTab::Uri, format!("{} URI", icon::LINK)),
                    ] {
                        ui.selectable_value(&mut ed.tab, t, label);
                    }
                });
                ui.separator();
                let manual = !ed.profile.use_uri;
                egui::Panel::bottom("conn_editor_bottom").show(ui, |ui| {
                    ui.add_space(4.0);
                    match &ed.test {
                        TestState::None => {}
                        TestState::Running(_) => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Testing connection…");
                            });
                        }
                        TestState::Ok(info) => {
                            ui.label(
                                RichText::new(format!(
                                    "{} Connected: MongoDB {} — {} ({} ms)",
                                    icon::CHECK_CIRCLE,
                                    info.version,
                                    info.topology,
                                    info.latency_ms
                                ))
                                .color(egui::Color32::from_rgb(80, 170, 90)),
                            );
                        }
                        TestState::Failed(e) => widgets::error_label(ui, e),
                    }
                    for w in ed.profile.security_warnings() {
                        ui.label(RichText::new(format!("{} {w}", icon::WARNING)).color(ui.visuals().warn_fg_color));
                    }
                    if let Some(e) = &ed.error {
                        widgets::error_label(ui, e);
                    }
                    ui.horizontal(|ui| {
                        if ui.button(format!("{} Test Connection", icon::PULSE)).clicked() {
                            ed.sync_hosts();
                            let id = ctx.send(Route::TestConnection, Request::Test { profile: ed.profile.clone() });
                            ed.test = TestState::Running(id);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button(RichText::new(format!("{} Save", icon::FLOPPY_DISK)).strong()).clicked() {
                                ed.sync_hosts();
                                // A password typed inside the URI is kept apart from it.
                                ed.profile.take_uri_password();
                                if ed.profile.name.trim().is_empty() {
                                    ed.error = Some("Name cannot be empty".into());
                                } else if ed.profile.use_uri && !(ed.profile.uri.starts_with("mongodb://") || ed.profile.uri.starts_with("mongodb+srv://")) {
                                    ed.error = Some("The URI must start with mongodb:// or mongodb+srv://".into());
                                } else if let Err(e) = ed.profile.validate() {
                                    ed.error = Some(e);
                                } else {
                                    match profiles.iter_mut().find(|p| p.id == ed.profile.id) {
                                        Some(p) => *p = ed.profile.clone(),
                                        None => profiles.push(ed.profile.clone()),
                                    }
                                    self.selected = Some(ed.profile.id);
                                    actions.push(ManagerAction::Changed);
                                    close = true;
                                }
                            }
                            if ui.button("Cancel").clicked() {
                                close = true;
                            }
                        });
                    });
                });
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match ed.tab {
                    EditorTab::Server => server_tab(ui, ed, manual),
                    EditorTab::Auth => auth_tab(ui, ed, manual, secrets_label),
                    EditorTab::Tls => tls_tab(ui, ed, manual),
                    EditorTab::Advanced => advanced_tab(ui, ed, manual),
                    EditorTab::Uri => uri_tab(ui, ed),
                });
            });
        if !open || close {
            if let Some(ed) = &self.editor
                && let TestState::Running(id) = ed.test
            {
                ctx.cancel(id);
            }
            self.editor = None;
        }
    }
}

fn manual_only(ui: &mut Ui, manual: bool) -> bool {
    if !manual {
        ui.label(widgets::muted(ui, "Settings come from the connection string. Edit it on the URI tab."));
    }
    manual
}

fn server_tab(ui: &mut Ui, ed: &mut ConnEditor, manual: bool) {
    if !manual {
        ui.label("Connection string");
        ui.add(
            egui::TextEdit::multiline(&mut ed.profile.uri)
                .font(egui::TextStyle::Monospace)
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .hint_text("mongodb://user@host:27017/?authSource=admin"),
        );
        ui.label(widgets::muted(
            ui,
            "A password typed in the URI is moved to the Authentication tab when you save, and is never written inside the URI.",
        ));
        return;
    }
    egui::Grid::new("server_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
        ui.label("Connection type");
        egui::ComboBox::from_id_salt("conn_kind")
            .selected_text(match ed.profile.kind {
                ConnectionKind::Standalone => "Direct connection (standalone / mongos)",
                ConnectionKind::ReplicaSet => "Replica set",
                ConnectionKind::Srv => "DNS seed list (mongodb+srv)",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut ed.profile.kind, ConnectionKind::Standalone, "Direct connection (standalone / mongos)");
                ui.selectable_value(&mut ed.profile.kind, ConnectionKind::ReplicaSet, "Replica set");
                ui.selectable_value(&mut ed.profile.kind, ConnectionKind::Srv, "DNS seed list (mongodb+srv)");
            });
        ui.end_row();
        match ed.profile.kind {
            ConnectionKind::Standalone => {
                ui.label("Server");
                let mut first = ed.hosts_text.lines().next().unwrap_or("").to_string();
                if ui
                    .add(egui::TextEdit::singleline(&mut first).hint_text("localhost:27017").desired_width(300.0))
                    .changed()
                {
                    ed.hosts_text = first;
                }
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut ed.profile.direct_connection, "Force direct connection (do not discover replica set)");
                ui.end_row();
            }
            ConnectionKind::ReplicaSet => {
                ui.label("Members\n(host:port, one per line)");
                ui.add(
                    egui::TextEdit::multiline(&mut ed.hosts_text)
                        .desired_rows(4)
                        .desired_width(300.0)
                        .hint_text("host1:27017\nhost2:27017"),
                );
                ui.end_row();
                ui.label("Replica set name");
                ui.add(egui::TextEdit::singleline(&mut ed.profile.replica_set).desired_width(200.0).hint_text("rs0"));
                ui.end_row();
            }
            ConnectionKind::Srv => {
                ui.label("Host name");
                let mut first = ed.hosts_text.lines().next().unwrap_or("").to_string();
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut first)
                            .hint_text("cluster0.example.mongodb.net")
                            .desired_width(300.0),
                    )
                    .changed()
                {
                    ed.hosts_text = first;
                }
                ui.end_row();
                ui.label("");
                ui.label(widgets::muted(ui, "SRV connections enable TLS by default."));
                ui.end_row();
            }
        }
        ui.label("Default database");
        ui.add(
            egui::TextEdit::singleline(&mut ed.profile.default_db)
                .desired_width(200.0)
                .hint_text("(optional)"),
        );
        ui.end_row();
    });
}

fn auth_tab(ui: &mut Ui, ed: &mut ConnEditor, manual: bool, secrets_label: &str) {
    egui::Grid::new("auth_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
        if manual {
            ui.label("Mode");
            egui::ComboBox::from_id_salt("auth_mode")
                .selected_text(ed.profile.auth.label())
                .show_ui(ui, |ui| {
                    for m in AuthMode::ALL {
                        ui.selectable_value(&mut ed.profile.auth, m, m.label());
                    }
                });
            ui.end_row();
            if ed.profile.auth != AuthMode::None {
                ui.label("User name");
                ui.add(egui::TextEdit::singleline(&mut ed.profile.username).desired_width(240.0));
                ui.end_row();
            }
        }
        let needs_pw = !manual || ed.profile.auth.needs_password();
        if needs_pw {
            ui.label("Password");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut *ed.profile.password)
                        .password(!ed.show_password)
                        .desired_width(240.0),
                );
                let eye = if ed.show_password { icon::EYE_SLASH } else { icon::EYE };
                if ui.button(eye).clicked() {
                    ed.show_password = !ed.show_password;
                }
            });
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut ed.profile.save_password, "Save password")
                .on_hover_text(format!("{secrets_label}\nIf unchecked you will be asked for it on connect."));
            ui.end_row();
        }
        if manual && matches!(ed.profile.auth, AuthMode::Default | AuthMode::ScramSha1 | AuthMode::ScramSha256) {
            ui.label("Authentication DB");
            ui.add(egui::TextEdit::singleline(&mut ed.profile.auth_db).desired_width(160.0).hint_text("admin"));
            ui.end_row();
        }
    });
    if manual && ed.profile.auth == AuthMode::X509 {
        ui.label(widgets::muted(ui, "X.509 uses the client certificate configured on the SSL / TLS tab."));
    }
}

fn tls_tab(ui: &mut Ui, ed: &mut ConnEditor, manual: bool) {
    if !manual_only(ui, manual) {
        return;
    }
    let tls = &mut ed.profile.tls;
    ui.checkbox(&mut tls.enabled, "Use SSL / TLS");
    ui.add_enabled_ui(tls.enabled, |ui| {
        egui::Grid::new("tls_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("CA certificate file");
            ui.add(egui::TextEdit::singleline(&mut tls.ca_file).desired_width(320.0).hint_text("(system roots)"));
            ui.end_row();
            ui.label("Client certificate + key (PEM)");
            ui.add(egui::TextEdit::singleline(&mut tls.cert_key_file).desired_width(320.0).hint_text("(none)"));
            ui.end_row();
        });
        ui.checkbox(&mut tls.allow_invalid_certificates, "Allow invalid certificates");
        ui.checkbox(&mut tls.allow_invalid_hostnames, "Allow invalid host names");
        if tls.allow_invalid_certificates || tls.allow_invalid_hostnames {
            ui.label(
                RichText::new(format!(
                    "{} Disabling certificate checks makes the connection vulnerable to interception.",
                    icon::WARNING
                ))
                .color(ui.visuals().warn_fg_color),
            );
        }
    });
}

fn advanced_tab(ui: &mut Ui, ed: &mut ConnEditor, manual: bool) {
    if !manual_only(ui, manual) {
        return;
    }
    egui::Grid::new("adv_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
        ui.label("Read preference");
        egui::ComboBox::from_id_salt("read_pref")
            .selected_text(ed.profile.read_preference.as_str())
            .show_ui(ui, |ui| {
                for r in ReadPref::ALL {
                    ui.selectable_value(&mut ed.profile.read_preference, r, r.as_str());
                }
            });
        ui.end_row();
        ui.label("Connect timeout (ms)");
        ui.add(egui::DragValue::new(&mut ed.profile.connect_timeout_ms).range(0..=600_000));
        ui.end_row();
        ui.label("Server selection timeout (ms)");
        ui.add(egui::DragValue::new(&mut ed.profile.server_selection_timeout_ms).range(0..=600_000));
        ui.end_row();
        ui.label("Application name");
        ui.add(egui::TextEdit::singleline(&mut ed.profile.app_name).desired_width(200.0));
        ui.end_row();
        ui.label("Extra URI options");
        ui.add(
            egui::TextEdit::singleline(&mut ed.profile.extra_options)
                .desired_width(320.0)
                .hint_text("w=majority&retryWrites=false"),
        );
        ui.end_row();
    });
}

fn uri_tab(ui: &mut Ui, ed: &mut ConnEditor) {
    ed.sync_hosts();
    ui.label(RichText::new("Generated connection string").strong());
    let mut shown = ed.profile.to_uri(false);
    ui.add(
        egui::TextEdit::multiline(&mut shown)
            .font(egui::TextStyle::Monospace)
            .desired_rows(3)
            .desired_width(f32::INFINITY)
            .interactive(true),
    );
    // Copied without the password: clipboard managers keep a history that
    // any application can read.
    if ui.button(format!("{} Copy (password hidden)", icon::COPY)).clicked() {
        ui.ctx().copy_text(ed.profile.to_uri(false));
    }
    ui.add_space(12.0);
    ui.separator();
    ui.label(RichText::new("Import from a connection string").strong());
    ui.add(
        egui::TextEdit::multiline(&mut ed.uri_import)
            .font(egui::TextStyle::Monospace)
            .desired_rows(3)
            .desired_width(f32::INFINITY)
            .hint_text("mongodb://…"),
    );
    if ui.button(format!("{} Fill fields from URI", icon::DOWNLOAD_SIMPLE)).clicked() {
        let uri = ed.uri_import.clone();
        match ed.profile.apply_uri(&uri) {
            Ok(()) => {
                ed.profile.use_uri = false;
                ed.hosts_text = ed.profile.hosts.join("\n");
                ed.error = None;
                ed.tab = EditorTab::Server;
            }
            Err(e) => ed.error = Some(e),
        }
    }
}
