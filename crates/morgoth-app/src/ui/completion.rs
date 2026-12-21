//! Autocomplete for the mongosh script editor.
//!
//! [`suggest`] is a pure function from "text before the cursor" to a list of
//! candidates; [`Completer`] wires it to an egui `TextEdit` with a popup that
//! is driven by the keyboard (↑/↓, Tab/Enter, Esc) or the mouse.

use egui::text::{CCursor, CCursorRange};
use egui::{Id, Key, Modifiers, Ui};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Collection,
    Method,
    Operator,
    Global,
    Keyword,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Collection => "collection",
            Kind::Method => "method",
            Kind::Operator => "operator",
            Kind::Global => "global",
            Kind::Keyword => "keyword",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Shown in the popup and used for matching.
    pub label: String,
    /// Inserted in place of the word being typed.
    pub insert: String,
    /// Where the cursor ends, in chars from the start of `insert`.
    pub cursor: usize,
    pub kind: Kind,
}

impl Item {
    fn plain(label: &str, kind: Kind) -> Self {
        Self {
            label: label.into(),
            insert: label.into(),
            cursor: label.chars().count(),
            kind,
        }
    }

    /// A method: inserts `name()` with the cursor between the parentheses.
    fn method(name: &str) -> Self {
        Self {
            label: format!("{name}()"),
            insert: format!("{name}()"),
            cursor: name.chars().count() + 1,
            kind: Kind::Method,
        }
    }
}

const DB_METHODS: &[&str] = &[
    "getCollection",
    "getCollectionNames",
    "getCollectionInfos",
    "createCollection",
    "createView",
    "dropDatabase",
    "stats",
    "getName",
    "getSiblingDB",
    "runCommand",
    "adminCommand",
    "aggregate",
    "currentOp",
    "killOp",
    "serverStatus",
    "hostInfo",
    "version",
    "getUsers",
    "createUser",
    "dropUser",
    "getRoles",
    "getProfilingStatus",
    "setProfilingLevel",
    "fsyncLock",
    "fsyncUnlock",
];

const COLL_METHODS: &[&str] = &[
    "find",
    "findOne",
    "insertOne",
    "insertMany",
    "updateOne",
    "updateMany",
    "replaceOne",
    "deleteOne",
    "deleteMany",
    "aggregate",
    "countDocuments",
    "estimatedDocumentCount",
    "distinct",
    "findOneAndUpdate",
    "findOneAndReplace",
    "findOneAndDelete",
    "bulkWrite",
    "createIndex",
    "createIndexes",
    "getIndexes",
    "dropIndex",
    "dropIndexes",
    "drop",
    "renameCollection",
    "stats",
    "watch",
    "explain",
];

const CURSOR_METHODS: &[&str] = &[
    "sort",
    "limit",
    "skip",
    "projection",
    "toArray",
    "count",
    "pretty",
    "forEach",
    "map",
    "hasNext",
    "next",
    "itcount",
    "size",
    "batchSize",
    "hint",
    "collation",
    "comment",
    "maxTimeMS",
    "explain",
    "allowDiskUse",
];

const RS_METHODS: &[&str] = &[
    "status",
    "conf",
    "config",
    "initiate",
    "add",
    "remove",
    "stepDown",
    "printReplicationInfo",
    "printSecondaryReplicationInfo",
];

const SH_METHODS: &[&str] = &[
    "status",
    "addShard",
    "enableSharding",
    "shardCollection",
    "balancerStart",
    "balancerStop",
    "getBalancerState",
];

const GLOBALS: &[&str] = &[
    "db",
    "rs",
    "sh",
    "use",
    "show",
    "ObjectId",
    "ISODate",
    "Date",
    "NumberInt",
    "NumberLong",
    "NumberDecimal",
    "UUID",
    "Timestamp",
    "BinData",
    "MinKey",
    "MaxKey",
    "print",
    "printjson",
    "JSON",
    "Math",
    "sleep",
    "load",
    "EJSON",
];

const KEYWORDS: &[&str] = &[
    "const", "let", "var", "function", "return", "if", "else", "for", "while", "true", "false", "null", "new", "await", "async", "typeof",
];

const SHOW_ARGS: &[&str] = &["dbs", "databases", "collections", "tables", "users", "roles", "profile", "log"];

const OPERATORS: &[&str] = &[
    // Query
    "$eq",
    "$ne",
    "$gt",
    "$gte",
    "$lt",
    "$lte",
    "$in",
    "$nin",
    "$and",
    "$or",
    "$nor",
    "$not",
    "$exists",
    "$type",
    "$regex",
    "$options",
    "$expr",
    "$elemMatch",
    "$size",
    "$all",
    "$text",
    "$search",
    "$near",
    "$geoWithin",
    "$mod",
    "$where",
    // Update
    "$set",
    "$unset",
    "$inc",
    "$mul",
    "$rename",
    "$min",
    "$max",
    "$push",
    "$pull",
    "$pullAll",
    "$addToSet",
    "$pop",
    "$each",
    "$position",
    "$slice",
    "$sort",
    "$currentDate",
    "$setOnInsert",
    // Aggregation stages
    "$match",
    "$project",
    "$group",
    "$limit",
    "$skip",
    "$unwind",
    "$lookup",
    "$addFields",
    "$count",
    "$facet",
    "$bucket",
    "$replaceRoot",
    "$replaceWith",
    "$sample",
    "$out",
    "$merge",
    "$sortByCount",
    "$unionWith",
    "$graphLookup",
    "$densify",
    "$fill",
    "$setWindowFields",
    // Aggregation expressions
    "$sum",
    "$avg",
    "$first",
    "$last",
    "$push",
    "$concat",
    "$substr",
    "$toLower",
    "$toUpper",
    "$dateToString",
    "$cond",
    "$ifNull",
    "$switch",
    "$arrayElemAt",
    "$filter",
    "$map",
    "$reduce",
    "$toString",
    "$toInt",
    "$toObjectId",
    "$year",
    "$month",
    "$dayOfMonth",
];

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn is_js_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_alphabetic() || c == '_' || c == '$') && chars.all(is_ident)
}

/// True when the cursor sits inside a string literal or a `//` comment on
/// its line, where completing identifiers would only get in the way.
fn in_string_or_comment(line: &str) -> bool {
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == '\\' {
                    chars.next();
                } else if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' | '`' => quote = Some(c),
                '/' if chars.peek() == Some(&'/') => return true,
                _ => {}
            },
        }
    }
    quote.is_some()
}

/// Result of [`suggest`]: the word being completed starts `word_len` chars
/// before the cursor.
#[derive(Debug, Default)]
pub struct Suggestions {
    pub word_len: usize,
    pub items: Vec<Item>,
}

/// Compute completions for the text before the cursor.
///
/// With `explicit` (Ctrl+Space) candidates are listed even when no word has
/// been typed yet.
pub fn suggest(before: &str, collections: &[String], explicit: bool) -> Suggestions {
    let line = before.rsplit('\n').next().unwrap_or(before);
    if in_string_or_comment(line) {
        return Suggestions::default();
    }
    let word_start = line
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_ident(*c))
        .last()
        .map(|(i, _)| i)
        .unwrap_or(line.len());
    let word = &line[word_start..];
    let head = &line[..word_start];
    let word_len = word.chars().count();

    let mut pool: Vec<Item> = Vec::new();
    let mut after_dot = false;
    if let Some(recv) = head.strip_suffix('.') {
        after_dot = true;
        let recv = recv.trim_end();
        if recv.ends_with(')') || recv.ends_with(']') {
            // db.x.find(...).  — cursor / result methods.
            pool.extend(CURSOR_METHODS.iter().map(|m| Item::method(m)));
        } else {
            let chain_start = recv
                .char_indices()
                .rev()
                .take_while(|(_, c)| is_ident(*c) || *c == '.')
                .last()
                .map(|(i, _)| i)
                .unwrap_or(recv.len());
            let parts: Vec<&str> = recv[chain_start..].split('.').collect();
            match parts.as_slice() {
                ["db"] => {
                    for c in collections {
                        if is_js_identifier(c) {
                            pool.push(Item::plain(c, Kind::Collection));
                        } else {
                            let insert = format!("getCollection({})", serde_json::to_string(c).unwrap_or_default());
                            pool.push(Item {
                                label: c.clone(),
                                cursor: insert.chars().count(),
                                insert,
                                kind: Kind::Collection,
                            });
                        }
                    }
                    pool.extend(DB_METHODS.iter().map(|m| Item::method(m)));
                }
                ["db", _] => pool.extend(COLL_METHODS.iter().map(|m| Item::method(m))),
                ["rs"] => pool.extend(RS_METHODS.iter().map(|m| Item::method(m))),
                ["sh"] => pool.extend(SH_METHODS.iter().map(|m| Item::method(m))),
                _ => return Suggestions::default(),
            }
        }
    } else if word.starts_with('$') {
        let mut seen = std::collections::HashSet::new();
        pool.extend(OPERATORS.iter().filter(|o| seen.insert(**o)).map(|o| Item::plain(o, Kind::Operator)));
    } else if head.trim_start() == "show " {
        pool.extend(SHOW_ARGS.iter().map(|a| Item::plain(a, Kind::Keyword)));
    } else {
        // A number, or a word right after an identifier char we didn't take (e.g. "1abc").
        if word.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return Suggestions::default();
        }
        if word.is_empty() && !explicit {
            return Suggestions::default();
        }
        pool.extend(GLOBALS.iter().map(|g| Item::plain(g, Kind::Global)));
        pool.extend(KEYWORDS.iter().map(|k| Item::plain(k, Kind::Keyword)));
    }

    if word.is_empty() && !after_dot && !explicit {
        return Suggestions::default();
    }

    let lw = word.to_lowercase();
    let mut prefix: Vec<Item> = Vec::new();
    let mut contains: Vec<Item> = Vec::new();
    for it in pool {
        let ll = it.label.to_lowercase();
        if ll.starts_with(&lw) {
            prefix.push(it);
        } else if !lw.is_empty() && ll.contains(&lw) {
            contains.push(it);
        }
    }
    prefix.extend(contains);
    // Nothing to offer when the only candidate is exactly what's typed.
    if prefix.len() == 1 && prefix[0].insert == word {
        prefix.clear();
    }
    Suggestions { word_len, items: prefix }
}

/// Popup state attached to one text editor.
#[derive(Default)]
pub struct Completer {
    items: Vec<Item>,
    selected: usize,
    /// Char index where the word being completed starts.
    start: usize,
    /// Set when the selection moved by keyboard, to scroll it into view.
    scroll_selected: bool,
    last_cursor: Option<usize>,
    popup_rect: Option<egui::Rect>,
}

impl Completer {
    pub fn is_open(&self) -> bool {
        !self.items.is_empty()
    }

    pub fn close(&mut self) {
        self.items.clear();
        self.selected = 0;
        self.popup_rect = None;
    }

    /// Handle navigation keys. Must run *before* the editor is drawn so the
    /// keys are consumed and never reach the `TextEdit`. Returns the item to
    /// accept, if any.
    fn handle_keys(&mut self, ui: &Ui, editor_id: Id) -> Option<usize> {
        if !self.is_open() || !ui.memory(|m| m.has_focus(editor_id)) {
            return None;
        }
        let n = self.items.len();
        ui.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::Escape) {
                self.close();
                return None;
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                self.selected = (self.selected + 1) % n;
                self.scroll_selected = true;
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                self.selected = (self.selected + n - 1) % n;
                self.scroll_selected = true;
            }
            if i.consume_key(Modifiers::NONE, Key::Tab) || i.consume_key(Modifiers::NONE, Key::Enter) {
                return Some(self.selected);
            }
            None
        })
    }

    /// Replace the typed word with item `idx` and move the cursor.
    fn accept(&mut self, ui: &Ui, editor_id: Id, text: &mut String, cursor: usize, idx: usize) {
        let Some(item) = self.items.get(idx).cloned() else { return };
        let byte = |ci: usize| text.char_indices().nth(ci).map(|(b, _)| b).unwrap_or(text.len());
        let (a, b) = (byte(self.start), byte(cursor));
        text.replace_range(a..b, &item.insert);
        let new_cursor = self.start + item.cursor;
        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), editor_id) {
            state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(new_cursor))));
            state.store(ui.ctx(), editor_id);
        }
        ui.memory_mut(|m| m.request_focus(editor_id));
        self.close();
    }

    /// Draw `text` with `editor` and the popup on top of it.
    ///
    /// `editor` must build the `TextEdit` with id `editor_id`.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        editor_id: Id,
        text: &mut String,
        collections: &[String],
        editor: impl FnOnce(&mut Ui, &mut String) -> egui::text_edit::TextEditOutput,
    ) {
        let explicit = ui.memory(|m| m.has_focus(editor_id)) && ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Space));
        let accept = self.handle_keys(ui, editor_id);
        // Accepting with the cursor from last frame: it hasn't moved since
        // the navigation keys were consumed.
        if let Some(idx) = accept
            && let Some(cur) = egui::TextEdit::load_state(ui.ctx(), editor_id).and_then(|s| s.cursor.char_range())
        {
            self.accept(ui, editor_id, text, cur.primary.index.0, idx);
        }

        let out = editor(ui, text);
        let changed = out.response.changed();
        let cursor = out.cursor_range.filter(|r| r.primary == r.secondary).map(|r| r.primary.index.0);

        let Some(cursor) = cursor else {
            self.close();
            return;
        };
        if !out.response.has_focus() {
            // Clicking a popup entry momentarily takes focus; keep it open
            // until the click is handled below.
            let over_popup = self.popup_rect.zip(ui.input(|i| i.pointer.hover_pos())).is_some_and(|(r, p)| r.contains(p));
            if !over_popup {
                self.close();
            }
        }
        if changed || explicit {
            let before: String = text.chars().take(cursor).collect();
            let s = suggest(&before, collections, explicit);
            self.start = cursor.saturating_sub(s.word_len);
            if s.items != self.items {
                self.selected = 0;
            }
            self.items = s.items;
        } else if self.last_cursor != Some(cursor) {
            // Moved with the mouse or arrow keys: the word no longer applies.
            self.close();
        }
        self.last_cursor = Some(cursor);
        if !self.is_open() {
            return;
        }

        let rect = out.galley.pos_from_cursor(CCursor::new(cursor)).translate(out.galley_pos.to_vec2());
        let mut clicked = None;
        let area = egui::Area::new(editor_id.with("completion"))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.left_bottom() + egui::vec2(0.0, 2.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        ui.set_min_width(220.0);
                        for (i, it) in self.items.iter().enumerate() {
                            let r = ui
                                .horizontal(|ui| {
                                    let r = ui.selectable_label(i == self.selected, egui::RichText::new(&it.label).monospace());
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        ui.label(egui::RichText::new(it.kind.label()).small().weak());
                                    });
                                    r
                                })
                                .inner;
                            if i == self.selected && self.scroll_selected {
                                r.scroll_to_me(None);
                            }
                            if r.clicked() {
                                clicked = Some(i);
                            }
                        }
                    });
                });
            });
        self.popup_rect = Some(area.response.rect);
        self.scroll_selected = false;
        if let Some(i) = clicked {
            self.accept(ui, editor_id, text, cursor, i);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(before: &str) -> Vec<String> {
        let colls = vec!["users".to_string(), "log".to_string(), "my-coll".to_string()];
        suggest(before, &colls, false).items.into_iter().map(|i| i.label).collect()
    }

    #[test]
    fn collections_after_db() {
        let l = labels("db.");
        assert!(l.contains(&"users".to_string()));
        assert!(l.contains(&"getCollectionNames()".to_string()));
        assert_eq!(labels("db.us")[0], "users");
    }

    #[test]
    fn odd_collection_names_use_get_collection() {
        let s = suggest("db.my", &["my-coll".to_string()], false);
        assert_eq!(s.items[0].insert, "getCollection(\"my-coll\")");
        assert_eq!(s.word_len, 2);
    }

    #[test]
    fn collection_methods() {
        let l = labels("db.users.fi");
        assert_eq!(l[0], "find()");
        assert!(l.contains(&"findOne()".to_string()));
    }

    #[test]
    fn cursor_methods() {
        let l = labels("db.users.find({ a: 1 }).so");
        assert_eq!(l, vec!["sort()".to_string()]);
    }

    #[test]
    fn operators() {
        let l = labels("db.users.find({ age: { $g");
        assert_eq!(&l[..2], &["$gt".to_string(), "$gte".to_string()]);
        assert!(l.contains(&"$group".to_string()));
        assert!(l.iter().all(|o| o.starts_with("$g")));
    }

    #[test]
    fn nothing_inside_strings_or_comments() {
        assert!(labels("db.users.find({ name: \"db.").is_empty());
        assert!(labels("// db.").is_empty());
    }

    #[test]
    fn globals_need_a_word() {
        assert!(labels("").is_empty());
        assert!(labels("x = ").is_empty());
        assert!(labels("Obj").contains(&"ObjectId".to_string()));
        assert!(labels("12").is_empty());
    }

    #[test]
    fn show_args() {
        assert!(labels("show d").contains(&"dbs".to_string()));
    }
}
