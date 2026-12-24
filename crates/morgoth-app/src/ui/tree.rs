//! Left-hand connection tree: connections > databases > collections > indexes.

use egui::{Id, RichText, Ui};
use egui_phosphor::regular as icon;
use morgoth_core::client::{CollectionInfo, CollectionKind, DatabaseInfo, IndexInfo, ServerInfo};
use morgoth_core::connection::ConnectionProfile;
use morgoth_core::ejson;

use super::{AppAction, Confirm, Ctx, Prompt, PromptKind, Route, widgets};
use crate::backend::{ConnId, Mutation, Reply, Request};

pub enum Load<T> {
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    fn needs_load(&self) -> bool {
        matches!(self, Load::Idle)
    }
}

pub enum ConnState {
    Connecting,
    Connected(ServerInfo),
    Failed(String),
}

pub struct CollNode {
    pub info: CollectionInfo,
    pub indexes: Load<Vec<IndexInfo>>,
}

pub struct DbNode {
    pub info: DatabaseInfo,
    pub colls: Load<Vec<CollNode>>,
}

pub struct ConnNode {
    pub profile: ConnectionProfile,
    pub state: ConnState,
    pub dbs: Load<Vec<DbNode>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Selection {
    pub conn: Option<ConnId>,
    pub db: Option<String>,
    pub coll: Option<String>,
}

#[derive(Default)]
pub struct Tree {
    pub conns: Vec<ConnNode>,
    pub filter: String,
    pub selected: Selection,
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{bytes} B") } else { format!("{v:.1} {}", UNITS[u]) }
}

impl Tree {
    pub fn find_mut(&mut self, conn: ConnId) -> Option<&mut ConnNode> {
        self.conns.iter_mut().find(|c| c.profile.id == conn)
    }

    pub fn is_open(&self, conn: ConnId) -> bool {
        self.conns.iter().any(|c| c.profile.id == conn)
    }

    pub fn remove(&mut self, conn: ConnId) {
        self.conns.retain(|c| c.profile.id != conn);
        if self.selected.conn == Some(conn) {
            self.selected = Selection::default();
        }
    }

    pub fn on_response(&mut self, conn: ConnId, result: Result<Reply, String>) {
        let Some(node) = self.find_mut(conn) else { return };
        match result {
            Ok(Reply::Databases(list)) => {
                node.dbs = Load::Ready(list.into_iter().map(|info| DbNode { info, colls: Load::Idle }).collect());
            }
            Ok(Reply::Collections { db, list }) => {
                if let Load::Ready(dbs) = &mut node.dbs
                    && let Some(d) = dbs.iter_mut().find(|d| d.info.name == db)
                {
                    d.colls = Load::Ready(list.into_iter().map(|info| CollNode { info, indexes: Load::Idle }).collect());
                }
            }
            Ok(Reply::Indexes { db, coll, list }) => {
                if let Some(c) = node.coll_mut(&db, &coll) {
                    c.indexes = Load::Ready(list);
                }
            }
            Ok(_) => {}
            Err(e) => {
                // Attribute the error to whatever is still loading.
                if matches!(node.dbs, Load::Loading) {
                    node.dbs = Load::Failed(e);
                } else if let Load::Ready(dbs) = &mut node.dbs {
                    for d in dbs.iter_mut() {
                        if matches!(d.colls, Load::Loading) {
                            d.colls = Load::Failed(e.clone());
                        }
                        if let Load::Ready(cs) = &mut d.colls {
                            for c in cs.iter_mut() {
                                if matches!(c.indexes, Load::Loading) {
                                    c.indexes = Load::Failed(e.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn refresh_databases(&mut self, conn: ConnId, ctx: &mut Ctx) {
        if let Some(node) = self.find_mut(conn)
            && matches!(node.state, ConnState::Connected(_))
        {
            node.dbs = Load::Loading;
            ctx.send(Route::Tree(conn), Request::ListDatabases { conn });
        }
    }

    pub fn refresh_collections(&mut self, conn: ConnId, db: &str, ctx: &mut Ctx) {
        let Some(node) = self.find_mut(conn) else { return };
        match &mut node.dbs {
            Load::Ready(dbs) => match dbs.iter_mut().find(|d| d.info.name == db) {
                Some(d) => {
                    d.colls = Load::Loading;
                    ctx.send(Route::Tree(conn), Request::ListCollections { conn, db: db.to_string() });
                }
                None => self.refresh_databases(conn, ctx),
            },
            _ => self.refresh_databases(conn, ctx),
        }
    }

    pub fn refresh_indexes(&mut self, conn: ConnId, db: &str, coll: &str, ctx: &mut Ctx) {
        if let Some(c) = self.find_mut(conn).and_then(|n| n.coll_mut(db, coll)) {
            c.indexes = Load::Loading;
            ctx.send(
                Route::Tree(conn),
                Request::ListIndexes {
                    conn,
                    db: db.into(),
                    coll: coll.into(),
                },
            );
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut Ctx) {
        ui.horizontal(|ui| {
            ui.label(icon::MAGNIFYING_GLASS);
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("Filter databases / collections")
                    .desired_width(f32::INFINITY),
            );
        });
        ui.separator();
        if self.conns.is_empty() {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                ui.label(widgets::muted(ui, "No open connections"));
                if ui.button(format!("{} Connect…", icon::PLUGS_CONNECTED)).clicked() {
                    ctx.actions.push(AppAction::ShowConnectionManager);
                }
            });
            return;
        }
        let filter = self.filter.to_lowercase();
        let mut new_sel: Option<Selection> = None;
        let mut loads: Vec<LoadReq> = Vec::new();
        egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
            for node in &self.conns {
                conn_ui(ui, node, &self.selected, &filter, ctx, &mut new_sel, &mut loads);
            }
        });
        if let Some(s) = new_sel {
            self.selected = s;
        }
        for l in loads {
            match l {
                LoadReq::Dbs(c) => self.refresh_databases(c, ctx),
                LoadReq::Colls(c, db) => self.refresh_collections(c, &db, ctx),
                LoadReq::Indexes(c, db, coll) => self.refresh_indexes(c, &db, &coll, ctx),
            }
        }
    }
}

impl ConnNode {
    fn coll_mut(&mut self, db: &str, coll: &str) -> Option<&mut CollNode> {
        let Load::Ready(dbs) = &mut self.dbs else { return None };
        let d = dbs.iter_mut().find(|d| d.info.name == db)?;
        let Load::Ready(cs) = &mut d.colls else { return None };
        cs.iter_mut().find(|c| c.info.name == coll)
    }
}

enum LoadReq {
    Dbs(ConnId),
    Colls(ConnId, String),
    Indexes(ConnId, String, String),
}

fn status_line<T>(ui: &mut Ui, load: &Load<T>) {
    match load {
        Load::Loading => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(widgets::muted(ui, "Loading…"));
            });
        }
        Load::Failed(e) => widgets::error_label(ui, e),
        _ => {}
    }
}

fn conn_ui(ui: &mut Ui, node: &ConnNode, sel: &Selection, filter: &str, ctx: &mut Ctx, new_sel: &mut Option<Selection>, loads: &mut Vec<LoadReq>) {
    let conn = node.profile.id;
    let id = Id::unique(("tree_conn", conn));
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true);
    if !filter.is_empty() {
        state.set_open(true);
    }
    let this_sel = Selection {
        conn: Some(conn),
        db: None,
        coll: None,
    };
    let header = state.show_header(ui, |ui| {
        let (ic, color) = match &node.state {
            ConnState::Connecting => (icon::CIRCLE_NOTCH, ui.visuals().weak_text_color()),
            ConnState::Connected(_) => (icon::PLUGS_CONNECTED, egui::Color32::from_rgb(80, 170, 90)),
            ConnState::Failed(_) => (icon::PLUGS, ui.visuals().error_fg_color),
        };
        let text = RichText::new(format!("{} {}", ic, node.profile.name)).strong().color(color);
        let r = ui.selectable_label(*sel == this_sel, text);
        let r = match &node.state {
            ConnState::Connected(info) => r.on_hover_text(format!(
                "{}\nMongoDB {} — {}\nlatency {} ms",
                node.profile.summary(),
                info.version,
                info.topology,
                info.latency_ms
            )),
            ConnState::Failed(e) => r.on_hover_text(e),
            ConnState::Connecting => r.on_hover_text("Connecting…"),
        };
        if r.clicked() {
            *new_sel = Some(this_sel.clone());
        }
        r.context_menu(|ui| {
            *new_sel = Some(this_sel.clone());
            if ui.button(format!("{} Open Shell", icon::TERMINAL_WINDOW)).clicked() {
                ctx.actions.push(AppAction::OpenShell {
                    conn,
                    db: node.profile.default_db.clone(),
                });
            }
            if ui.button(format!("{} Add Database…", icon::PLUS)).clicked() {
                ctx.actions.push(AppAction::Prompt(Prompt {
                    title: "Add Database".into(),
                    label: "Database name".into(),
                    value: String::new(),
                    second: Some(("First collection".into(), "collection1".into())),
                    kind: PromptKind::CreateDatabase { conn },
                    password: false,
                }));
            }
            if ui.button(format!("{} Refresh", icon::ARROW_CLOCKWISE)).clicked() {
                ctx.actions.push(AppAction::RefreshDatabases(conn));
            }
            if ui.button(format!("{} Manage Users…", icon::USERS)).clicked() {
                ctx.actions.push(AppAction::ShowUsers { conn, db: String::new() });
            }
            ui.separator();
            if ui.button(format!("{} Disconnect", icon::PLUGS)).clicked() {
                ctx.actions.push(AppAction::Disconnect(conn));
            }
        });
    });
    header.body(|ui| {
        if let ConnState::Failed(e) = &node.state {
            widgets::error_label(ui, e);
            return;
        }
        if matches!(node.state, ConnState::Connecting) {
            ui.spinner();
            return;
        }
        if node.dbs.needs_load() {
            loads.push(LoadReq::Dbs(conn));
        }
        status_line(ui, &node.dbs);
        if let Load::Ready(dbs) = &node.dbs {
            for d in dbs {
                db_ui(ui, conn, d, sel, filter, ctx, new_sel, loads);
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn db_ui(ui: &mut Ui, conn: ConnId, d: &DbNode, sel: &Selection, filter: &str, ctx: &mut Ctx, new_sel: &mut Option<Selection>, loads: &mut Vec<LoadReq>) {
    let db = d.info.name.clone();
    let db_matches = filter.is_empty() || db.to_lowercase().contains(filter);
    let coll_matches = match &d.colls {
        Load::Ready(cs) => cs.iter().any(|c| c.info.name.to_lowercase().contains(filter)),
        _ => false,
    };
    if !db_matches && !coll_matches {
        return;
    }
    let id = Id::unique(("tree_db", conn, &db));
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
    if !filter.is_empty() && coll_matches {
        state.set_open(true);
    }
    let this_sel = Selection {
        conn: Some(conn),
        db: Some(db.clone()),
        coll: None,
    };
    let header = state.show_header(ui, |ui| {
        let r = ui.selectable_label(*sel == this_sel, format!("{} {}", icon::DATABASE, db));
        let r = if d.info.size_on_disk > 0 {
            r.on_hover_text(format!("Size on disk: {}", human_size(d.info.size_on_disk)))
        } else {
            r
        };
        if r.clicked() {
            *new_sel = Some(this_sel.clone());
        }
        r.context_menu(|ui| {
            *new_sel = Some(this_sel.clone());
            if ui.button(format!("{} Open Shell", icon::TERMINAL_WINDOW)).clicked() {
                ctx.actions.push(AppAction::OpenShell { conn, db: db.clone() });
            }
            if ui.button(format!("{} Add Collection…", icon::PLUS)).clicked() {
                ctx.actions.push(AppAction::Prompt(Prompt {
                    title: format!("Add Collection to {db}"),
                    label: "Collection name".into(),
                    value: String::new(),
                    second: None,
                    kind: PromptKind::CreateCollection { conn, db: db.clone() },
                    password: false,
                }));
            }
            if ui.button(format!("{} Refresh", icon::ARROW_CLOCKWISE)).clicked() {
                ctx.actions.push(AppAction::RefreshCollections { conn, db: db.clone() });
            }
            if ui.button(format!("{} Import…", icon::DOWNLOAD_SIMPLE)).clicked() {
                ctx.actions.push(AppAction::Import {
                    conn,
                    db: db.clone(),
                    coll: None,
                });
            }
            if ui.button(format!("{} Manage Users…", icon::USERS)).clicked() {
                ctx.actions.push(AppAction::ShowUsers { conn, db: db.clone() });
            }
            if ui.button(format!("{} Copy Name", icon::COPY)).clicked() {
                ui.ctx().copy_text(db.clone());
            }
            ui.separator();
            if ui
                .button(RichText::new(format!("{} Drop Database…", icon::TRASH)).color(ui.visuals().error_fg_color))
                .clicked()
            {
                ctx.actions.push(AppAction::Confirm(Confirm {
                    title: "Drop Database".into(),
                    message: format!("Drop database '{db}' and ALL of its collections?\nThis cannot be undone."),
                    conn,
                    op: Mutation::DropDatabase { db: db.clone() },
                    refresh_db: None,
                }));
            }
        });
    });
    header.body(|ui| {
        if d.colls.needs_load() {
            loads.push(LoadReq::Colls(conn, db.clone()));
        }
        status_line(ui, &d.colls);
        if let Load::Ready(cs) = &d.colls {
            if cs.is_empty() {
                ui.label(widgets::muted(ui, "(no collections)"));
            }
            for c in cs {
                if !filter.is_empty() && !db_matches && !c.info.name.to_lowercase().contains(filter) {
                    continue;
                }
                coll_ui(ui, conn, &db, c, sel, ctx, new_sel, loads);
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn coll_ui(ui: &mut Ui, conn: ConnId, db: &str, c: &CollNode, sel: &Selection, ctx: &mut Ctx, new_sel: &mut Option<Selection>, loads: &mut Vec<LoadReq>) {
    let name = c.info.name.clone();
    let id = Id::unique(("tree_coll", conn, db, &name));
    let state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
    let this_sel = Selection {
        conn: Some(conn),
        db: Some(db.to_string()),
        coll: Some(name.clone()),
    };
    let ic = match c.info.kind {
        CollectionKind::Collection => icon::TABLE,
        CollectionKind::View => icon::EYE,
        CollectionKind::Timeseries => icon::CHART_LINE,
    };
    let header = state.show_header(ui, |ui| {
        let r = ui.selectable_label(*sel == this_sel, format!("{ic} {name}"));
        if r.clicked() {
            *new_sel = Some(this_sel.clone());
        }
        if r.double_clicked() {
            ctx.actions.push(AppAction::OpenDefault {
                conn,
                db: db.to_string(),
                coll: name.clone(),
            });
        }
        r.context_menu(|ui| {
            *new_sel = Some(this_sel.clone());
            if ui.button(format!("{} Open Collection Tab", icon::TABLE)).clicked() {
                ctx.actions.push(AppAction::OpenCollection {
                    conn,
                    db: db.to_string(),
                    coll: name.clone(),
                });
            }
            if ui.button(format!("{} Aggregate", icon::FUNNEL)).clicked() {
                ctx.actions.push(AppAction::OpenAggregate {
                    conn,
                    db: db.to_string(),
                    coll: name.clone(),
                });
            }
            if ui.button(format!("{} Open Shell", icon::TERMINAL_WINDOW)).clicked() {
                ctx.actions.push(AppAction::OpenShell { conn, db: db.to_string() });
            }
            ui.separator();
            if ui.button(format!("{} Export…", icon::EXPORT)).clicked() {
                ctx.actions.push(AppAction::Export {
                    conn,
                    db: db.to_string(),
                    coll: name.clone(),
                    filter: String::new(),
                    projection: String::new(),
                    sort: String::new(),
                });
            }
            if ui.button(format!("{} Import…", icon::DOWNLOAD_SIMPLE)).clicked() {
                ctx.actions.push(AppAction::Import {
                    conn,
                    db: db.to_string(),
                    coll: Some(name.clone()),
                });
            }
            ui.separator();
            if ui.button(format!("{} Add Index…", icon::LIST_NUMBERS)).clicked() {
                ctx.actions.push(AppAction::CreateIndex {
                    conn,
                    db: db.to_string(),
                    coll: name.clone(),
                });
            }
            if ui.button(format!("{} Rename Collection…", icon::PENCIL_SIMPLE)).clicked() {
                ctx.actions.push(AppAction::Prompt(Prompt {
                    title: "Rename Collection".into(),
                    label: "New name".into(),
                    value: name.clone(),
                    second: None,
                    kind: PromptKind::RenameCollection {
                        conn,
                        db: db.to_string(),
                        from: name.clone(),
                    },
                    password: false,
                }));
            }
            if ui.button(format!("{} Copy Name", icon::COPY)).clicked() {
                ui.ctx().copy_text(name.clone());
            }
            ui.separator();
            if ui
                .button(RichText::new(format!("{} Drop Collection…", icon::TRASH)).color(ui.visuals().error_fg_color))
                .clicked()
            {
                ctx.actions.push(AppAction::Confirm(Confirm {
                    title: "Drop Collection".into(),
                    message: format!("Drop collection '{db}.{name}' and all of its documents and indexes?\nThis cannot be undone."),
                    conn,
                    op: Mutation::DropCollection {
                        db: db.to_string(),
                        coll: name.clone(),
                    },
                    refresh_db: Some(db.to_string()),
                }));
            }
        });
    });
    header.body(|ui| {
        if c.indexes.needs_load() {
            loads.push(LoadReq::Indexes(conn, db.to_string(), name.clone()));
        }
        let count = match &c.indexes {
            Load::Ready(idx) => idx.len().to_string(),
            Load::Failed(_) => "!".to_string(),
            _ => "…".to_string(),
        };
        let idx_id = Id::unique(("tree_idx", conn, db, &name));
        let idx_state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), idx_id, false);
        let idx_header = idx_state.show_header(ui, |ui| {
            let r = ui.selectable_label(false, format!("{} Indexes ({count})", icon::LIST_NUMBERS));
            r.context_menu(|ui| {
                if ui.button(format!("{} Add Index…", icon::PLUS)).clicked() {
                    ctx.actions.push(AppAction::CreateIndex {
                        conn,
                        db: db.to_string(),
                        coll: name.clone(),
                    });
                }
                if ui.button(format!("{} Refresh", icon::ARROW_CLOCKWISE)).clicked() {
                    loads.push(LoadReq::Indexes(conn, db.to_string(), name.clone()));
                }
            });
            r
        });
        // Clicking the label (not only the arrow) expands/collapses the list.
        let (_, label, _) = idx_header.body(|ui| index_list(ui, conn, db, &name, c, ctx));
        if label.inner.clicked() {
            let mut st = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), idx_id, false);
            st.toggle(ui);
            st.store(ui.ctx());
        }
    });
}

fn index_list(ui: &mut Ui, conn: ConnId, db: &str, name: &str, c: &CollNode, ctx: &mut Ctx) {
    {
        status_line(ui, &c.indexes);
        if let Load::Ready(idx) = &c.indexes {
            for i in idx {
                let mut flags = Vec::new();
                if i.unique {
                    flags.push("unique".to_string());
                }
                if i.sparse {
                    flags.push("sparse".to_string());
                }
                if let Some(t) = i.ttl_seconds {
                    flags.push(format!("TTL {t}s"));
                }
                let r = ui.label(format!("{} {}", icon::LIST_NUMBERS, i.name)).on_hover_text(format!(
                    "{}{}",
                    ejson::format_inline(&morgoth_core::bson::Bson::Document(i.keys.clone())),
                    if flags.is_empty() { String::new() } else { format!("\n{}", flags.join(", ")) }
                ));
                r.context_menu(|ui| {
                    if ui.button(format!("{} Copy Keys", icon::COPY)).clicked() {
                        ui.ctx().copy_text(ejson::format_inline(&morgoth_core::bson::Bson::Document(i.keys.clone())));
                    }
                    if i.name != "_id_"
                        && ui
                            .button(RichText::new(format!("{} Drop Index…", icon::TRASH)).color(ui.visuals().error_fg_color))
                            .clicked()
                    {
                        ctx.actions.push(AppAction::Confirm(Confirm {
                            title: "Drop Index".into(),
                            message: format!("Drop index '{}' on {db}.{name}?", i.name),
                            conn,
                            op: Mutation::DropIndex {
                                db: db.to_string(),
                                coll: name.to_string(),
                                name: i.name.clone(),
                            },
                            refresh_db: Some(db.to_string()),
                        }));
                    }
                });
            }
            if ui.small_button(format!("{} Add Index…", icon::PLUS)).clicked() {
                ctx.actions.push(AppAction::CreateIndex {
                    conn,
                    db: db.to_string(),
                    coll: name.to_string(),
                });
            }
        }
    }
}
