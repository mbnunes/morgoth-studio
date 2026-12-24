//! Result viewer with the three classic views: Tree, Table and JSON.

use std::collections::HashSet;

use egui::{RichText, Sense, Ui};
use egui_extras::{Column, TableBuilder};
use egui_phosphor::regular as icon;
use morgoth_core::bson::{Bson, Document};
use morgoth_core::ejson;

use super::widgets;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
pub enum ViewMode {
    #[default]
    Tree,
    Table,
    Json,
}

/// Something the user asked for that the owning tab must carry out.
#[derive(Debug, Clone)]
pub enum ResultAction {
    EditDocument(usize),
    EditValue {
        doc: usize,
        path: String,
    },
    RemoveField {
        doc: usize,
        path: String,
    },
    /// Inline edit committed: set `path` of document `doc` to `value`.
    SetValue {
        doc: usize,
        path: String,
        value: Bson,
    },
    Delete(usize),
    Duplicate(usize),
    Insert,
}

/// A cell being edited in place (Studio 3T style).
struct InlineEdit {
    doc: usize,
    path: String,
    text: String,
    original: String,
    /// Strings are edited raw (no quotes) and stay strings.
    was_string: bool,
    focused: bool,
    error: Option<String>,
}

enum InlineOutcome {
    Commit,
    Cancel,
}

#[derive(Default)]
pub struct ResultView {
    pub docs: Vec<Document>,
    pub mode: ViewMode,
    /// Number shown for the first document (1-based paging offset).
    pub first_number: u64,
    pub selected: Option<usize>,
    expanded: HashSet<(usize, String)>,
    /// Pretty text of each document for the JSON view.
    json_cache: Vec<String>,
    /// Measured height of each document block in the JSON view.
    json_heights: Vec<f32>,
    inline: Option<InlineEdit>,
}

enum RowVal<'a> {
    Root(&'a Document),
    Field(&'a Bson),
}

struct Row<'a> {
    doc: usize,
    depth: usize,
    key: String,
    path: String,
    val: RowVal<'a>,
}

impl Row<'_> {
    fn is_container(&self) -> bool {
        match self.val {
            RowVal::Root(_) => true,
            RowVal::Field(b) => matches!(b, Bson::Document(_) | Bson::Array(_)),
        }
    }
    fn value_text(&self) -> String {
        match self.val {
            RowVal::Root(d) => format!("{{ {} fields }}", d.len()),
            RowVal::Field(b) => single_line(&ejson::format_scalar(b)),
        }
    }
    fn type_name(&self) -> &'static str {
        match self.val {
            RowVal::Root(_) => "Document",
            RowVal::Field(b) => ejson::type_name(b),
        }
    }
}

fn single_line(s: &str) -> String {
    const MAX: usize = 300;
    let s = s.replace(['\n', '\r'], " ");
    if s.chars().count() > MAX {
        format!("{}…", s.chars().take(MAX).collect::<String>())
    } else {
        s
    }
}

/// Resolve a dotted path (array indexes as numbers) inside a document.
pub fn get_path<'a>(doc: &'a Document, path: &str) -> Option<&'a Bson> {
    let mut parts = path.split('.');
    let mut cur = doc.get(parts.next()?)?;
    for p in parts {
        cur = match cur {
            Bson::Document(d) => d.get(p)?,
            Bson::Array(a) => a.get(p.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

impl ResultView {
    pub fn with_mode(mode: ViewMode) -> Self {
        Self { mode, ..Default::default() }
    }

    pub fn set_docs(&mut self, docs: Vec<Document>, first_number: u64) {
        self.docs = docs;
        self.first_number = first_number;
        self.json_cache.clear();
        self.json_heights.clear();
        self.inline = None;
        self.expanded.retain(|(i, _)| *i < self.docs.len());
        if self.selected.is_some_and(|s| s >= self.docs.len()) {
            self.selected = None;
        }
        // Single document results are expanded by default.
        if self.docs.len() == 1 {
            self.expanded.insert((0, String::new()));
        }
    }

    fn rows(&self) -> Vec<Row<'_>> {
        let mut rows = Vec::new();
        for (i, d) in self.docs.iter().enumerate() {
            let id = d.get("_id").map(ejson::format_inline).unwrap_or_default();
            let key = format!("({}) {}", self.first_number + i as u64 + 1, id);
            rows.push(Row {
                doc: i,
                depth: 0,
                key,
                path: String::new(),
                val: RowVal::Root(d),
            });
            if self.expanded.contains(&(i, String::new())) {
                self.push_children(&mut rows, i, 1, "", d.iter().map(|(k, v)| (k.clone(), v)).collect());
            }
        }
        rows
    }

    fn push_children<'a>(&self, rows: &mut Vec<Row<'a>>, doc: usize, depth: usize, prefix: &str, items: Vec<(String, &'a Bson)>) {
        for (k, v) in items {
            let path = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
            let open = self.expanded.contains(&(doc, path.clone()));
            rows.push(Row {
                doc,
                depth,
                key: k,
                path: path.clone(),
                val: RowVal::Field(v),
            });
            if open {
                match v {
                    Bson::Document(d) => self.push_children(rows, doc, depth + 1, &path, d.iter().map(|(k, v)| (k.clone(), v)).collect()),
                    Bson::Array(a) => self.push_children(rows, doc, depth + 1, &path, a.iter().enumerate().map(|(i, v)| (i.to_string(), v)).collect()),
                    _ => {}
                }
            }
        }
    }

    pub fn expand_all(&mut self) {
        fn walk(set: &mut HashSet<(usize, String)>, doc: usize, prefix: &str, b: &Bson) {
            let items: Vec<(String, &Bson)> = match b {
                Bson::Document(d) => d.iter().map(|(k, v)| (k.clone(), v)).collect(),
                Bson::Array(a) => a.iter().enumerate().map(|(i, v)| (i.to_string(), v)).collect(),
                _ => return,
            };
            for (k, v) in items {
                let path = if prefix.is_empty() { k } else { format!("{prefix}.{k}") };
                if matches!(v, Bson::Document(_) | Bson::Array(_)) {
                    set.insert((doc, path.clone()));
                    walk(set, doc, &path, v);
                }
            }
        }
        for (i, d) in self.docs.iter().enumerate() {
            self.expanded.insert((i, String::new()));
            walk(&mut self.expanded, i, "", &Bson::Document(d.clone()));
        }
    }

    pub fn collapse_all(&mut self) {
        self.expanded.clear();
    }

    /// Mode selector buttons, drawn by the owner in its result toolbar.
    /// Returns true when the user picked a different mode.
    pub fn mode_selector(&mut self, ui: &mut Ui) -> bool {
        let before = self.mode;
        ui.selectable_value(&mut self.mode, ViewMode::Tree, format!("{} Tree", icon::TREE_VIEW));
        ui.selectable_value(&mut self.mode, ViewMode::Table, format!("{} Table", icon::TABLE));
        ui.selectable_value(&mut self.mode, ViewMode::Json, format!("{} JSON", icon::BRACKETS_CURLY));
        if self.mode == ViewMode::Tree {
            ui.separator();
            if ui.small_button(icon::ARROWS_OUT_SIMPLE).on_hover_text("Expand all").clicked() {
                self.expand_all();
            }
            if ui.small_button(icon::ARROWS_IN_SIMPLE).on_hover_text("Collapse all").clicked() {
                self.collapse_all();
            }
        }
        self.mode != before
    }

    pub fn ui(&mut self, ui: &mut Ui, id: egui::Id, editable: bool) -> Option<ResultAction> {
        if self.docs.is_empty() {
            ui.add_space(8.0);
            ui.label(widgets::muted(ui, "No documents."));
            if editable {
                let mut act = None;
                if ui.button(format!("{} Insert Document…", icon::PLUS)).clicked() {
                    act = Some(ResultAction::Insert);
                }
                return act;
            }
            return None;
        }
        match self.mode {
            ViewMode::Tree => self.tree_ui(ui, id, editable),
            ViewMode::Table => self.table_ui(ui, id, editable),
            ViewMode::Json => self.json_ui(ui, id, editable),
        }
    }

    fn doc_menu(&self, ui: &mut Ui, doc: usize, editable: bool, action: &mut Option<ResultAction>) {
        if editable && ui.button(format!("{} Edit Document…", icon::PENCIL_SIMPLE)).clicked() {
            *action = Some(ResultAction::EditDocument(doc));
        }
        if !editable && ui.button(format!("{} View Document…", icon::EYE)).clicked() {
            *action = Some(ResultAction::EditDocument(doc));
        }
        if ui.button(format!("{} Copy Document", icon::COPY)).clicked() {
            ui.ctx().copy_text(ejson::format_document(&self.docs[doc]));
        }
        if ui.button(format!("{} Copy as Extended JSON", icon::COPY_SIMPLE)).clicked() {
            ui.ctx().copy_text(ejson::to_relaxed_json(&self.docs[doc], true));
        }
        if editable {
            ui.separator();
            if ui.button(format!("{} Insert Document…", icon::PLUS)).clicked() {
                *action = Some(ResultAction::Insert);
            }
            if ui.button(format!("{} Duplicate Document", icon::COPY_SIMPLE)).clicked() {
                *action = Some(ResultAction::Duplicate(doc));
            }
            if ui
                .button(RichText::new(format!("{} Delete Document", icon::TRASH)).color(ui.visuals().error_fg_color))
                .clicked()
            {
                *action = Some(ResultAction::Delete(doc));
            }
        }
    }

    fn field_menu(&self, ui: &mut Ui, doc: usize, path: &str, editable: bool, action: &mut Option<ResultAction>) {
        if editable && ui.button(format!("{} Edit Value…", icon::PENCIL_SIMPLE_LINE)).clicked() {
            *action = Some(ResultAction::EditValue { doc, path: path.to_string() });
        }
        if ui.button(format!("{} Copy Value as JSON", icon::BRACKETS_CURLY)).clicked()
            && let Some(v) = get_path(&self.docs[doc], path)
        {
            ui.ctx().copy_text(ejson::format_pretty(v));
        }
        if ui.button(format!("{} Copy Value", icon::COPY)).clicked()
            && let Some(v) = get_path(&self.docs[doc], path)
        {
            let text = match v {
                Bson::String(s) => s.clone(),
                other => ejson::format_pretty(other),
            };
            ui.ctx().copy_text(text);
        }
        if ui.button(format!("{} Copy Field Path", icon::PATH)).clicked() {
            ui.ctx().copy_text(path.to_string());
        }
        if editable && path != "_id" && ui.button(format!("{} Remove Field", icon::ERASER)).clicked() {
            *action = Some(ResultAction::RemoveField { doc, path: path.to_string() });
        }
        ui.separator();
        self.doc_menu(ui, doc, editable, action);
    }

    fn tree_ui(&mut self, ui: &mut Ui, id: egui::Id, editable: bool) -> Option<ResultAction> {
        let mut inline = self.inline.take();
        let rows = self.rows();
        let mut toggles: Vec<(usize, String)> = Vec::new();
        let mut select: Option<usize> = None;
        let mut action: Option<ResultAction> = None;
        let row_h = ui.text_style_height(&egui::TextStyle::Body) + 6.0;
        let selected = self.selected;
        let mut outcome: Option<InlineOutcome> = None;
        let mut start: Option<(usize, String)> = None;

        TableBuilder::new(ui)
            .id_salt(id.with("tree"))
            .striped(true)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::initial(300.0).at_least(120.0).clip(true))
            .column(Column::remainder().at_least(120.0).clip(true))
            .column(Column::initial(90.0).at_least(60.0).clip(true))
            .auto_shrink([false, false])
            .header(row_h + 2.0, |mut h| {
                h.col(|ui| {
                    ui.strong("Key");
                });
                h.col(|ui| {
                    ui.strong("Value");
                });
                h.col(|ui| {
                    ui.strong("Type");
                });
            })
            .body(|body| {
                body.rows(row_h, rows.len(), |mut row| {
                    let r = &rows[row.index()];
                    row.set_selected(selected == Some(r.doc) && r.depth == 0);
                    let container = r.is_container();
                    let open = self.expanded.contains(&(r.doc, r.path.clone()));
                    row.col(|ui| {
                        ui.add_space(r.depth as f32 * 16.0);
                        if container {
                            let caret = if open { icon::CARET_DOWN } else { icon::CARET_RIGHT };
                            if ui.add(egui::Button::new(caret).frame(false).small()).clicked() {
                                toggles.push((r.doc, r.path.clone()));
                            }
                        } else {
                            ui.add_space(18.0);
                        }
                        let key = if r.depth == 0 {
                            RichText::new(&r.key).strong()
                        } else {
                            RichText::new(&r.key)
                        };
                        ui.add(egui::Label::new(key).selectable(false).truncate());
                    });
                    row.col(|ui| {
                        if let Some(ed) = inline.as_mut().filter(|e| e.doc == r.doc && e.path == r.path && r.depth > 0) {
                            if let Some(o) = Self::inline_cell(ui, id, ed) {
                                outcome = Some(o);
                            }
                        } else {
                            let color = widgets::type_color(ui, r.type_name());
                            ui.add(
                                egui::Label::new(RichText::new(r.value_text()).monospace().color(color))
                                    .selectable(false)
                                    .truncate(),
                            );
                        }
                    });
                    row.col(|ui| {
                        ui.add(egui::Label::new(widgets::muted(ui, r.type_name())).selectable(false));
                    });
                    let resp = row.response();
                    if resp.clicked() {
                        select = Some(r.doc);
                    }
                    if resp.double_clicked() {
                        if container {
                            toggles.push((r.doc, r.path.clone()));
                        } else if editable {
                            start = Some((r.doc, r.path.clone()));
                        }
                    }
                    resp.context_menu(|ui| {
                        select = Some(r.doc);
                        if r.depth == 0 {
                            self.doc_menu(ui, r.doc, editable, &mut action);
                        } else {
                            self.field_menu(ui, r.doc, &r.path, editable, &mut action);
                        }
                    });
                });
            });

        for t in toggles {
            if !self.expanded.remove(&t) {
                self.expanded.insert(t);
            }
        }
        if select.is_some() {
            self.selected = select;
        }
        self.after_inline(inline, outcome, start, action)
    }

    /// Common end of the tree/table views: finish or restart inline editing.
    fn after_inline(
        &mut self,
        inline: Option<InlineEdit>,
        outcome: Option<InlineOutcome>,
        start: Option<(usize, String)>,
        mut action: Option<ResultAction>,
    ) -> Option<ResultAction> {
        match (inline, outcome) {
            (Some(ed), Some(o)) => {
                if let Some(a) = self.finish_inline(ed, o) {
                    action = Some(a);
                }
            }
            (ed, _) => self.inline = ed,
        }
        if let Some((doc, path)) = start {
            self.selected = Some(doc);
            if let Some(a) = self.start_inline(doc, &path) {
                action = Some(a);
            }
        }
        action
    }

    fn table_ui(&mut self, ui: &mut Ui, id: egui::Id, editable: bool) -> Option<ResultAction> {
        // Columns: union of top-level keys, `_id` first, in order of appearance.
        let mut cols: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        if self.docs.iter().any(|d| d.contains_key("_id")) {
            cols.push("_id".into());
            seen.insert("_id".to_string());
        }
        for d in &self.docs {
            for k in d.keys() {
                if seen.insert(k.clone()) {
                    cols.push(k.clone());
                }
                if cols.len() >= 200 {
                    break;
                }
            }
        }
        let row_h = ui.text_style_height(&egui::TextStyle::Body) + 6.0;
        let mut action = None;
        let mut select = None;
        let selected = self.selected;
        let mut inline = self.inline.take();
        let mut outcome: Option<InlineOutcome> = None;
        let mut start: Option<(usize, String)> = None;

        egui::ScrollArea::horizontal()
            .id_salt(id.with("table_h"))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut tb = TableBuilder::new(ui)
                    .id_salt(id.with("table"))
                    .striped(true)
                    .resizable(true)
                    .sense(Sense::click())
                    .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                    .auto_shrink([false, false])
                    .column(Column::initial(48.0).at_least(32.0));
                for c in &cols {
                    let w = if c == "_id" { 230.0 } else { 160.0 };
                    tb = tb.column(Column::initial(w).at_least(40.0).clip(true));
                }
                tb.header(row_h + 2.0, |mut h| {
                    h.col(|ui| {
                        ui.strong("#");
                    });
                    for c in &cols {
                        h.col(|ui| {
                            ui.strong(c);
                        });
                    }
                })
                .body(|body| {
                    body.rows(row_h, self.docs.len(), |mut row| {
                        let i = row.index();
                        row.set_selected(selected == Some(i));
                        let doc = &self.docs[i];
                        row.col(|ui| {
                            ui.label(widgets::muted(ui, (self.first_number + i as u64 + 1).to_string()));
                        });
                        for c in &cols {
                            let editing = inline.as_mut().filter(|e| e.doc == i && e.path == *c);
                            let (_, resp) = row.col(|ui| match doc.get(c) {
                                Some(_) if editing.is_some() => {
                                    if let Some(o) = Self::inline_cell(ui, id, editing.unwrap()) {
                                        outcome = Some(o);
                                    }
                                }
                                Some(v) => {
                                    let tn = ejson::type_name(v);
                                    let text = single_line(&ejson::format_scalar(v));
                                    ui.add(
                                        egui::Label::new(RichText::new(text).monospace().color(widgets::type_color(ui, tn)))
                                            .selectable(false)
                                            .truncate(),
                                    )
                                    .on_hover_text(tn);
                                }
                                None => {
                                    ui.label(widgets::muted(ui, "—"));
                                }
                            });
                            if resp.clicked() || resp.secondary_clicked() {
                                select = Some(i);
                            }
                            resp.context_menu(|ui| {
                                select = Some(i);
                                if doc.contains_key(c) {
                                    self.field_menu(ui, i, c, editable, &mut action);
                                } else {
                                    self.doc_menu(ui, i, editable, &mut action);
                                }
                            });
                            if resp.double_clicked() {
                                if editable && doc.contains_key(c) {
                                    start = Some((i, c.clone()));
                                } else {
                                    action = Some(ResultAction::EditDocument(i));
                                }
                            }
                        }
                        let resp = row.response();
                        if resp.clicked() {
                            select = Some(i);
                        }
                    });
                });
            });
        if select.is_some() {
            self.selected = select;
        }
        self.after_inline(inline, outcome, start, action)
    }

    /// JSON view: one highlighted, selectable block per document, each with
    /// its own header and actions, so documents can be edited one by one.
    fn json_ui(&mut self, ui: &mut Ui, id: egui::Id, editable: bool) -> Option<ResultAction> {
        if self.json_cache.len() != self.docs.len() {
            self.json_cache = self.docs.iter().map(ejson::format_document).collect();
            let line_h = ui.text_style_height(&egui::TextStyle::Monospace);
            self.json_heights = self.json_cache.iter().map(|t| (t.lines().count() as f32) * line_h + 40.0).collect();
        }
        let mut heights = std::mem::take(&mut self.json_heights);
        let mut action = None;
        let mut select = None;
        let selected = self.selected;
        egui::ScrollArea::both().id_salt(id.with("json")).auto_shrink([false, false]).show(ui, |ui| {
            #[allow(clippy::needless_range_loop)]
            for i in 0..self.docs.len() {
                let width = ui.available_width().max(1.0);
                let est = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(width, heights[i]));
                if !ui.is_rect_visible(est) {
                    ui.allocate_space(egui::vec2(width, heights[i]));
                    continue;
                }
                let is_sel = selected == Some(i);
                let frame = egui::Frame::group(ui.style()).inner_margin(egui::Margin::symmetric(6, 4)).stroke(if is_sel {
                    ui.visuals().selection.stroke
                } else {
                    ui.visuals().widgets.noninteractive.bg_stroke
                });
                let resp = frame
                    .show(ui, |ui| {
                        ui.set_min_width(width - 14.0);
                        // Header: number, _id and per-document actions.
                        let header = ui.horizontal(|ui| {
                            let doc = &self.docs[i];
                            ui.label(RichText::new(format!("({})", self.first_number + i as u64 + 1)).strong());
                            if let Some(oid) = doc.get("_id") {
                                ui.label(
                                    RichText::new(ejson::format_inline(oid))
                                        .monospace()
                                        .color(widgets::type_color(ui, ejson::type_name(oid))),
                                );
                            }
                            ui.label(widgets::muted(ui, format!("{} fields", doc.len())));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if editable {
                                    if ui
                                        .small_button(RichText::new(icon::TRASH).color(ui.visuals().error_fg_color))
                                        .on_hover_text("Delete document")
                                        .clicked()
                                    {
                                        action = Some(ResultAction::Delete(i));
                                    }
                                    if ui.small_button(icon::COPY_SIMPLE).on_hover_text("Duplicate document").clicked() {
                                        action = Some(ResultAction::Duplicate(i));
                                    }
                                }
                                if ui.small_button(icon::COPY).on_hover_text("Copy document").clicked() {
                                    ui.ctx().copy_text(self.json_cache[i].clone());
                                }
                                let (ic, tip) = if editable {
                                    (icon::PENCIL_SIMPLE, "Edit document (JSON)")
                                } else {
                                    (icon::EYE, "View document")
                                };
                                if ui.small_button(ic).on_hover_text(tip).clicked() {
                                    action = Some(ResultAction::EditDocument(i));
                                }
                            });
                        });
                        let hr = header.response.interact(Sense::click());
                        if hr.clicked() {
                            select = Some(i);
                        }
                        if hr.double_clicked() {
                            action = Some(ResultAction::EditDocument(i));
                        }
                        hr.context_menu(|ui| {
                            select = Some(i);
                            self.doc_menu(ui, i, editable, &mut action);
                        });
                        let r = widgets::bson_view(ui, id.with(("json_doc", i)), &self.json_cache[i], |ui| {
                            select = Some(i);
                            self.doc_menu(ui, i, editable, &mut action);
                        });
                        if r.clicked() || r.drag_started() || r.secondary_clicked() {
                            select = Some(i);
                        }
                    })
                    .response;
                heights[i] = resp.rect.height();
            }
        });
        self.json_heights = heights;
        if select.is_some() {
            self.selected = select;
        }
        action
    }

    /// Start editing a value in place; containers and multi-line strings fall
    /// back to the value editor window, `_id` to the document editor.
    fn start_inline(&mut self, doc: usize, path: &str) -> Option<ResultAction> {
        let d = self.docs.get(doc)?;
        if path == "_id" {
            return Some(ResultAction::EditDocument(doc));
        }
        let v = get_path(d, path)?;
        let (text, was_string) = match v {
            Bson::Document(_) | Bson::Array(_) => {
                return Some(ResultAction::EditValue { doc, path: path.to_string() });
            }
            Bson::String(s) if s.contains('\n') => {
                return Some(ResultAction::EditValue { doc, path: path.to_string() });
            }
            Bson::String(s) => (s.clone(), true),
            other => (ejson::format_inline(other), false),
        };
        self.inline = Some(InlineEdit {
            doc,
            path: path.to_string(),
            original: text.clone(),
            text,
            was_string,
            focused: false,
            error: None,
        });
        None
    }

    /// Draw the in-place editor; returns what the user decided, if anything.
    fn inline_cell(ui: &mut Ui, id: egui::Id, ed: &mut InlineEdit) -> Option<InlineOutcome> {
        let eid = id.with(("inline", ed.doc, &ed.path));
        let resp = ui.add(
            egui::TextEdit::singleline(&mut ed.text)
                .id(eid)
                .font(egui::TextStyle::Monospace)
                .margin(egui::vec2(2.0, 0.0))
                .desired_width(f32::INFINITY),
        );
        if let Some(err) = &ed.error {
            ui.painter()
                .rect_stroke(resp.rect, 2.0, (1.5, ui.visuals().error_fg_color), egui::StrokeKind::Outside);
            resp.clone().on_hover_text(err);
        }
        if !ed.focused {
            ed.focused = true;
            resp.request_focus();
            let mut st = egui::text_edit::TextEditState::load(ui.ctx(), eid).unwrap_or_default();
            st.cursor.set_char_range(Some(egui::text::CCursorRange::select_all_str(&ed.text)));
            st.store(ui.ctx(), eid);
            return None;
        }
        if resp.lost_focus() {
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                return Some(InlineOutcome::Cancel);
            }
            return Some(InlineOutcome::Commit);
        }
        None
    }

    /// Turn a finished inline edit into an action (or keep it open on error).
    fn finish_inline(&mut self, mut ed: InlineEdit, outcome: InlineOutcome) -> Option<ResultAction> {
        if matches!(outcome, InlineOutcome::Cancel) || ed.text == ed.original {
            return None;
        }
        let value = if ed.was_string {
            Ok(Bson::String(ed.text.clone()))
        } else {
            ejson::parse_value(&ed.text).map_err(|e| e.to_string())
        };
        match value {
            Ok(value) => Some(ResultAction::SetValue {
                doc: ed.doc,
                path: ed.path,
                value,
            }),
            Err(e) => {
                ed.error = Some(format!("{e}  (Esc to cancel)"));
                ed.focused = false;
                self.inline = Some(ed);
                None
            }
        }
    }
}
