//! Toolbar tools: Export, Import, Users and the Tasks panel.

use std::collections::HashMap;

use egui::{Id, RichText, Ui};
use egui_extras::{Column, TableBuilder};
use egui_phosphor::regular as icon;
use morgoth_core::bson::{Bson, Document, doc};
use morgoth_core::ejson;
use morgoth_core::password::Password;
use morgoth_core::transfer::{self, ExportFormat, ExportSpec, ImportFormat};

use super::{Ctx, Route, widgets};
use crate::backend::{Backend, ConnId, Reply, ReqId, Request, TaskState};

pub enum Outcome {
    Submit(Box<Request>),
    Cancel,
}

// ---------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------

pub struct ExportDialog {
    pub conn: ConnId,
    pub db: String,
    pub coll: String,
    filter: String,
    projection: String,
    sort: String,
    format: ExportFormat,
    path: String,
    error: Option<String>,
}

impl ExportDialog {
    pub fn new(conn: ConnId, db: String, coll: String, filter: String, projection: String, sort: String) -> Self {
        let format = ExportFormat::JsonArray;
        let path = transfer::default_export_path(&coll, format);
        Self {
            conn,
            db,
            coll,
            filter,
            projection,
            sort,
            format,
            path,
            error: None,
        }
    }

    pub fn show(&mut self, ectx: &egui::Context) -> Option<Outcome> {
        let mut out = None;
        let m = egui::Modal::new(Id::unique("export_dialog")).show(ectx, |ui| {
            ui.set_width(520.0);
            ui.heading(format!("{} Export — {}.{}", icon::EXPORT, self.db, self.coll));
            ui.add_space(4.0);
            egui::Grid::new("export_grid").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                ui.label("Format");
                let before = self.format;
                egui::ComboBox::from_id_salt("export_format")
                    .selected_text(self.format.label())
                    .width(260.0)
                    .show_ui(ui, |ui| {
                        for f in [ExportFormat::JsonArray, ExportFormat::JsonLines, ExportFormat::Csv] {
                            ui.selectable_value(&mut self.format, f, f.label());
                        }
                    });
                if before != self.format {
                    self.path = transfer::with_extension(&self.path, self.format);
                }
                ui.end_row();
                ui.label("File");
                ui.add(egui::TextEdit::singleline(&mut self.path).desired_width(400.0));
                ui.end_row();
                ui.label("Query");
                widgets::query_field(ui, "export_filter", &mut self.filter, "{} (all documents)", 400.0);
                ui.end_row();
                ui.label("Projection");
                widgets::query_field(ui, "export_projection", &mut self.projection, "{} (all fields)", 400.0);
                ui.end_row();
                ui.label("Sort");
                widgets::query_field(ui, "export_sort", &mut self.sort, "{}", 400.0);
                ui.end_row();
            });
            ui.label(widgets::muted(
                ui,
                match self.format {
                    ExportFormat::Csv => "Nested documents become dotted columns (address.city); arrays are written as JSON.",
                    _ => "Relaxed Extended JSON: re-importable here, with mongoimport or Studio 3T.",
                },
            ));
            if let Some(e) = &self.error {
                widgets::error_label(ui, e);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(RichText::new(format!("{} Export", icon::EXPORT)).strong()).clicked() {
                    match self.spec() {
                        Ok(spec) => {
                            out = Some(Outcome::Submit(Box::new(Request::Export {
                                conn: self.conn,
                                db: self.db.clone(),
                                coll: self.coll.clone(),
                                spec,
                            })))
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
                if ui.button("Cancel").clicked() {
                    out = Some(Outcome::Cancel);
                }
            });
        });
        if m.should_close() && out.is_none() {
            out = Some(Outcome::Cancel);
        }
        out
    }

    fn spec(&self) -> Result<ExportSpec, String> {
        if self.path.trim().is_empty() {
            return Err("Choose a file to export to".into());
        }
        let filter = ejson::parse_document(&self.filter).map_err(|e| format!("Query: {e}"))?;
        let projection = ejson::parse_document(&self.projection).map_err(|e| format!("Projection: {e}"))?;
        let sort = ejson::parse_document(&self.sort).map_err(|e| format!("Sort: {e}"))?;
        let path = transfer::expand_path(&self.path);
        if path.is_dir() {
            return Err(format!("{} is a folder: add a file name", path.display()));
        }
        Ok(ExportSpec {
            filter,
            projection: Some(projection),
            sort: Some(sort),
            format: self.format,
            path: path.display().to_string(),
        })
    }
}

// ---------------------------------------------------------------------------
// Import
// ---------------------------------------------------------------------------

pub struct ImportDialog {
    pub conn: ConnId,
    pub db: String,
    coll: String,
    /// The collection name follows the file name until the user types one.
    auto_coll: bool,
    path: String,
    format: ImportFormat,
    error: Option<String>,
}

impl ImportDialog {
    pub fn new(conn: ConnId, db: String, coll: Option<String>) -> Self {
        let path = transfer::home_dir()
            .map(|h| format!("{}{}", h.display(), std::path::MAIN_SEPARATOR))
            .unwrap_or_default();
        Self {
            conn,
            db,
            auto_coll: coll.is_none(),
            coll: coll.unwrap_or_default(),
            path,
            format: ImportFormat::Json,
            error: None,
        }
    }

    pub fn show(&mut self, ectx: &egui::Context) -> Option<Outcome> {
        let mut out = None;
        let m = egui::Modal::new(Id::unique("import_dialog")).show(ectx, |ui| {
            ui.set_width(520.0);
            ui.heading(format!("{} Import into {}", icon::DOWNLOAD_SIMPLE, self.db));
            ui.add_space(4.0);
            egui::Grid::new("import_grid").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                ui.label("File");
                let r = ui.add(egui::TextEdit::singleline(&mut self.path).hint_text("~/data.json").desired_width(400.0));
                if r.changed() {
                    self.format = ImportFormat::from_path(&self.path);
                    if self.auto_coll {
                        let stem = std::path::Path::new(self.path.trim())
                            .file_stem()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_default();
                        if !stem.is_empty() && !self.path.trim().ends_with(['/', '\\']) {
                            self.coll = stem;
                        }
                    }
                }
                ui.end_row();
                ui.label("Format");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut self.format, ImportFormat::Json, "JSON");
                    ui.radio_value(&mut self.format, ImportFormat::Csv, "CSV");
                });
                ui.end_row();
                ui.label("Database");
                ui.add(egui::TextEdit::singleline(&mut self.db).desired_width(400.0));
                ui.end_row();
                ui.label("Collection");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.coll)
                            .hint_text("created if it does not exist")
                            .desired_width(400.0),
                    )
                    .changed()
                {
                    self.auto_coll = false;
                }
                ui.end_row();
            });
            ui.label(widgets::muted(
                ui,
                match self.format {
                    ImportFormat::Json => "A JSON array, one document per line, or a single document (Extended JSON or shell syntax).",
                    ImportFormat::Csv => "First row = field names (dotted names create sub-documents); types are inferred.",
                },
            ));
            if let Some(e) = &self.error {
                widgets::error_label(ui, e);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(RichText::new(format!("{} Import", icon::DOWNLOAD_SIMPLE)).strong()).clicked() {
                    let p = transfer::expand_path(&self.path);
                    if !p.is_file() {
                        self.error = Some(format!("File not found: {}", p.display()));
                    } else if let Err(e) = morgoth_core::client::validate_database_name(self.db.trim()) {
                        self.error = Some(e.to_string());
                    } else if let Err(e) = morgoth_core::client::validate_collection_name(self.coll.trim()) {
                        self.error = Some(e.to_string());
                    } else {
                        out = Some(Outcome::Submit(Box::new(Request::Import {
                            conn: self.conn,
                            db: self.db.trim().to_string(),
                            coll: self.coll.trim().to_string(),
                            path: p.display().to_string(),
                            format: self.format,
                        })));
                    }
                }
                if ui.button("Cancel").clicked() {
                    out = Some(Outcome::Cancel);
                }
            });
        });
        if m.should_close() && out.is_none() {
            out = Some(Outcome::Cancel);
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Users
// ---------------------------------------------------------------------------

struct UserRow {
    user: String,
    db: String,
    roles: Vec<String>,
}

#[derive(Default)]
struct NewUser {
    name: String,
    password: Password,
    roles: String,
}

pub struct UsersWindow {
    pub conn: ConnId,
    db: String,
    users: Option<Result<Vec<UserRow>, String>>,
    list_req: Option<ReqId>,
    change_req: Option<ReqId>,
    form: Option<NewUser>,
    confirm_drop: Option<String>,
    message: Option<String>,
    started: bool,
}

fn parse_roles(text: &str, db: &str) -> Vec<Bson> {
    text.split(',')
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|r| match r.split_once('@') {
            Some((role, on)) => Bson::Document(doc! { "role": role.trim(), "db": on.trim() }),
            None => Bson::Document(doc! { "role": r, "db": db }),
        })
        .collect()
}

fn users_from(reply: &Document) -> Vec<UserRow> {
    let Ok(list) = reply.get_array("users") else { return Vec::new() };
    list.iter()
        .filter_map(|u| u.as_document())
        .map(|u| UserRow {
            user: u.get_str("user").unwrap_or_default().to_string(),
            db: u.get_str("db").unwrap_or_default().to_string(),
            roles: u
                .get_array("roles")
                .map(|rs| {
                    rs.iter()
                        .filter_map(|r| r.as_document())
                        .map(|r| format!("{}@{}", r.get_str("role").unwrap_or("?"), r.get_str("db").unwrap_or("?")))
                        .collect()
                })
                .unwrap_or_default(),
        })
        .collect()
}

impl UsersWindow {
    pub fn new(conn: ConnId, db: String) -> Self {
        Self {
            conn,
            db: if db.is_empty() { "admin".into() } else { db },
            users: None,
            list_req: None,
            change_req: None,
            form: None,
            confirm_drop: None,
            message: None,
            started: false,
        }
    }

    pub fn pending(&self) -> Vec<ReqId> {
        self.list_req.into_iter().chain(self.change_req).collect()
    }

    fn refresh(&mut self, ctx: &mut Ctx) {
        let req = Request::RunCommand {
            conn: self.conn,
            db: self.db.clone(),
            cmd: doc! { "usersInfo": 1 },
        };
        self.list_req = Some(ctx.send(Route::Users, req));
    }

    pub fn on_response(&mut self, req: ReqId, result: Result<Reply, String>, ctx: &mut Ctx) {
        if Some(req) == self.list_req {
            self.list_req = None;
            self.users = Some(match result {
                Ok(Reply::Command(d)) => Ok(users_from(&d)),
                Ok(_) => Ok(Vec::new()),
                Err(e) => Err(e),
            });
        } else if Some(req) == self.change_req {
            self.change_req = None;
            match result {
                Ok(Reply::Command(_)) => {
                    self.form = None;
                    ctx.status.info(self.message.take().unwrap_or_default());
                    self.refresh(ctx);
                }
                Ok(_) => {}
                Err(e) => {
                    self.message = Some(format!("error: {e}"));
                    ctx.status.error(e);
                }
            }
        }
    }

    /// Returns false once the window is closed.
    pub fn show(&mut self, ectx: &egui::Context, ctx: &mut Ctx, dbs: &[String]) -> bool {
        if !self.started {
            self.started = true;
            self.refresh(ctx);
        }
        let mut open = true;
        let title = format!("{} Users — {}", icon::USERS, ctx.conn_name(self.conn));
        egui::Window::new(title)
            .id(Id::unique(("users_window", self.conn)))
            .open(&mut open)
            .default_size([620.0, 380.0])
            .collapsible(false)
            .show(ectx, |ui| self.ui(ui, ctx, dbs));
        open
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut Ctx, dbs: &[String]) {
        ui.horizontal(|ui| {
            ui.label("Database");
            let before = self.db.clone();
            egui::ComboBox::from_id_salt("users_db").selected_text(&self.db).show_ui(ui, |ui| {
                let mut names: Vec<&String> = dbs.iter().collect();
                let admin = "admin".to_string();
                if !names.contains(&&admin) {
                    names.insert(0, &admin);
                }
                for n in names {
                    ui.selectable_value(&mut self.db, n.clone(), n);
                }
            });
            if before != self.db {
                self.refresh(ctx);
            }
            if ui.button(icon::ARROW_CLOCKWISE).on_hover_text("Refresh").clicked() {
                self.refresh(ctx);
            }
            if ui.button(format!("{} Add User…", icon::USER_PLUS)).clicked() {
                self.form = Some(NewUser {
                    roles: "readWrite".into(),
                    ..Default::default()
                });
            }
            if self.list_req.is_some() || self.change_req.is_some() {
                ui.spinner();
            }
        });
        ui.separator();

        if let Some(f) = &mut self.form {
            let mut submit = false;
            let mut cancel = false;
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.strong(format!("New user in {}", self.db));
                egui::Grid::new("new_user").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
                    ui.label("User name");
                    ui.add(egui::TextEdit::singleline(&mut f.name).desired_width(260.0));
                    ui.end_row();
                    ui.label("Password");
                    ui.add(egui::TextEdit::singleline(&mut *f.password).password(true).desired_width(260.0));
                    ui.end_row();
                    ui.label("Roles");
                    ui.add(
                        egui::TextEdit::singleline(&mut f.roles)
                            .hint_text("readWrite, read@otherDb")
                            .desired_width(260.0),
                    );
                    ui.end_row();
                });
                ui.label(widgets::muted(ui, "Comma-separated; role@db grants on another database."));
                ui.horizontal(|ui| {
                    submit = ui.button(format!("{} Create", icon::CHECK)).clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
            if cancel {
                self.form = None;
            } else if submit {
                let f = self.form.as_ref().unwrap();
                if f.name.trim().is_empty() || f.password.is_empty() {
                    self.message = Some("error: enter a user name and a password".into());
                } else {
                    let cmd = doc! {
                        "createUser": f.name.trim(),
                        "pwd": f.password.as_str(),
                        "roles": parse_roles(&f.roles, &self.db),
                    };
                    self.message = Some(format!("User '{}' created", f.name.trim()));
                    let req = Request::RunCommand {
                        conn: self.conn,
                        db: self.db.clone(),
                        cmd,
                    };
                    self.change_req = Some(ctx.send(Route::Users, req));
                }
            }
            ui.separator();
        }
        if let Some(m) = &self.message
            && let Some(e) = m.strip_prefix("error: ")
        {
            widgets::error_label(ui, e);
        }

        match &self.users {
            None => {
                ui.spinner();
            }
            Some(Err(e)) => widgets::error_label(ui, e),
            Some(Ok(list)) if list.is_empty() => {
                ui.label(widgets::muted(ui, format!("No users defined in '{}'.", self.db)));
            }
            Some(Ok(list)) => {
                let mut drop_user = None;
                TableBuilder::new(ui)
                    .striped(true)
                    .resizable(true)
                    .column(Column::initial(160.0))
                    .column(Column::initial(90.0))
                    .column(Column::remainder())
                    .column(Column::exact(32.0))
                    .header(22.0, |mut h| {
                        h.col(|ui| {
                            ui.strong("User");
                        });
                        h.col(|ui| {
                            ui.strong("Database");
                        });
                        h.col(|ui| {
                            ui.strong("Roles");
                        });
                        h.col(|_| {});
                    })
                    .body(|body| {
                        body.rows(22.0, list.len(), |mut row| {
                            let u = &list[row.index()];
                            row.col(|ui| {
                                ui.label(format!("{} {}", icon::USER, u.user));
                            });
                            row.col(|ui| {
                                ui.label(&u.db);
                            });
                            row.col(|ui| {
                                ui.add(egui::Label::new(u.roles.join(", ")).truncate());
                            });
                            row.col(|ui| {
                                if ui
                                    .small_button(RichText::new(icon::TRASH).color(ui.visuals().error_fg_color))
                                    .on_hover_text("Drop user")
                                    .clicked()
                                {
                                    drop_user = Some(u.user.clone());
                                }
                            });
                        });
                    });
                if drop_user.is_some() {
                    self.confirm_drop = drop_user;
                }
            }
        }

        if let Some(name) = self.confirm_drop.clone() {
            let mut choice = None;
            egui::Modal::new(Id::unique("confirm_drop_user")).show(ui.ctx(), |ui| {
                ui.heading("Drop user?");
                ui.label(format!("Drop user '{name}' from database '{}'?", self.db));
                ui.horizontal(|ui| {
                    if ui
                        .button(RichText::new(format!("{} Drop User", icon::TRASH)).color(ui.visuals().error_fg_color))
                        .clicked()
                    {
                        choice = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(false);
                    }
                });
            });
            match choice {
                Some(true) => {
                    self.confirm_drop = None;
                    self.message = Some(format!("User '{name}' dropped"));
                    let req = Request::RunCommand {
                        conn: self.conn,
                        db: self.db.clone(),
                        cmd: doc! { "dropUser": name },
                    };
                    self.change_req = Some(ctx.send(Route::Users, req));
                }
                Some(false) => self.confirm_drop = None,
                None => {}
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Tasks
// ---------------------------------------------------------------------------

fn short_duration(d: std::time::Duration) -> String {
    let ms = d.as_millis();
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.1} s", d.as_secs_f64())
    } else {
        format!("{}m {:02}s", ms / 60_000, (ms / 1000) % 60)
    }
}

/// The Tasks panel. Returns false when the user closes it.
pub fn tasks_panel(ui: &mut Ui, backend: &Backend, conn_names: &HashMap<ConnId, String>) -> bool {
    let mut open = true;
    let tasks = backend.tasks();
    let running = tasks.iter().filter(|t| t.state == TaskState::Running).count();
    ui.horizontal(|ui| {
        ui.strong(format!("{} Tasks", icon::LIST_CHECKS));
        ui.label(widgets::muted(ui, format!("{running} running · {} total", tasks.len())));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button(icon::X).on_hover_text("Close").clicked() {
                open = false;
            }
            if ui
                .add_enabled(tasks.len() > running, egui::Button::new(format!("{} Clear finished", icon::BROOM)).small())
                .clicked()
            {
                backend.clear_finished_tasks();
            }
        });
    });
    if running > 0 {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
    }
    if tasks.is_empty() {
        ui.label(widgets::muted(ui, "No tasks yet: queries, edits, exports and imports appear here."));
        return open;
    }
    TableBuilder::new(ui)
        .striped(true)
        .resizable(true)
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::exact(24.0))
        .column(Column::initial(320.0).clip(true))
        .column(Column::initial(140.0).clip(true))
        .column(Column::initial(70.0))
        .column(Column::initial(70.0))
        .column(Column::remainder().clip(true))
        .column(Column::exact(64.0))
        .header(20.0, |mut h| {
            for t in ["", "Task", "Connection", "Started", "Duration", "Result", ""] {
                h.col(|ui| {
                    ui.strong(t);
                });
            }
        })
        .body(|body| {
            body.rows(20.0, tasks.len(), |mut row| {
                let t = &tasks[row.index()];
                row.col(|ui| match &t.state {
                    TaskState::Running => {
                        ui.spinner();
                    }
                    TaskState::Done(_) => {
                        ui.label(RichText::new(icon::CHECK_CIRCLE).color(widgets::accent(ui, (120, 200, 120), (30, 130, 50))));
                    }
                    TaskState::Failed(_) => {
                        ui.label(RichText::new(icon::X_CIRCLE).color(ui.visuals().error_fg_color));
                    }
                    TaskState::Cancelled => {
                        ui.label(widgets::muted(ui, icon::PROHIBIT));
                    }
                });
                row.col(|ui| {
                    ui.add(egui::Label::new(&t.title).truncate());
                });
                row.col(|ui| {
                    let name = t.conn.and_then(|c| conn_names.get(&c).cloned()).unwrap_or_default();
                    ui.add(egui::Label::new(widgets::muted(ui, name)).truncate());
                });
                row.col(|ui| {
                    ui.label(t.started_at.format("%H:%M:%S").to_string());
                });
                row.col(|ui| {
                    ui.label(short_duration(t.elapsed()));
                });
                row.col(|ui| {
                    match &t.state {
                        TaskState::Running => ui.label(widgets::muted(ui, "Running…")),
                        TaskState::Done(m) => ui.add(egui::Label::new(m).truncate()),
                        TaskState::Failed(e) => ui
                            .add(egui::Label::new(RichText::new(e).color(ui.visuals().error_fg_color)).truncate())
                            .on_hover_text(e),
                        TaskState::Cancelled => ui.label(widgets::muted(ui, "Cancelled")),
                    };
                });
                row.col(|ui| {
                    if t.state == TaskState::Running && ui.small_button(format!("{} Stop", icon::STOP)).clicked() {
                        backend.cancel(t.id);
                    }
                });
            });
        });
    open
}
