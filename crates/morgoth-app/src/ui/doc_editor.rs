//! Document and value editor windows.

use egui::{Context, Id};
use egui_phosphor::regular as icon;
use morgoth_core::bson::{Bson, Document};
use morgoth_core::ejson;

use super::widgets;

pub enum DocEditorMode {
    Insert,
    Edit { original_id: Bson },
    View,
}

pub struct DocEditor {
    pub id: Id,
    pub title: String,
    pub text: String,
    pub mode: DocEditorMode,
    pub error: Option<String>,
}

pub enum DocEditorResult {
    Insert(Vec<Document>),
    Replace { id: Bson, doc: Document },
    Cancel,
}

impl DocEditor {
    pub fn insert(id: Id, target: &str) -> Self {
        Self {
            id,
            title: format!("Insert Document — {target}"),
            text: "{\n  \n}".into(),
            mode: DocEditorMode::Insert,
            error: None,
        }
    }

    pub fn edit(id: Id, target: &str, doc: &Document) -> Self {
        match doc.get("_id") {
            Some(oid) => Self {
                id,
                title: format!("Edit Document — {target}"),
                text: ejson::format_document(doc),
                mode: DocEditorMode::Edit { original_id: oid.clone() },
                error: None,
            },
            None => Self::view(id, target, doc),
        }
    }

    pub fn view(id: Id, target: &str, doc: &Document) -> Self {
        Self {
            id,
            title: format!("View Document — {target}"),
            text: ejson::format_document(doc),
            mode: DocEditorMode::View,
            error: None,
        }
    }

    fn parse(&self) -> Result<Vec<Document>, String> {
        match self.mode {
            DocEditorMode::Insert => {
                let trimmed = self.text.trim_start();
                if trimmed.starts_with('[') {
                    ejson::parse_pipeline(&self.text).map_err(|e| e.to_string())
                } else {
                    ejson::parse_document(&self.text).map(|d| vec![d]).map_err(|e| e.to_string())
                }
            }
            _ => ejson::parse_document(&self.text).map(|d| vec![d]).map_err(|e| e.to_string()),
        }
    }

    pub fn show(&mut self, ctx: &Context) -> Option<DocEditorResult> {
        let mut result = None;
        let mut open = true;
        let read_only = matches!(self.mode, DocEditorMode::View);
        egui::Window::new(&self.title)
            .id(self.id)
            .open(&mut open)
            .default_size([620.0, 520.0])
            .resizable(true)
            .collapsible(false)
            .show(ctx, |ui| {
                egui::Panel::bottom(self.id.with("buttons")).show(ui, |ui| {
                    if let Some(e) = &self.error {
                        widgets::error_label(ui, e);
                    }
                    ui.horizontal(|ui| {
                        if !read_only {
                            if ui.button(format!("{} Validate", icon::CHECK_CIRCLE)).clicked() {
                                self.error = self.parse().err();
                                if self.error.is_none() {
                                    self.error = None;
                                }
                            }
                            if ui.button(format!("{} Format", icon::TEXT_ALIGN_LEFT)).clicked() {
                                match self.parse() {
                                    Ok(docs) if docs.len() == 1 && !self.text.trim_start().starts_with('[') => {
                                        self.text = ejson::format_document(&docs[0]);
                                        self.error = None;
                                    }
                                    Ok(docs) => {
                                        let arr = Bson::Array(docs.into_iter().map(Bson::Document).collect());
                                        self.text = ejson::format_pretty(&arr);
                                        self.error = None;
                                    }
                                    Err(e) => self.error = Some(e),
                                }
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if read_only {
                                if ui.button("Close").clicked() {
                                    result = Some(DocEditorResult::Cancel);
                                }
                                if ui.button(format!("{} Copy", icon::COPY)).clicked() {
                                    ui.ctx().copy_text(self.text.clone());
                                }
                                return;
                            }
                            let label = if matches!(self.mode, DocEditorMode::Insert) { "Insert" } else { "Save" };
                            if ui.button(format!("{} {label}", icon::FLOPPY_DISK)).clicked() {
                                match self.parse() {
                                    Ok(mut docs) => {
                                        result = Some(match &self.mode {
                                            DocEditorMode::Edit { original_id } => DocEditorResult::Replace {
                                                id: original_id.clone(),
                                                doc: docs.remove(0),
                                            },
                                            _ => DocEditorResult::Insert(docs),
                                        });
                                    }
                                    Err(e) => self.error = Some(e),
                                }
                            }
                            if ui.button("Cancel").clicked() {
                                result = Some(DocEditorResult::Cancel);
                            }
                            if matches!(self.mode, DocEditorMode::Insert) {
                                ui.label(widgets::muted(ui, "Tip: an array inserts many documents"));
                            }
                        });
                    });
                });
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    if read_only {
                        let theme = egui_extras::syntax_highlighting::CodeTheme::from_memory(ui.ctx(), ui.style());
                        egui_extras::syntax_highlighting::code_view_ui(ui, &theme, &self.text, "js");
                    } else {
                        widgets::code_editor(ui, self.id.with("text"), &mut self.text, "json", 20);
                    }
                });
            });
        if !open {
            result = Some(DocEditorResult::Cancel);
        }
        result
    }
}

/// Edit a single field value (inline `$set`).
pub struct ValueEditor {
    pub id: Id,
    pub doc_id: Bson,
    pub path: String,
    pub text: String,
    pub as_string: bool,
    pub original_type: &'static str,
    pub error: Option<String>,
}

pub enum ValueEditorResult {
    Set { id: Box<Bson>, path: String, value: Box<Bson> },
    Cancel,
}

impl ValueEditor {
    pub fn new(id: Id, doc_id: Bson, path: String, value: &Bson) -> Self {
        let (text, as_string) = match value {
            Bson::String(s) => (s.clone(), true),
            other => (ejson::format_pretty(other), false),
        };
        Self {
            id,
            doc_id,
            path,
            text,
            as_string,
            original_type: ejson::type_name(value),
            error: None,
        }
    }

    pub fn show(&mut self, ctx: &Context) -> Option<ValueEditorResult> {
        let mut result = None;
        let mut open = true;
        egui::Window::new(format!("Edit Value — {}", self.path))
            .id(self.id)
            .open(&mut open)
            .default_size([480.0, 260.0])
            .collapsible(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!("Original type: {}", self.original_type));
                    ui.checkbox(&mut self.as_string, "Store as String")
                        .on_hover_text("Off: the text is parsed as a value (e.g. 42, true, ISODate(\"…\"), { a: 1 })");
                });
                widgets::code_editor(ui, self.id.with("text"), &mut self.text, "json", 6);
                if let Some(e) = &self.error {
                    widgets::error_label(ui, e);
                }
                ui.horizontal(|ui| {
                    if ui.button(format!("{} Save", icon::FLOPPY_DISK)).clicked() {
                        let value = if self.as_string {
                            Ok(Bson::String(self.text.clone()))
                        } else {
                            ejson::parse_value(&self.text).map_err(|e| e.to_string())
                        };
                        match value {
                            Ok(v) => {
                                result = Some(ValueEditorResult::Set {
                                    id: Box::new(self.doc_id.clone()),
                                    path: self.path.clone(),
                                    value: Box::new(v),
                                })
                            }
                            Err(e) => self.error = Some(e),
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        result = Some(ValueEditorResult::Cancel);
                    }
                });
            });
        if !open {
            result = Some(ValueEditorResult::Cancel);
        }
        result
    }
}
