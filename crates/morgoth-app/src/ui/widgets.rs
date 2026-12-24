use std::sync::Arc;

use egui::{Color32, RichText, TextBuffer, Ui};
use egui_extras::syntax_highlighting::{CodeTheme, highlight};

/// Multi-line code editor with syntax highlighting (`lang`: "js" or "json").
pub fn code_editor(ui: &mut Ui, id: egui::Id, text: &mut String, lang: &'static str, rows: usize) -> egui::Response {
    code_editor_output(ui, id, text, lang, rows).response.response
}

/// Like [`code_editor`], but returns the full output (cursor, galley…).
///
/// "json" uses the BSON-aware highlighter (keys, strings, numbers, ObjectId,
/// dates… each in their own colour); anything else uses the generic one.
/// Right-click keeps the selection and offers Cut / Copy / Paste / Select All.
pub fn code_editor_output(ui: &mut Ui, id: egui::Id, text: &mut String, lang: &'static str, rows: usize) -> egui::text_edit::TextEditOutput {
    let theme = CodeTheme::from_memory(ui.ctx(), ui.style());
    let mut layouter = |ui: &Ui, buf: &dyn TextBuffer, wrap_width: f32| -> Arc<egui::Galley> {
        let mut job = if lang == "json" {
            bson_job(ui.ctx(), ui.style(), buf.as_str())
        } else {
            highlight(ui.ctx(), ui.style(), &theme, buf.as_str(), lang)
        };
        job.wrap.max_width = wrap_width;
        ui.ctx().fonts_mut(|f| f.layout_job(job))
    };
    let mut out = egui::TextEdit::multiline(text)
        .id(id)
        .font(egui::TextStyle::Monospace)
        .code_editor()
        .desired_rows(rows)
        .lock_focus(true)
        .desired_width(f32::INFINITY)
        .layouter(&mut layouter)
        .show(ui);
    keep_selection_on_right_click(ui, id, &mut out);
    let mut cmd = None;
    out.response.response.context_menu(|ui| cmd = edit_menu(ui, &out, text, true));
    if let Some(cmd) = cmd {
        apply_edit_cmd(ui, id, &mut out, text, cmd);
    }
    out
}

/// Read-only, selectable, highlighted BSON text (shell syntax).
///
/// Unlike a selectable label, a right-click does not drop the selection; the
/// context menu offers Copy / Select All followed by whatever `extra_menu` adds.
pub fn bson_view(ui: &mut Ui, id: egui::Id, text: &str, extra_menu: impl FnOnce(&mut Ui)) -> egui::Response {
    let mut layouter = |ui: &Ui, buf: &dyn TextBuffer, _wrap_width: f32| -> Arc<egui::Galley> {
        let job = bson_job(ui.ctx(), ui.style(), buf.as_str());
        ui.ctx().fonts_mut(|f| f.layout_job(job))
    };
    let mut ro: &str = text;
    let mut out = egui::TextEdit::multiline(&mut ro)
        .id(id)
        .font(egui::TextStyle::Monospace)
        .code_editor()
        .frame(egui::Frame::NONE)
        .desired_rows(1)
        .desired_width(f32::INFINITY)
        .layouter(&mut layouter)
        .show(ui);
    keep_selection_on_right_click(ui, id, &mut out);
    let mut cmd = None;
    out.response.response.context_menu(|ui| {
        cmd = edit_menu(ui, &out, text, false);
        ui.separator();
        extra_menu(ui);
    });
    if let Some(cmd) = cmd {
        let mut owned = text.to_string();
        apply_edit_cmd(ui, id, &mut out, &mut owned, cmd);
    }
    out.response.response
}

/// egui moves the text cursor on *any* pointer press, so a right-click used to
/// wipe the selection before the context menu could copy it. Restore the
/// selection from the last frame without a secondary-button interaction.
fn keep_selection_on_right_click(ui: &Ui, id: egui::Id, out: &mut egui::text_edit::TextEditOutput) {
    let snap_id = id.with("__selection_before_right_click");
    let secondary = ui.input(|i| i.pointer.secondary_down() || i.pointer.secondary_pressed() || i.pointer.secondary_released());
    if secondary {
        if let Some(snap) = ui.data(|d| d.get_temp::<egui::text_edit::TextEditState>(snap_id)) {
            out.cursor_range = snap.cursor.char_range();
            out.state = snap.clone();
            snap.store(ui.ctx(), id);
        }
    } else {
        ui.data_mut(|d| d.insert_temp(snap_id, out.state.clone()));
    }
}

#[derive(Clone, Copy)]
enum EditCmd {
    Cut,
    Paste,
    SelectAll,
}

fn edit_menu(ui: &mut Ui, out: &egui::text_edit::TextEditOutput, text: &str, editable: bool) -> Option<EditCmd> {
    use egui_phosphor::regular as icon;
    let selected = out.cursor_range.map(|r| r.slice_str(text).to_string()).filter(|s| !s.is_empty());
    let mut cmd = None;
    if editable
        && ui
            .add_enabled(selected.is_some(), egui::Button::new(format!("{} Cut", icon::SCISSORS)).shortcut_text("Ctrl+X"))
            .clicked()
    {
        ui.ctx().copy_text(selected.clone().unwrap_or_default());
        cmd = Some(EditCmd::Cut);
    }
    if ui
        .add_enabled(selected.is_some(), egui::Button::new(format!("{} Copy", icon::COPY)).shortcut_text("Ctrl+C"))
        .clicked()
    {
        ui.ctx().copy_text(selected.clone().unwrap_or_default());
    }
    if editable
        && ui
            .add(egui::Button::new(format!("{} Paste", icon::CLIPBOARD)).shortcut_text("Ctrl+V"))
            .clicked()
    {
        cmd = Some(EditCmd::Paste);
    }
    if ui
        .add(egui::Button::new(format!("{} Select All", icon::SELECTION_ALL)).shortcut_text("Ctrl+A"))
        .clicked()
    {
        cmd = Some(EditCmd::SelectAll);
    }
    if !editable && ui.button(format!("{} Copy All", icon::COPY_SIMPLE)).clicked() {
        ui.ctx().copy_text(text.to_string());
    }
    cmd
}

fn apply_edit_cmd(ui: &Ui, id: egui::Id, out: &mut egui::text_edit::TextEditOutput, text: &mut String, cmd: EditCmd) {
    use egui::text::{CCursor, CCursorRange};
    let mut state = out.state.clone();
    match cmd {
        EditCmd::SelectAll => {
            state.cursor.set_char_range(Some(CCursorRange::select_all_str(text)));
        }
        EditCmd::Cut => {
            if let Some(r) = out.cursor_range.filter(|r| !r.is_empty()) {
                let range = r.as_sorted_char_range();
                let start = range.start;
                text.delete_char_range(range);
                state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(start.0))));
            }
        }
        EditCmd::Paste => {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }
    }
    out.cursor_range = state.cursor.char_range();
    state.clone().store(ui.ctx(), id);
    out.state = state;
    ui.memory_mut(|m| m.request_focus(id));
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
    type_color_for(ui.visuals().dark_mode, type_name).unwrap_or_else(|| ui.visuals().text_color())
}

fn type_color_for(dark: bool, type_name: &str) -> Option<Color32> {
    let pick = |d: (u8, u8, u8), l: (u8, u8, u8)| {
        let (r, g, b) = if dark { d } else { l };
        Some(Color32::from_rgb(r, g, b))
    };
    match type_name {
        "String" => pick((152, 195, 121), (40, 120, 40)),
        "Int32" | "Int64" | "Double" | "Decimal128" => pick((209, 154, 102), (170, 90, 0)),
        "ObjectId" | "UUID" => pick((97, 175, 239), (20, 90, 180)),
        "Date" | "Timestamp" => pick((198, 120, 221), (130, 50, 160)),
        "Boolean" | "Null" | "Undefined" => pick((224, 108, 117), (180, 40, 50)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// BSON / shell-syntax highlighter
// ---------------------------------------------------------------------------

struct Palette {
    text: Color32,
    key: Color32,
    string: Color32,
    number: Color32,
    oid: Color32,
    date: Color32,
    literal: Color32,
    punct: Color32,
    comment: Color32,
    func: Color32,
}

impl Palette {
    fn new(dark: bool) -> Self {
        let c = |name: &str| type_color_for(dark, name).unwrap();
        Self {
            text: if dark { Color32::from_gray(220) } else { Color32::from_gray(30) },
            key: if dark {
                Color32::from_rgb(156, 206, 250)
            } else {
                Color32::from_rgb(0, 70, 140)
            },
            string: c("String"),
            number: c("Int32"),
            oid: c("ObjectId"),
            date: c("Date"),
            literal: c("Boolean"),
            punct: if dark { Color32::from_gray(150) } else { Color32::from_gray(110) },
            comment: if dark { Color32::from_gray(115) } else { Color32::from_gray(140) },
            func: if dark {
                Color32::from_rgb(86, 182, 194)
            } else {
                Color32::from_rgb(0, 120, 130)
            },
        }
    }
}

const JS_KEYWORDS: &[&str] = &[
    "const",
    "let",
    "var",
    "function",
    "return",
    "if",
    "else",
    "for",
    "while",
    "do",
    "break",
    "continue",
    "new",
    "typeof",
    "instanceof",
    "in",
    "of",
    "await",
    "async",
    "try",
    "catch",
    "finally",
    "throw",
    "this",
    "use",
];

/// Highlight shell-syntax BSON / JSON / mongosh JavaScript.
pub fn highlight_bson(text: &str, dark: bool, font: egui::FontId) -> egui::text::LayoutJob {
    let p = Palette::new(dark);
    let mut job = egui::text::LayoutJob::default();
    let push = |job: &mut egui::text::LayoutJob, s: &str, color: Color32| {
        job.append(
            s,
            0.0,
            egui::TextFormat {
                font_id: font.clone(),
                color,
                ..Default::default()
            },
        );
    };
    let b = text.as_bytes();
    let n = b.len();
    // Colour of the arguments of ObjectId("…"), ISODate("…"), NumberLong(…)…
    let mut call: Option<(Color32, usize)> = None;
    let mut paren_depth = 0usize;
    let next_non_space = |from: usize| -> Option<u8> {
        let mut k = from;
        while k < n && (b[k] == b' ' || b[k] == b'\t') {
            k += 1;
        }
        b.get(k).copied()
    };
    let mut i = 0;
    while i < n {
        let c = b[i];
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let end = text[i + 2..].find("*/").map_or(n, |e| i + 2 + e + 2);
            push(&mut job, &text[i..end], p.comment);
            i = end;
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            let end = text[i..].find('\n').map_or(n, |e| i + e);
            push(&mut job, &text[i..end], p.comment);
            i = end;
        } else if c == b'"' || c == b'\'' {
            let mut j = i + 1;
            while j < n && b[j] != c && b[j] != b'\n' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            let end = (j + 1).min(n);
            let color = if next_non_space(end) == Some(b':') && call.is_none() {
                p.key
            } else {
                call.map_or(p.string, |(c, _)| c)
            };
            push(&mut job, &text[i..end], color);
            i = end;
        } else if c.is_ascii_digit() || (c == b'-' && b.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let mut j = i + 1;
            while j < n && (b[j].is_ascii_alphanumeric() || matches!(b[j], b'.' | b'_' | b'+' | b'-')) {
                if matches!(b[j], b'+' | b'-') && !matches!(b[j - 1], b'e' | b'E') {
                    break;
                }
                j += 1;
            }
            push(&mut job, &text[i..j], call.map_or(p.number, |(c, _)| c));
            i = j;
        } else if c.is_ascii_alphabetic() || c == b'_' || c == b'$' {
            let mut j = i + 1;
            while j < n && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || b[j] == b'$') {
                j += 1;
            }
            let word = &text[i..j];
            let after = next_non_space(j);
            let color = if after == Some(b':') && call.is_none() {
                p.key
            } else if after == Some(b'(') {
                let color = match word {
                    "ObjectId" | "UUID" | "BinData" => p.oid,
                    "ISODate" | "Date" | "Timestamp" => p.date,
                    "NumberLong" | "NumberInt" | "NumberDecimal" | "NumberDouble" => p.number,
                    _ => p.func,
                };
                if call.is_none() && color != p.func {
                    call = Some((color, paren_depth));
                }
                color
            } else {
                match word {
                    "true" | "false" | "null" | "undefined" | "NaN" | "Infinity" | "MinKey" | "MaxKey" => p.literal,
                    w if JS_KEYWORDS.contains(&w) => p.date,
                    _ => p.text,
                }
            };
            push(&mut job, word, color);
            i = j;
        } else if c == b'(' {
            paren_depth += 1;
            push(&mut job, "(", call.map_or(p.punct, |(c, _)| c));
            i += 1;
        } else if c == b')' {
            paren_depth = paren_depth.saturating_sub(1);
            let color = call.map_or(p.punct, |(c, _)| c);
            if call.is_some_and(|(_, d)| d == paren_depth) {
                call = None;
            }
            push(&mut job, ")", color);
            i += 1;
        } else if matches!(c, b'{' | b'}' | b'[' | b']' | b',' | b':') {
            push(&mut job, &text[i..i + 1], p.punct);
            i += 1;
        } else {
            // Whitespace and anything else, as one plain run.
            let mut j = i + text[i..].chars().next().map_or(1, char::len_utf8);
            while j < n {
                let d = b[j];
                if d.is_ascii_alphanumeric()
                    || matches!(
                        d,
                        b'"' | b'\'' | b'/' | b'(' | b')' | b'{' | b'}' | b'[' | b']' | b',' | b':' | b'_' | b'$' | b'-'
                    )
                {
                    break;
                }
                j += text[j..].chars().next().map_or(1, char::len_utf8);
            }
            push(&mut job, &text[i..j], p.text);
            i = j;
        }
    }
    job
}

#[derive(Default)]
struct BsonHighlighter;

impl egui::cache::ComputerMut<(&str, bool, &egui::FontId), egui::text::LayoutJob> for BsonHighlighter {
    fn compute(&mut self, (text, dark, font): (&str, bool, &egui::FontId)) -> egui::text::LayoutJob {
        highlight_bson(text, dark, font.clone())
    }
}

type BsonHighlightCache = egui::cache::FrameCache<egui::text::LayoutJob, BsonHighlighter>;

/// Memoized [`highlight_bson`] in the monospace font of `style`.
pub fn bson_job(ctx: &egui::Context, style: &egui::Style, text: &str) -> egui::text::LayoutJob {
    let font = egui::TextStyle::Monospace.resolve(style);
    let dark = style.visuals.dark_mode;
    ctx.memory_mut(|m| m.caches.cache::<BsonHighlightCache>().get((text, dark, &font)).clone())
}

/// Toolbar button: big coloured icon above its label, like Studio 3T's toolbar.
pub fn tool_button(ui: &mut Ui, icon: &str, label: &str, enabled: bool, icon_color: Color32) -> egui::Response {
    let mut job = egui::text::LayoutJob {
        halign: egui::Align::Center,
        ..Default::default()
    };
    let (text_color, icon_color) = if enabled {
        (ui.visuals().text_color(), icon_color)
    } else {
        (ui.visuals().weak_text_color(), ui.visuals().weak_text_color())
    };
    let fmt = |size: f32, color: Color32| egui::TextFormat {
        font_id: egui::FontId::proportional(size),
        color,
        ..Default::default()
    };
    job.append(icon, 0.0, fmt(26.0, icon_color));
    job.append(&format!("\n{label}"), 0.0, fmt(12.5, text_color));
    let btn = egui::Button::new(job).frame(false).min_size(egui::vec2(70.0, 54.0));
    ui.add_enabled(enabled, btn)
}

/// Icon colours of the main toolbar (dark theme first, light second).
pub fn accent(ui: &Ui, dark: (u8, u8, u8), light: (u8, u8, u8)) -> Color32 {
    let (r, g, b) = if ui.visuals().dark_mode { dark } else { light };
    Color32::from_rgb(r, g, b)
}

/// Small framed icon button with a tooltip, for result action bars.
pub fn icon_button(ui: &mut Ui, icon: &str, tip: &str, enabled: bool, color: Option<Color32>) -> egui::Response {
    let mut text = RichText::new(icon).size(16.0);
    if let Some(c) = color.filter(|_| enabled) {
        text = text.color(c);
    }
    ui.add_enabled(enabled, egui::Button::new(text).min_size(egui::vec2(26.0, 24.0)))
        .on_hover_text(tip)
        .on_disabled_hover_text(tip)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn color_of(job: &egui::text::LayoutJob, token: &str) -> Color32 {
        let start = job.text.find(token).expect("token in text");
        job.sections
            .iter()
            .find(|s| s.byte_range.start.0 <= start && start < s.byte_range.end.0)
            .map(|s| s.format.color)
            .unwrap()
    }

    #[test]
    fn bson_tokens_get_their_colours() {
        let text = "/* 1 */\n{\n  \"_id\": ObjectId(\"55f14312c7447c3da7051b26\"),\n  \"name\": \"Café\",\n  n: NumberLong(5),\n  \"d\": ISODate(\"2020-01-01T00:00:00Z\"),\n  \"ok\": true,\n  \"x\": -1.5e3\n}";
        let job = highlight_bson(text, true, egui::FontId::monospace(12.0));
        assert_eq!(job.text, text);
        let p = Palette::new(true);
        assert_eq!(color_of(&job, "\"_id\""), p.key);
        assert_eq!(color_of(&job, "n:"), p.key);
        assert_eq!(color_of(&job, "\"55f1"), p.oid);
        assert_eq!(color_of(&job, "ObjectId"), p.oid);
        assert_eq!(color_of(&job, "\"Café\""), p.string);
        assert_eq!(color_of(&job, "5)"), p.number);
        assert_eq!(color_of(&job, "\"2020"), p.date);
        assert_eq!(color_of(&job, "true"), p.literal);
        assert_eq!(color_of(&job, "-1.5e3"), p.number);
        assert_eq!(color_of(&job, "/* 1 */"), p.comment);
    }
}
