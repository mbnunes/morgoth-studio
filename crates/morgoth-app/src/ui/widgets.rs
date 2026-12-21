use std::sync::Arc;

use egui::{Color32, RichText, TextBuffer, Ui};
use egui_extras::syntax_highlighting::{CodeTheme, highlight};

/// Multi-line code editor with syntax highlighting (`lang`: "js" or "json").
pub fn code_editor(ui: &mut Ui, id: egui::Id, text: &mut String, lang: &'static str, rows: usize) -> egui::Response {
    code_editor_output(ui, id, text, lang, rows).response.response
}

/// Like [`code_editor`], but returns the full output (cursor, galley…).
pub fn code_editor_output(ui: &mut Ui, id: egui::Id, text: &mut String, lang: &'static str, rows: usize) -> egui::text_edit::TextEditOutput {
    let theme = CodeTheme::from_memory(ui.ctx(), ui.style());
    let mut layouter = |ui: &Ui, buf: &dyn TextBuffer, wrap_width: f32| -> Arc<egui::Galley> {
        let mut job = highlight(ui.ctx(), ui.style(), &theme, buf.as_str(), lang);
        job.wrap.max_width = wrap_width;
        ui.ctx().fonts_mut(|f| f.layout_job(job))
    };
    egui::TextEdit::multiline(text)
        .id(id)
        .font(egui::TextStyle::Monospace)
        .code_editor()
        .desired_rows(rows)
        .lock_focus(true)
        .desired_width(f32::INFINITY)
        .layouter(&mut layouter)
        .show(ui)
}

/// Single-line monospace input used in the query bar.
pub fn query_field(ui: &mut Ui, id: &str, text: &mut String, hint: &str, width: f32) -> egui::Response {
    ui.add(
        egui::TextEdit::singleline(text)
            .id_salt(id)
            .font(egui::TextStyle::Monospace)
            .hint_text(hint)
            .desired_width(width),
    )
}

pub fn error_label(ui: &mut Ui, msg: &str) {
    ui.label(RichText::new(format!("{}  {msg}", egui_phosphor::regular::WARNING_CIRCLE)).color(ui.visuals().error_fg_color));
}

pub fn muted(ui: &Ui, text: impl Into<String>) -> RichText {
    RichText::new(text.into()).color(ui.visuals().weak_text_color())
}

/// Colour used for each BSON type in the tree/table views.
pub fn type_color(ui: &Ui, type_name: &str) -> Color32 {
    let dark = ui.visuals().dark_mode;
    match type_name {
        "String" => {
            if dark {
                Color32::from_rgb(152, 195, 121)
            } else {
                Color32::from_rgb(40, 120, 40)
            }
        }
        "Int32" | "Int64" | "Double" | "Decimal128" => {
            if dark {
                Color32::from_rgb(209, 154, 102)
            } else {
                Color32::from_rgb(170, 90, 0)
            }
        }
        "ObjectId" | "UUID" => {
            if dark {
                Color32::from_rgb(97, 175, 239)
            } else {
                Color32::from_rgb(20, 90, 180)
            }
        }
        "Date" | "Timestamp" => {
            if dark {
                Color32::from_rgb(198, 120, 221)
            } else {
                Color32::from_rgb(130, 50, 160)
            }
        }
        "Boolean" | "Null" | "Undefined" => {
            if dark {
                Color32::from_rgb(224, 108, 117)
            } else {
                Color32::from_rgb(180, 40, 50)
            }
        }
        _ => ui.visuals().text_color(),
    }
}

/// Toolbar button: icon above label, like a classic desktop toolbar.
pub fn tool_button(ui: &mut Ui, icon: &str, label: &str, enabled: bool) -> egui::Response {
    let mut job = egui::text::LayoutJob {
        halign: egui::Align::Center,
        ..Default::default()
    };
    let color = if enabled { ui.visuals().text_color() } else { ui.visuals().weak_text_color() };
    let fmt = |size: f32| egui::TextFormat {
        font_id: egui::FontId::proportional(size),
        color,
        ..Default::default()
    };
    job.append(icon, 0.0, fmt(22.0));
    job.append(&format!("\n{label}"), 0.0, fmt(12.5));
    let btn = egui::Button::new(job).frame(false).min_size(egui::vec2(68.0, 48.0));
    ui.add_enabled(enabled, btn)
}
