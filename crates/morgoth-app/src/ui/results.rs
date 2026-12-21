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
    EditValue { doc: usize, path: String },
    RemoveField { doc: usize, path: String },
    Delete(usize),
    Duplicate(usize),
    Insert,
}

#[derive(Default)]
pub struct ResultView {
    pub docs: Vec<Document>,
    pub mode: ViewMode,
    /// Number shown for the first document (1-based paging offset).
    pub first_number: u64,
    pub selected: Option<usize>,
    expanded: HashSet<(usize, String)>,
    json_cache: Option<String>,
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
        self.json_cache = None;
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
            ViewMode::Json => {
                self.json_ui(ui, id);
                None
            }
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
        let rows = self.rows();
        let mut toggles: Vec<(usize, String)> = Vec::new();
        let mut select: Option<usize> = None;
        let mut action: Option<ResultAction> = None;
        let row_h = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
        let selected = self.selected;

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
                        let color = widgets::type_color(ui, r.type_name());
                        ui.add(
                            egui::Label::new(RichText::new(r.value_text()).monospace().color(color))
                                .selectable(false)
                                .truncate(),
                        );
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
                            action = Some(ResultAction::EditValue {
                                doc: r.doc,
                                path: r.path.clone(),
                            });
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
        let row_h = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
        let mut action = None;
        let mut select = None;
        let selected = self.selected;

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
                        let mut clicked_col: Option<&String> = None;
                        for c in &cols {
                            let (_, resp) = row.col(|ui| match doc.get(c) {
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
                            if resp.double_clicked() || resp.secondary_clicked() {
                                clicked_col = Some(c);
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
                                    action = Some(ResultAction::EditValue { doc: i, path: c.clone() });
                                } else {
                                    action = Some(ResultAction::EditDocument(i));
                                }
                            }
                        }
                        let _ = clicked_col;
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
        action
    }

    fn json_ui(&mut self, ui: &mut Ui, id: egui::Id) {
        let text = self.json_cache.get_or_insert_with(|| {
            self.docs
                .iter()
                .enumerate()
                .map(|(i, d)| format!("/* {} */\n{}", self.first_number + i as u64 + 1, ejson::format_document(d)))
                .collect::<Vec<_>>()
                .join("\n\n")
        });
        egui::ScrollArea::both().id_salt(id.with("json")).auto_shrink([false, false]).show(ui, |ui| {
            let theme = egui_extras::syntax_highlighting::CodeTheme::from_memory(ui.ctx(), ui.style());
            egui_extras::syntax_highlighting::code_view_ui(ui, &theme, text, "js");
        });
    }
}
