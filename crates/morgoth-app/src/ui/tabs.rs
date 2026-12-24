//! Dockable tabs: collection browser, aggregation editor, shell and welcome.

use std::time::Duration;

use egui::{Id, Key, Modifiers, RichText, Ui};
use egui_phosphor::regular as icon;
use morgoth_core::bson::Bson;
use morgoth_core::client::FindSpec;
use morgoth_core::ejson;

use super::completion::Completer;
use super::doc_editor::{DocEditor, DocEditorResult, ValueEditor, ValueEditorResult};
use super::results::{ResultAction, ResultView, ViewMode, get_path};
use super::{AppAction, Ctx, Route, view_mode_key, widgets};
use crate::backend::{ConnId, Mutation, Reply, ReqId, Request};

pub struct Tab {
    pub id: u64,
    pub kind: TabKind,
}

pub enum TabKind {
    Welcome,
    Collection(Box<CollectionTab>),
    Aggregate(Box<AggregateTab>),
    Shell(Box<ShellTab>),
}

impl Tab {
    pub fn title(&self) -> String {
        match &self.kind {
            TabKind::Welcome => format!("{} Welcome", icon::HOUSE),
            TabKind::Collection(t) => format!("{} {}", icon::TABLE, t.coll),
            TabKind::Aggregate(t) => format!("{} {} (aggregate)", icon::FUNNEL, t.coll),
            TabKind::Shell(t) => format!("{} Shell: {}", icon::TERMINAL_WINDOW, if t.db.is_empty() { "test" } else { &t.db }),
        }
    }

    pub fn conn(&self) -> Option<ConnId> {
        match &self.kind {
            TabKind::Welcome => None,
            TabKind::Collection(t) => Some(t.conn),
            TabKind::Aggregate(t) => Some(t.conn),
            TabKind::Shell(t) => Some(t.conn),
        }
    }

    pub fn pending(&self) -> Vec<ReqId> {
        match &self.kind {
            TabKind::Welcome => vec![],
            TabKind::Collection(t) => t.pending.into_iter().chain(t.pending_mutation).collect(),
            TabKind::Aggregate(t) => t.pending.into_iter().collect(),
            TabKind::Shell(t) => t.pending(),
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut Ctx) {
        let id = self.id;
        match &mut self.kind {
            TabKind::Welcome => welcome_ui(ui, ctx),
            TabKind::Collection(t) => t.ui(ui, ctx, id),
            TabKind::Aggregate(t) => t.ui(ui, ctx, id),
            TabKind::Shell(t) => t.ui(ui, ctx, id),
        }
    }

    pub fn on_response(&mut self, req: ReqId, result: Result<Reply, String>, ctx: &mut Ctx) {
        let id = self.id;
        match &mut self.kind {
            TabKind::Welcome => {}
            TabKind::Collection(t) => t.on_response(req, result, ctx, id),
            TabKind::Aggregate(t) => t.on_response(req, result),
            TabKind::Shell(t) => t.on_response(req, result),
        }
    }
}

fn welcome_ui(ui: &mut Ui, ctx: &mut Ctx) {
    ui.vertical_centered(|ui| {
        ui.add_space(60.0);
        ui.label(RichText::new(icon::DATABASE).size(64.0));
        ui.heading(RichText::new("MorgothStudio").size(28.0).strong());
        ui.label(widgets::muted(ui, "A cross-platform MongoDB GUI"));
        ui.add_space(20.0);
        if ui.button(RichText::new(format!("{} Connect…", icon::PLUGS_CONNECTED)).size(16.0)).clicked() {
            ctx.actions.push(AppAction::ShowConnectionManager);
        }
        ui.add_space(20.0);
        ui.label(widgets::muted(
            ui,
            "Open a connection, then double-click a collection in the tree to browse it.\n\
             Right-click tree items for more actions (shell, aggregate, indexes, drop…).",
        ));
        if ctx.backend.mongosh.is_none() {
            ui.add_space(12.0);
            ui.label(widgets::muted(
                ui,
                format!(
                    "{} mongosh was not found: the Shell tab needs it in PATH (or MORGOTHSTUDIO_MONGOSH).",
                    icon::INFO
                ),
            ));
        }
    });
}

fn format_duration(d: Duration) -> String {
    if d.as_millis() < 1000 {
        format!("{} ms", d.as_millis())
    } else {
        format!("{:.2} s", d.as_secs_f64())
    }
}

// ---------------------------------------------------------------------------
// Collection tab
// ---------------------------------------------------------------------------

pub struct CollectionTab {
    pub conn: ConnId,
    pub db: String,
    pub coll: String,
    query: String,
    projection: String,
    sort: String,
    skip: String,
    limit: String,
    page: u64,
    page_size: u64,
    results: ResultView,
    total: Option<u64>,
    elapsed: Option<Duration>,
    pending: Option<ReqId>,
    pending_mutation: Option<ReqId>,
    pending_explain: Option<ReqId>,
    error: Option<String>,
    explain: Option<String>,
    doc_editor: Option<DocEditor>,
    value_editor: Option<ValueEditor>,
    confirm_delete: Option<usize>,
    started: bool,
}

impl CollectionTab {
    pub fn new(conn: ConnId, db: String, coll: String, page_size: u64, mode: ViewMode) -> Self {
        Self {
            conn,
            db,
            coll,
            query: String::new(),
            projection: String::new(),
            sort: String::new(),
            skip: String::new(),
            limit: String::new(),
            page: 0,
            page_size,
            results: ResultView::with_mode(mode),
            total: None,
            elapsed: None,
            pending: None,
            pending_mutation: None,
            pending_explain: None,
            error: None,
            explain: None,
            doc_editor: None,
            value_editor: None,
            confirm_delete: None,
            started: false,
        }
    }

    fn target(&self) -> String {
        format!("{}.{}", self.db, self.coll)
    }

    fn user_skip(&self) -> Result<u64, String> {
        let s = self.skip.trim();
        if s.is_empty() {
            Ok(0)
        } else {
            s.parse().map_err(|_| "Skip must be a non-negative integer".to_string())
        }
    }

    fn user_limit(&self) -> Result<u64, String> {
        let s = self.limit.trim();
        if s.is_empty() {
            Ok(0)
        } else {
            s.parse().map_err(|_| "Limit must be a non-negative integer".to_string())
        }
    }

    fn base_spec(&self) -> Result<FindSpec, String> {
        let filter = ejson::parse_document(&self.query).map_err(|e| format!("Query: {e}"))?;
        let projection = ejson::parse_document(&self.projection).map_err(|e| format!("Projection: {e}"))?;
        let sort = ejson::parse_document(&self.sort).map_err(|e| format!("Sort: {e}"))?;
        Ok(FindSpec {
            filter,
            projection: Some(projection),
            sort: Some(sort),
            skip: self.user_skip()?,
            limit: self.user_limit()? as i64,
        })
    }

    /// Spec for the current page, combining user skip/limit with paging.
    fn page_spec(&self) -> Result<FindSpec, String> {
        let mut spec = self.base_spec()?;
        let user_limit = spec.limit as u64;
        let offset = self.page * self.page_size;
        spec.skip += offset;
        let mut lim = self.page_size;
        if user_limit > 0 {
            lim = lim.min(user_limit.saturating_sub(offset));
        }
        spec.limit = lim.max(1) as i64;
        Ok(spec)
    }

    /// Number of documents the query can return, accounting for skip/limit.
    fn effective_total(&self) -> Option<u64> {
        let total = self.total?;
        let skip = self.user_skip().unwrap_or(0);
        let limit = self.user_limit().unwrap_or(0);
        let t = total.saturating_sub(skip);
        Some(if limit > 0 { t.min(limit) } else { t })
    }

    fn page_count(&self) -> Option<u64> {
        self.effective_total().map(|t| t.div_ceil(self.page_size).max(1))
    }

    pub fn run(&mut self, ctx: &mut Ctx, tab_id: u64, count: bool) {
        match self.page_spec() {
            Ok(spec) => {
                if let Some(p) = self.pending.take() {
                    ctx.cancel(p);
                }
                self.error = None;
                let id = ctx.send(
                    Route::Tab(tab_id),
                    Request::Find {
                        conn: self.conn,
                        db: self.db.clone(),
                        coll: self.coll.clone(),
                        spec,
                        count,
                    },
                );
                self.pending = Some(id);
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn mutate(&mut self, ctx: &mut Ctx, tab_id: u64, op: Mutation) {
        let id = ctx.send(Route::Tab(tab_id), Request::Mutate { conn: self.conn, op });
        self.pending_mutation = Some(id);
    }

    pub fn on_response(&mut self, req: ReqId, result: Result<Reply, String>, ctx: &mut Ctx, tab_id: u64) {
        if Some(req) == self.pending {
            self.pending = None;
            match result {
                Ok(Reply::Query(r)) => {
                    if r.total.is_some() {
                        self.total = r.total;
                    }
                    self.elapsed = Some(r.elapsed);
                    self.results.set_docs(r.docs, self.page * self.page_size);
                }
                Ok(Reply::Cancelled) => self.error = Some("Query cancelled".into()),
                Ok(_) => {}
                Err(e) => self.error = Some(e),
            }
        } else if Some(req) == self.pending_mutation {
            self.pending_mutation = None;
            match result {
                Ok(Reply::Mutated(msg)) => {
                    ctx.status.info(msg);
                    self.doc_editor = None;
                    self.value_editor = None;
                    self.run(ctx, tab_id, true);
                }
                Ok(_) => {}
                Err(e) => {
                    // Keep the editor open so the user can fix the problem.
                    if let Some(ed) = &mut self.doc_editor {
                        ed.error = Some(e.clone());
                    } else if let Some(ed) = &mut self.value_editor {
                        ed.error = Some(e.clone());
                    }
                    ctx.status.error(e);
                }
            }
        } else if Some(req) == self.pending_explain {
            self.pending_explain = None;
            match result {
                Ok(Reply::Explain(d)) => self.explain = Some(ejson::format_document(&d)),
                Ok(_) => {}
                Err(e) => self.error = Some(e),
            }
        }
    }

    fn handle_action(&mut self, action: ResultAction, ctx: &mut Ctx, tab_id: u64) {
        let eid = Id::unique(("doc_editor", tab_id));
        match action {
            ResultAction::EditDocument(i) => {
                if let Some(d) = self.results.docs.get(i) {
                    self.doc_editor = Some(DocEditor::edit(eid, &self.target(), d));
                }
            }
            ResultAction::Insert => self.doc_editor = Some(DocEditor::insert(eid, &self.target())),
            ResultAction::EditValue { doc, path } => {
                let Some(d) = self.results.docs.get(doc) else { return };
                let (Some(id), Some(v)) = (d.get("_id"), get_path(d, &path)) else { return };
                self.value_editor = Some(ValueEditor::new(Id::unique(("value_editor", tab_id)), id.clone(), path, v));
            }
            ResultAction::RemoveField { doc, path } => {
                if let Some(id) = self.results.docs.get(doc).and_then(|d| d.get("_id")) {
                    let op = Mutation::SetField {
                        db: self.db.clone(),
                        coll: self.coll.clone(),
                        id: id.clone(),
                        path,
                        value: None,
                    };
                    self.mutate(ctx, tab_id, op);
                }
            }
            ResultAction::SetValue { doc, path, value } => {
                if let Some(id) = self.results.docs.get(doc).and_then(|d| d.get("_id")) {
                    let op = Mutation::SetField {
                        db: self.db.clone(),
                        coll: self.coll.clone(),
                        id: id.clone(),
                        path,
                        value: Some(value),
                    };
                    self.mutate(ctx, tab_id, op);
                }
            }
            ResultAction::Delete(i) => self.confirm_delete = Some(i),
            ResultAction::Duplicate(i) => {
                if let Some(d) = self.results.docs.get(i).cloned() {
                    self.mutate(
                        ctx,
                        tab_id,
                        Mutation::Duplicate {
                            db: self.db.clone(),
                            coll: self.coll.clone(),
                            doc: d,
                        },
                    );
                }
            }
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut Ctx, tab_id: u64) {
        if !self.started {
            self.started = true;
            self.run(ctx, tab_id, true);
        }
        let id = Id::unique(("coll_tab", tab_id));

        // Breadcrumb.
        ui.horizontal(|ui| {
            ui.label(widgets::muted(ui, format!("{} {}", icon::PLUGS_CONNECTED, ctx.conn_name(self.conn))));
            ui.label(widgets::muted(ui, icon::CARET_RIGHT));
            ui.label(widgets::muted(ui, format!("{} {}", icon::DATABASE, self.db)));
            ui.label(widgets::muted(ui, icon::CARET_RIGHT));
            ui.label(RichText::new(format!("{} {}", icon::TABLE, self.coll)).strong());
        });
        ui.add_space(2.0);

        // Query bar.
        let mut submit = false;
        // Width of the field column (the label column is ~80 px).
        let w = (ui.available_width() - 96.0).max(260.0);
        egui::Grid::new(id.with("query_grid"))
            .num_columns(2)
            .min_col_width(80.0)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                ui.label(RichText::new("Query").strong());
                ui.horizontal(|ui| {
                    let r = widgets::query_field(ui, &format!("q{tab_id}"), &mut self.query, "{ field: \"value\" }", w - 110.0);
                    submit |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let running = self.pending.is_some();
                    if running {
                        if ui.button(format!("{} Stop", icon::STOP)).clicked()
                            && let Some(p) = self.pending.take()
                        {
                            ctx.cancel(p);
                        }
                        ui.spinner();
                    } else if ui
                        .button(RichText::new(format!("{} Run", icon::PLAY)).strong())
                        .on_hover_text("Run query (Enter)")
                        .clicked()
                    {
                        submit = true;
                    }
                });
                ui.end_row();
                ui.label("Projection");
                ui.horizontal(|ui| {
                    let half = ((w - 50.0) / 2.0 - 12.0).max(100.0);
                    let r = widgets::query_field(ui, &format!("p{tab_id}"), &mut self.projection, "{ field: 1 }", half);
                    submit |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.label("Sort");
                    let r = widgets::query_field(ui, &format!("s{tab_id}"), &mut self.sort, "{ field: -1 }", half);
                    submit |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                });
                ui.end_row();
                ui.label("Skip");
                ui.horizontal(|ui| {
                    let r = widgets::query_field(ui, &format!("k{tab_id}"), &mut self.skip, "0", 70.0);
                    submit |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.label("Limit");
                    let r = widgets::query_field(ui, &format!("l{tab_id}"), &mut self.limit, "none", 70.0);
                    submit |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.separator();
                    if ui.button(format!("{} Explain", icon::LIGHTBULB)).clicked() {
                        match self.base_spec() {
                            Ok(spec) => {
                                let req = Request::Explain {
                                    conn: self.conn,
                                    db: self.db.clone(),
                                    coll: self.coll.clone(),
                                    spec,
                                };
                                self.pending_explain = Some(ctx.send(Route::Tab(tab_id), req));
                            }
                            Err(e) => self.error = Some(e),
                        }
                    }
                    if ui.button(format!("{} Clear", icon::BACKSPACE)).clicked() {
                        self.query.clear();
                        self.projection.clear();
                        self.sort.clear();
                        self.skip.clear();
                        self.limit.clear();
                    }
                    if ui
                        .button(format!("{} Aggregate", icon::FUNNEL))
                        .on_hover_text("Open the aggregation editor for this collection")
                        .clicked()
                    {
                        ctx.actions.push(AppAction::OpenAggregate {
                            conn: self.conn,
                            db: self.db.clone(),
                            coll: self.coll.clone(),
                        });
                    }
                });
                ui.end_row();
            });
        if submit {
            self.page = 0;
            self.run(ctx, tab_id, true);
        }
        if let Some(e) = &self.error {
            widgets::error_label(ui, e);
        }
        ui.separator();

        // Result toolbar: view mode, paging, counters.
        ui.horizontal(|ui| {
            if self.results.mode_selector(ui) {
                ctx.actions.push(AppAction::RememberViewMode {
                    key: view_mode_key(self.conn, &self.db, &self.coll),
                    mode: self.results.mode,
                });
            }
            ui.separator();
            let pages = self.page_count();
            let at_end = pages.is_some_and(|p| self.page + 1 >= p) || (pages.is_none() && (self.results.docs.len() as u64) < self.page_size);
            let mut go: Option<u64> = None;
            if ui
                .add_enabled(self.page > 0, egui::Button::new(icon::CARET_DOUBLE_LEFT))
                .on_hover_text("First page")
                .clicked()
            {
                go = Some(0);
            }
            if ui
                .add_enabled(self.page > 0, egui::Button::new(icon::CARET_LEFT))
                .on_hover_text("Previous page")
                .clicked()
            {
                go = Some(self.page - 1);
            }
            let first = self.page * self.page_size + if self.results.docs.is_empty() { 0 } else { 1 };
            let last = self.page * self.page_size + self.results.docs.len() as u64;
            let of = self.effective_total().map(|t| format!(" of {t}")).unwrap_or_default();
            ui.label(format!("Documents {first} to {last}{of}"));
            if ui
                .add_enabled(!at_end, egui::Button::new(icon::CARET_RIGHT))
                .on_hover_text("Next page")
                .clicked()
            {
                go = Some(self.page + 1);
            }
            if ui
                .add_enabled(!at_end && pages.is_some(), egui::Button::new(icon::CARET_DOUBLE_RIGHT))
                .on_hover_text("Last page")
                .clicked()
            {
                go = pages.map(|p| p - 1);
            }
            let before = self.page_size;
            egui::ComboBox::from_id_salt(id.with("page_size"))
                .selected_text(format!("{} / page", self.page_size))
                .width(90.0)
                .show_ui(ui, |ui| {
                    for n in [10, 20, 50, 100, 200, 500, 1000] {
                        ui.selectable_value(&mut self.page_size, n, n.to_string());
                    }
                });
            if before != self.page_size {
                go = Some(0);
            }
            if let Some(p) = go {
                self.page = p;
                self.run(ctx, tab_id, false);
            }
            if ui.button(icon::ARROW_CLOCKWISE).on_hover_text("Refresh").clicked() {
                self.run(ctx, tab_id, true);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(d) = self.elapsed {
                    ui.label(widgets::muted(ui, format!("{} {}", icon::TIMER, format_duration(d))));
                }
                ui.separator();
                let sel = self.results.selected.filter(|&i| i < self.results.docs.len());
                let mut act = None;
                let green = widgets::accent(ui, (120, 200, 120), (30, 130, 50));
                let blue = widgets::accent(ui, (110, 170, 240), (30, 90, 180));
                if widgets::icon_button(ui, icon::EXPORT, "Export the documents matching this query…", true, Some(blue)).clicked() {
                    ctx.actions.push(AppAction::Export {
                        conn: self.conn,
                        db: self.db.clone(),
                        coll: self.coll.clone(),
                        filter: self.query.clone(),
                        projection: self.projection.clone(),
                        sort: self.sort.clone(),
                    });
                }
                ui.separator();
                let red = ui.visuals().error_fg_color;
                if widgets::icon_button(ui, icon::TRASH, "Delete the selected document (Del)", sel.is_some(), Some(red)).clicked() {
                    act = sel.map(ResultAction::Delete);
                }
                if widgets::icon_button(ui, icon::COPY_SIMPLE, "Duplicate the selected document", sel.is_some(), None).clicked() {
                    act = sel.map(ResultAction::Duplicate);
                }
                if widgets::icon_button(ui, icon::COPY, "Copy the selected document", sel.is_some(), None).clicked()
                    && let Some(d) = sel.and_then(|i| self.results.docs.get(i))
                {
                    ui.ctx().copy_text(ejson::format_document(d));
                }
                if widgets::icon_button(ui, icon::PENCIL_SIMPLE, "Edit the selected document as JSON (Enter)", sel.is_some(), None).clicked() {
                    act = sel.map(ResultAction::EditDocument);
                }
                if widgets::icon_button(ui, icon::FILE_PLUS, "Insert document(s)", true, Some(green)).clicked() {
                    act = Some(ResultAction::Insert);
                }
                if let Some(i) = sel {
                    ui.label(widgets::muted(ui, format!("document {} selected", self.page * self.page_size + i as u64 + 1)));
                }
                if self.pending_mutation.is_some() {
                    ui.spinner();
                }
                if let Some(a) = act {
                    self.handle_action(a, ctx, tab_id);
                }
            });
        });

        // Keyboard shortcuts when a document is selected.
        if let Some(sel) = self.results.selected {
            let no_text_focus = ui.memory(|m| m.focused().is_none());
            if no_text_focus && self.doc_editor.is_none() && self.value_editor.is_none() && ui.ui_contains_pointer() {
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete)) {
                    self.confirm_delete = Some(sel);
                }
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                    self.handle_action(ResultAction::EditDocument(sel), ctx, tab_id);
                }
            }
        }

        if let Some(action) = self.results.ui(ui, id.with("results"), true) {
            self.handle_action(action, ctx, tab_id);
        }

        // Windows / dialogs owned by this tab.
        let ectx = ui.ctx().clone();
        if let Some(ed) = &mut self.doc_editor {
            match ed.show(&ectx) {
                Some(DocEditorResult::Cancel) => self.doc_editor = None,
                Some(DocEditorResult::Insert(docs)) => {
                    let op = Mutation::Insert {
                        db: self.db.clone(),
                        coll: self.coll.clone(),
                        docs,
                    };
                    self.mutate(ctx, tab_id, op);
                }
                Some(DocEditorResult::Replace { id, doc }) => {
                    let op = Mutation::Replace {
                        db: self.db.clone(),
                        coll: self.coll.clone(),
                        id,
                        doc,
                    };
                    self.mutate(ctx, tab_id, op);
                }
                None => {}
            }
        }
        if let Some(ed) = &mut self.value_editor {
            match ed.show(&ectx) {
                Some(ValueEditorResult::Cancel) => self.value_editor = None,
                Some(ValueEditorResult::Set { id, path, value }) => {
                    let op = Mutation::SetField {
                        db: self.db.clone(),
                        coll: self.coll.clone(),
                        id: *id,
                        path,
                        value: Some(*value),
                    };
                    self.mutate(ctx, tab_id, op);
                }
                None => {}
            }
        }
        if let Some(i) = self.confirm_delete {
            let id_text = self
                .results
                .docs
                .get(i)
                .and_then(|d| d.get("_id"))
                .map(ejson::format_inline)
                .unwrap_or_default();
            let modal = egui::Modal::new(id.with("confirm_delete")).show(&ectx, |ui| {
                ui.heading("Delete document?");
                ui.label(format!("Delete the document with _id {id_text} from {}?", self.target()));
                ui.label(widgets::muted(ui, "This cannot be undone."));
                ui.add_space(8.0);
                let mut choice = None;
                ui.horizontal(|ui| {
                    if ui
                        .button(RichText::new(format!("{} Delete", icon::TRASH)).color(ui.visuals().error_fg_color))
                        .clicked()
                    {
                        choice = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(false);
                    }
                });
                choice
            });
            let choice = if modal.should_close() { Some(false) } else { modal.inner };
            match choice {
                Some(true) => {
                    self.confirm_delete = None;
                    if let Some(idv) = self.results.docs.get(i).and_then(|d| d.get("_id")).cloned() {
                        let op = Mutation::Delete {
                            db: self.db.clone(),
                            coll: self.coll.clone(),
                            ids: vec![idv],
                        };
                        self.mutate(ctx, tab_id, op);
                    }
                }
                Some(false) => self.confirm_delete = None,
                None => {}
            }
        }
        if let Some(text) = &self.explain {
            let mut open = true;
            egui::Window::new(format!("Explain — {}", self.target()))
                .id(id.with("explain"))
                .open(&mut open)
                .default_size([600.0, 500.0])
                .show(&ectx, |ui| {
                    if ui.button(format!("{} Copy", icon::COPY)).clicked() {
                        ui.ctx().copy_text(text.clone());
                    }
                    egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                        let theme = egui_extras::syntax_highlighting::CodeTheme::from_memory(ui.ctx(), ui.style());
                        egui_extras::syntax_highlighting::code_view_ui(ui, &theme, text, "js");
                    });
                });
            if !open {
                self.explain = None;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Aggregate tab
// ---------------------------------------------------------------------------

pub struct AggregateTab {
    pub conn: ConnId,
    pub db: String,
    pub coll: String,
    pipeline: String,
    max_docs: usize,
    results: ResultView,
    pending: Option<ReqId>,
    error: Option<String>,
    elapsed: Option<Duration>,
    viewer: Option<DocEditor>,
}

impl AggregateTab {
    pub fn new(conn: ConnId, db: String, coll: String, mode: ViewMode) -> Self {
        Self {
            conn,
            db,
            coll,
            pipeline: "[\n  { $match: {} },\n  { $limit: 100 }\n]".into(),
            max_docs: 1000,
            results: ResultView::with_mode(mode),
            pending: None,
            error: None,
            elapsed: None,
            viewer: None,
        }
    }

    fn on_response(&mut self, req: ReqId, result: Result<Reply, String>) {
        if Some(req) != self.pending {
            return;
        }
        self.pending = None;
        match result {
            Ok(Reply::Query(r)) => {
                self.elapsed = Some(r.elapsed);
                self.results.set_docs(r.docs, 0);
            }
            Ok(Reply::Cancelled) => self.error = Some("Aggregation cancelled".into()),
            Ok(_) => {}
            Err(e) => self.error = Some(e),
        }
    }

    fn run(&mut self, ctx: &mut Ctx, tab_id: u64) {
        match ejson::parse_pipeline(&self.pipeline) {
            Ok(pipeline) => {
                self.error = None;
                let req = Request::Aggregate {
                    conn: self.conn,
                    db: self.db.clone(),
                    coll: self.coll.clone(),
                    pipeline,
                    max_docs: self.max_docs,
                };
                self.pending = Some(ctx.send(Route::Tab(tab_id), req));
            }
            Err(e) => self.error = Some(format!("Pipeline: {e}")),
        }
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut Ctx, tab_id: u64) {
        let id = Id::unique(("agg_tab", tab_id));
        let editor_id = id.with("pipeline");
        let mut run = ui.memory(|m| m.has_focus(editor_id)) && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));

        ui.horizontal(|ui| {
            ui.label(widgets::muted(
                ui,
                format!(
                    "{} {} {} {}.{}",
                    icon::PLUGS_CONNECTED,
                    ctx.conn_name(self.conn),
                    icon::CARET_RIGHT,
                    self.db,
                    self.coll
                ),
            ));
        });
        egui::Panel::top(id.with("top")).resizable(true).default_size(220.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Pipeline").strong());
                if self.pending.is_some() {
                    if ui.button(format!("{} Stop", icon::STOP)).clicked()
                        && let Some(p) = self.pending.take()
                    {
                        ctx.cancel(p);
                    }
                    ui.spinner();
                } else if ui
                    .button(RichText::new(format!("{} Run", icon::PLAY)).strong())
                    .on_hover_text("Ctrl+Enter")
                    .clicked()
                {
                    run = true;
                }
                ui.label("Max results");
                ui.add(egui::DragValue::new(&mut self.max_docs).range(1..=100_000));
                if ui.button(format!("{} Format", icon::TEXT_ALIGN_LEFT)).clicked() {
                    match ejson::parse_pipeline(&self.pipeline) {
                        Ok(p) => self.pipeline = ejson::format_pretty(&Bson::Array(p.into_iter().map(Bson::Document).collect())),
                        Err(e) => self.error = Some(e.to_string()),
                    }
                }
            });
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                widgets::code_editor(ui, editor_id, &mut self.pipeline, "json", 8);
            });
        });
        if run {
            self.run(ctx, tab_id);
        }
        if let Some(e) = &self.error {
            widgets::error_label(ui, e);
        }
        ui.horizontal(|ui| {
            if self.results.mode_selector(ui) {
                ctx.actions.push(AppAction::RememberViewMode {
                    key: view_mode_key(self.conn, &self.db, &self.coll),
                    mode: self.results.mode,
                });
            }
            ui.separator();
            ui.label(format!("{} result(s)", self.results.docs.len()));
            if let Some(d) = self.elapsed {
                ui.label(widgets::muted(ui, format!("{} {}", icon::TIMER, format_duration(d))));
            }
        });
        if let Some(ResultAction::EditDocument(i)) = self.results.ui(ui, id.with("results"), false)
            && let Some(d) = self.results.docs.get(i)
        {
            self.viewer = Some(DocEditor::view(id.with("viewer"), &format!("{}.{}", self.db, self.coll), d));
        }
        if let Some(v) = &mut self.viewer
            && v.show(&ui.ctx().clone()).is_some()
        {
            self.viewer = None;
        }
    }
}

// ---------------------------------------------------------------------------
// Shell tab (mongosh)
// ---------------------------------------------------------------------------

/// Output of one script run.
struct ShellEntry {
    id: u64,
    stamp: String,
    script: String,
    status: String,
    ok: bool,
    body: String,
}

pub struct ShellTab {
    pub conn: ConnId,
    pub db: String,
    script: String,
    entries: Vec<ShellEntry>,
    next_entry: u64,
    /// Entry to bring into view on the next frame (the newest result).
    scroll_to: Option<u64>,
    pending: Option<ReqId>,
    /// Script of the run in flight, recorded in its output entry.
    running: String,
    history: Vec<String>,
    completer: Completer,
    /// Collection names of `colls_db`, for autocomplete.
    collections: Vec<String>,
    colls_db: Option<String>,
    pending_colls: Option<ReqId>,
    /// Keep earlier outputs instead of replacing them on each run.
    append_output: bool,
}

impl ShellTab {
    /// A shell whose editor starts with a query on `coll`.
    pub fn for_collection(conn: ConnId, db: String, coll: &str) -> Self {
        let target =
            if !coll.is_empty() && coll.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$') && !coll.starts_with(|c: char| c.is_ascii_digit()) {
                format!("db.{coll}")
            } else {
                format!("db.getCollection({})", serde_json::to_string(coll).unwrap_or_default())
            };
        Self {
            script: format!("// Ctrl+Enter runs the script with mongosh, Ctrl+Space completes\n{target}.find({{}}).limit(20)"),
            ..Self::new(conn, db)
        }
    }

    pub fn new(conn: ConnId, db: String) -> Self {
        let script = if db.is_empty() {
            "show dbs".to_string()
        } else {
            "// Ctrl+Enter runs the script with mongosh, Ctrl+Space completes\ndb.getCollectionNames()".to_string()
        };
        Self {
            conn,
            db,
            script,
            entries: Vec::new(),
            next_entry: 0,
            scroll_to: None,
            pending: None,
            running: String::new(),
            history: Vec::new(),
            completer: Completer::default(),
            collections: Vec::new(),
            colls_db: None,
            pending_colls: None,
            append_output: false,
        }
    }

    pub fn pending(&self) -> Vec<ReqId> {
        self.pending.into_iter().chain(self.pending_colls).collect()
    }

    fn on_response(&mut self, req: ReqId, result: Result<Reply, String>) {
        if Some(req) == self.pending_colls {
            self.pending_colls = None;
            if let Ok(Reply::Collections { db, list }) = result
                && self.colls_db.as_deref() == Some(db.as_str())
            {
                self.collections = list.into_iter().map(|c| c.name).collect();
                self.collections.sort();
            }
            return;
        }
        if Some(req) != self.pending {
            return;
        }
        self.pending = None;
        let script = std::mem::take(&mut self.running);
        match result {
            Ok(Reply::Shell(out)) => {
                let mut body = out.stdout.trim_end().to_string();
                if !out.stderr.trim().is_empty() {
                    if !body.is_empty() {
                        body.push('\n');
                    }
                    body.push_str(out.stderr.trim_end());
                }
                let status = format!("{} in {}", if out.success { "ok" } else { "failed" }, format_duration(out.elapsed));
                self.push_entry(script, status, out.success, body);
            }
            Ok(Reply::Cancelled) => self.push_entry(script, "cancelled".into(), false, String::new()),
            Ok(_) => {}
            Err(e) => self.push_entry(script, "error".into(), false, e),
        }
    }

    fn push_entry(&mut self, script: String, status: String, ok: bool, body: String) {
        if !self.append_output {
            self.entries.clear();
        }
        let id = self.next_entry;
        self.next_entry += 1;
        self.entries.push(ShellEntry {
            id,
            stamp: chrono::Local::now().format("%H:%M:%S").to_string(),
            script,
            status,
            ok,
            body,
        });
        self.scroll_to = Some(id);
        // Keep the buffer bounded.
        const MAX_BYTES: usize = 2_000_000;
        const MAX_ENTRIES: usize = 200;
        let mut total: usize = self.entries.iter().map(|e| e.body.len()).sum();
        while self.entries.len() > 1 && (self.entries.len() > MAX_ENTRIES || total > MAX_BYTES) {
            total -= self.entries.remove(0).body.len();
        }
    }

    fn run(&mut self, ctx: &mut Ctx, tab_id: u64, script: String) {
        if script.trim().is_empty() {
            return;
        }
        if self.history.last() != Some(&script) {
            self.history.push(script.clone());
        }
        let req = Request::Shell {
            conn: self.conn,
            db: self.db.clone(),
            script: script.clone(),
        };
        self.running = script;
        self.pending = Some(ctx.send(Route::Tab(tab_id), req));
    }

    /// Fetch collection names for autocomplete when the database changes.
    fn refresh_collections(&mut self, ctx: &mut Ctx, tab_id: u64) {
        let db = if self.db.trim().is_empty() { "test" } else { self.db.trim() };
        if self.colls_db.as_deref() == Some(db) {
            return;
        }
        if let Some(p) = self.pending_colls.take() {
            ctx.cancel(p);
        }
        self.colls_db = Some(db.to_string());
        self.collections.clear();
        self.pending_colls = Some(ctx.send(
            Route::Tab(tab_id),
            Request::ListCollections {
                conn: self.conn,
                db: db.to_string(),
            },
        ));
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut Ctx, tab_id: u64) {
        let id = Id::unique(("shell_tab", tab_id));
        let editor_id = id.with("script");
        let mut run = ui.memory(|m| m.has_focus(editor_id)) && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));

        ui.horizontal(|ui| {
            ui.label(widgets::muted(ui, format!("{} {}", icon::PLUGS_CONNECTED, ctx.conn_name(self.conn))));
            ui.label("Database");
            ui.add(egui::TextEdit::singleline(&mut self.db).desired_width(140.0).hint_text("test"));
            ui.separator();
            if self.pending.is_some() {
                if ui.button(format!("{} Stop", icon::STOP)).clicked()
                    && let Some(p) = self.pending.take()
                {
                    ctx.cancel(p);
                }
                ui.spinner();
            } else if ui
                .button(RichText::new(format!("{} Run", icon::PLAY)).strong())
                .on_hover_text("Ctrl+Enter")
                .clicked()
            {
                run = true;
            }
            if ui.button(format!("{} Clear output", icon::BROOM)).clicked() {
                self.entries.clear();
            }
            ui.checkbox(&mut self.append_output, "Append output")
                .on_hover_text("Keep the output of earlier runs instead of replacing it");
            if !self.history.is_empty() {
                ui.menu_button(format!("{} History", icon::CLOCK_COUNTER_CLOCKWISE), |ui| {
                    for h in self.history.iter().rev().take(30) {
                        let label = h.lines().next().unwrap_or("").chars().take(60).collect::<String>();
                        if ui.button(label).on_hover_text(h).clicked() {
                            self.script = h.clone();
                            ui.close();
                        }
                    }
                });
            }
        });
        if ctx.backend.mongosh.is_none() {
            widgets::error_label(ui, "mongosh not found in PATH. Install MongoDB Shell or set MORGOTHSTUDIO_MONGOSH.");
        }
        self.refresh_collections(ctx, tab_id);
        egui::Panel::top(id.with("top")).resizable(true).default_size(240.0).show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(id.with("script_scroll"))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    self.completer.show(ui, editor_id, &mut self.script, &self.collections, |ui, text| {
                        widgets::code_editor_output(ui, editor_id, text, "js", 10)
                    });
                });
        });
        if run {
            self.completer.close();
            self.run(ctx, tab_id, self.script.clone());
        }
        ui.label(RichText::new("Output").strong());
        let scroll_to = self.scroll_to.take();
        egui::ScrollArea::both().id_salt(id.with("output")).auto_shrink([false, false]).show(ui, |ui| {
            if self.entries.is_empty() {
                ui.label(widgets::muted(ui, "Run a script to see its output here."));
            }
            for e in &self.entries {
                let color = if e.ok { ui.visuals().weak_text_color() } else { ui.visuals().error_fg_color };
                let first = e
                    .script
                    .lines()
                    .find(|l| !l.trim().is_empty() && !l.trim_start().starts_with("//"))
                    .unwrap_or("");
                let header = ui
                    .label(
                        RichText::new(format!("// [{}] {} — {}", e.stamp, e.status, first.chars().take(100).collect::<String>()))
                            .monospace()
                            .color(color),
                    )
                    .on_hover_text(&e.script);
                if scroll_to == Some(e.id) {
                    header.scroll_to_me(Some(egui::Align::TOP));
                }
                if !e.body.is_empty() {
                    ui.add(
                        egui::TextEdit::multiline(&mut e.body.as_str())
                            .id(id.with(("entry", e.id)))
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY)
                            .desired_rows(1)
                            .code_editor(),
                    );
                }
                ui.add_space(6.0);
            }
        });
    }
}
