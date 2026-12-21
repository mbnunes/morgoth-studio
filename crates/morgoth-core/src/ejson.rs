//! Parsing and formatting of MongoDB documents.
//!
//! Input accepts strict/relaxed Extended JSON *and* the mongo shell dialect:
//! unquoted keys, single-quoted strings, trailing commas, comments, and helpers
//! such as `ObjectId("..")`, `ISODate("..")`, `new Date(..)`, `NumberLong(..)`,
//! `NumberInt(..)`, `NumberDecimal("..")`, `UUID("..")`, `BinData(t, "..")`,
//! `Timestamp(t, i)`, `MinKey`, `MaxKey`, `undefined` and `/regex/flags`.
//! The shell dialect is first translated into strict Extended JSON, which is
//! then handed to the `bson` crate.

use bson::{Bson, Document};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ParseError {
    #[error("syntax error at position {pos}: {msg}")]
    Syntax { pos: usize, msg: String },
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid Extended JSON: {0}")]
    ExtJson(String),
    #[error("expected a document, got {0}")]
    NotADocument(&'static str),
    #[error("expected an array of documents")]
    NotAPipeline,
}

/// Parse a single document. Empty input yields an empty document.
pub fn parse_document(input: &str) -> Result<Document, ParseError> {
    if input.trim().is_empty() {
        return Ok(Document::new());
    }
    match parse_value(input)? {
        Bson::Document(d) => Ok(d),
        other => Err(ParseError::NotADocument(type_name(&other))),
    }
}

/// Parse an aggregation pipeline (array of documents). A single document is
/// accepted as a one-stage pipeline.
pub fn parse_pipeline(input: &str) -> Result<Vec<Document>, ParseError> {
    if input.trim().is_empty() {
        return Ok(Vec::new());
    }
    match parse_value(input)? {
        Bson::Array(items) => items
            .into_iter()
            .map(|b| match b {
                Bson::Document(d) => Ok(d),
                _ => Err(ParseError::NotAPipeline),
            })
            .collect(),
        Bson::Document(d) => Ok(vec![d]),
        _ => Err(ParseError::NotAPipeline),
    }
}

/// Parse any value written in shell / Extended JSON syntax.
pub fn parse_value(input: &str) -> Result<Bson, ParseError> {
    let json = shell_to_json(input)?;
    let value: serde_json::Value = serde_json::from_str(&json)?;
    Bson::try_from(value).map_err(|e| ParseError::ExtJson(e.to_string()))
}

// ---------------------------------------------------------------------------
// Shell dialect -> strict JSON translator
// ---------------------------------------------------------------------------

/// Translate mongo-shell style syntax into strict (Extended) JSON text.
pub fn shell_to_json(input: &str) -> Result<String, ParseError> {
    let mut t = Translator {
        src: input.as_bytes(),
        text: input,
        pos: 0,
        out: String::with_capacity(input.len() + 16),
    };
    t.skip_ws();
    t.value()?;
    t.skip_ws();
    if t.pos < t.src.len() {
        return Err(t.err("unexpected trailing characters"));
    }
    Ok(t.out)
}

struct Translator<'a> {
    src: &'a [u8],
    text: &'a str,
    pos: usize,
    out: String,
}

impl<'a> Translator<'a> {
    fn err(&self, msg: impl Into<String>) -> ParseError {
        ParseError::Syntax {
            pos: self.pos,
            msg: msg.into(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        loop {
            while let Some(c) = self.peek() {
                if c.is_ascii_whitespace() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if self.text[self.pos..].starts_with("//") {
                while let Some(c) = self.peek() {
                    self.pos += 1;
                    if c == b'\n' {
                        break;
                    }
                }
                continue;
            }
            if self.text[self.pos..].starts_with("/*") {
                match self.text[self.pos + 2..].find("*/") {
                    Some(end) => self.pos += end + 4,
                    None => self.pos = self.src.len(),
                }
                continue;
            }
            break;
        }
    }

    fn expect(&mut self, c: u8) -> Result<(), ParseError> {
        self.skip_ws();
        if self.peek() == Some(c) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.err(format!("expected '{}'", c as char)))
        }
    }

    fn value(&mut self) -> Result<(), ParseError> {
        self.skip_ws();
        match self.peek() {
            None => Err(self.err("unexpected end of input")),
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') | Some(b'\'') => {
                let s = self.string()?;
                self.push_json_string(&s);
                Ok(())
            }
            Some(b'/') => self.regex(),
            Some(c) if c == b'-' || c == b'+' || c == b'.' || c.is_ascii_digit() => self.number(),
            Some(c) if c.is_ascii_alphabetic() || c == b'_' || c == b'$' => self.identifier_value(),
            Some(c) => Err(self.err(format!("unexpected character '{}'", c as char))),
        }
    }

    fn object(&mut self) -> Result<(), ParseError> {
        self.pos += 1; // {
        self.out.push('{');
        let mut first = true;
        loop {
            self.skip_ws();
            match self.peek() {
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                None => return Err(self.err("unterminated object")),
                _ => {}
            }
            if !first {
                self.out.push(',');
            }
            first = false;
            // key
            let key = match self.peek() {
                Some(b'"') | Some(b'\'') => self.string()?,
                _ => self.bare_word()?,
            };
            if key.is_empty() {
                return Err(self.err("expected a key"));
            }
            self.push_json_string(&key);
            self.expect(b':')?;
            self.out.push(':');
            self.value()?;
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {}
                _ => return Err(self.err("expected ',' or '}'")),
            }
        }
        self.out.push('}');
        Ok(())
    }

    fn array(&mut self) -> Result<(), ParseError> {
        self.pos += 1; // [
        self.out.push('[');
        let mut first = true;
        loop {
            self.skip_ws();
            match self.peek() {
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                None => return Err(self.err("unterminated array")),
                _ => {}
            }
            if !first {
                self.out.push(',');
            }
            first = false;
            self.value()?;
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {}
                _ => return Err(self.err("expected ',' or ']'")),
            }
        }
        self.out.push(']');
        Ok(())
    }

    /// Bare word usable as a key: letters, digits, `_`, `$`, `.`, `-`.
    fn bare_word(&mut self) -> Result<String, ParseError> {
        let start = self.pos;
        while let Some(c) = self.peek() {
            if c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$' | b'.' | b'-') || c >= 0x80 {
                self.pos += 1;
            } else {
                break;
            }
        }
        Ok(self.text[start..self.pos].to_string())
    }

    fn ident(&mut self) -> String {
        let start = self.pos;
        while let Some(c) = self.peek() {
            if c.is_ascii_alphanumeric() || c == b'_' || c == b'$' {
                self.pos += 1;
            } else {
                break;
            }
        }
        self.text[start..self.pos].to_string()
    }

    fn string(&mut self) -> Result<String, ParseError> {
        let quote = self.peek().unwrap();
        self.pos += 1;
        let mut s = String::new();
        loop {
            let rest = &self.text[self.pos..];
            let mut chars = rest.chars();
            let Some(c) = chars.next() else {
                return Err(self.err("unterminated string"));
            };
            self.pos += c.len_utf8();
            if c as u32 == quote as u32 {
                break;
            }
            if c == '\\' {
                let Some(e) = self.text[self.pos..].chars().next() else {
                    return Err(self.err("unterminated escape"));
                };
                self.pos += e.len_utf8();
                match e {
                    'n' => s.push('\n'),
                    't' => s.push('\t'),
                    'r' => s.push('\r'),
                    'b' => s.push('\u{8}'),
                    'f' => s.push('\u{c}'),
                    '0' => s.push('\0'),
                    'u' => {
                        let hex = self.text.get(self.pos..self.pos + 4).ok_or_else(|| self.err("bad \\u escape"))?;
                        let code = u32::from_str_radix(hex, 16).map_err(|_| self.err("bad \\u escape"))?;
                        self.pos += 4;
                        // surrogate pairs
                        if (0xD800..0xDC00).contains(&code)
                            && self.text[self.pos..].starts_with("\\u")
                            && let Some(lo) = self.text.get(self.pos + 2..self.pos + 6).and_then(|h| u32::from_str_radix(h, 16).ok())
                            && (0xDC00..0xE000).contains(&lo)
                        {
                            self.pos += 6;
                            let c = 0x10000 + ((code - 0xD800) << 10) + (lo - 0xDC00);
                            s.push(char::from_u32(c).unwrap_or('\u{FFFD}'));
                            continue;
                        }
                        s.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                    }
                    other => s.push(other),
                }
            } else {
                s.push(c);
            }
        }
        Ok(s)
    }

    fn push_json_string(&mut self, s: &str) {
        self.out.push_str(&serde_json::to_string(s).unwrap());
    }

    fn number(&mut self) -> Result<(), ParseError> {
        let start = self.pos;
        if matches!(self.peek(), Some(b'-') | Some(b'+')) {
            self.pos += 1;
        }
        let rest = &self.text[self.pos..];
        for word in ["Infinity", "NaN"] {
            if rest.starts_with(word) {
                self.pos += word.len();
                let neg = self.src[start] == b'-';
                let v = match (word, neg) {
                    ("NaN", _) => "NaN",
                    (_, true) => "-Infinity",
                    _ => "Infinity",
                };
                self.out.push_str(&format!("{{\"$numberDouble\":\"{v}\"}}"));
                return Ok(());
            }
        }
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E' | b'-' | b'+' | b'x' | b'X') || c.is_ascii_hexdigit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        let mut lit = &self.text[start..self.pos];
        if let Some(stripped) = lit.strip_prefix('+') {
            lit = stripped;
        }
        let (neg, body) = match lit.strip_prefix('-') {
            Some(b) => (true, b),
            None => (false, lit),
        };
        if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
            let v = i64::from_str_radix(hex, 16).map_err(|_| self.err("bad hex number"))?;
            self.out.push_str(&(if neg { -v } else { v }).to_string());
            return Ok(());
        }
        // Normalise forms JSON does not accept: ".5", "5.", leading zeros.
        let mut norm = String::new();
        if neg {
            norm.push('-');
        }
        let body = if body.starts_with('.') { format!("0{body}") } else { body.to_string() };
        let body = body.replace(".e", ".0e").replace(".E", ".0E");
        let body = if body.ends_with('.') { format!("{body}0") } else { body };
        norm.push_str(&body);
        if norm.parse::<f64>().is_err() {
            return Err(self.err(format!("invalid number '{lit}'")));
        }
        self.out.push_str(&norm);
        Ok(())
    }

    fn regex(&mut self) -> Result<(), ParseError> {
        self.pos += 1; // /
        let mut pattern = String::new();
        let mut in_class = false;
        loop {
            let Some(c) = self.text[self.pos..].chars().next() else {
                return Err(self.err("unterminated regex"));
            };
            self.pos += c.len_utf8();
            match c {
                '\\' => {
                    if let Some(n) = self.text[self.pos..].chars().next() {
                        self.pos += n.len_utf8();
                        // `\/` only exists to escape the delimiter.
                        if n != '/' {
                            pattern.push('\\');
                        }
                        pattern.push(n);
                    }
                }
                '[' => {
                    in_class = true;
                    pattern.push(c);
                }
                ']' => {
                    in_class = false;
                    pattern.push(c);
                }
                '/' if !in_class => break,
                _ => pattern.push(c),
            }
        }
        let mut flags: Vec<char> = self.ident().chars().collect();
        flags.sort_unstable();
        let flags: String = flags.into_iter().collect();
        self.out.push_str("{\"$regularExpression\":{\"pattern\":");
        self.push_json_string(&pattern);
        self.out.push_str(",\"options\":");
        self.push_json_string(&flags);
        self.out.push_str("}}");
        Ok(())
    }

    /// Parse comma separated call arguments as raw JSON fragments.
    fn call_args(&mut self) -> Result<Vec<String>, ParseError> {
        self.skip_ws();
        if self.peek() != Some(b'(') {
            return Ok(Vec::new());
        }
        self.pos += 1;
        let mut args = Vec::new();
        loop {
            self.skip_ws();
            if self.peek() == Some(b')') {
                self.pos += 1;
                break;
            }
            let saved = std::mem::take(&mut self.out);
            self.value()?;
            args.push(std::mem::replace(&mut self.out, saved));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b')') => {}
                _ => return Err(self.err("expected ',' or ')'")),
            }
        }
        Ok(args)
    }

    fn identifier_value(&mut self) -> Result<(), ParseError> {
        let start = self.pos;
        let mut name = self.ident();
        if name == "new" {
            self.skip_ws();
            name = self.ident();
        }
        let name_pos = start;
        let arg_str = |a: &String| -> Option<String> { serde_json::from_str::<serde_json::Value>(a).ok().and_then(|v| v.as_str().map(String::from)) };
        let arg_num = |a: &String| -> Option<String> {
            match serde_json::from_str::<serde_json::Value>(a).ok()? {
                serde_json::Value::Number(n) => Some(n.to_string()),
                serde_json::Value::String(s) => Some(s),
                _ => None,
            }
        };
        let fail = |_: &Self, msg: &str| ParseError::Syntax {
            pos: name_pos,
            msg: msg.to_string(),
        };
        match name.as_str() {
            "true" | "false" | "null" => self.out.push_str(&name),
            "undefined" => self.out.push_str("{\"$undefined\":true}"),
            "Infinity" => self.out.push_str("{\"$numberDouble\":\"Infinity\"}"),
            "NaN" => self.out.push_str("{\"$numberDouble\":\"NaN\"}"),
            "MinKey" => {
                self.call_args()?;
                self.out.push_str("{\"$minKey\":1}")
            }
            "MaxKey" => {
                self.call_args()?;
                self.out.push_str("{\"$maxKey\":1}")
            }
            "ObjectId" | "ObjectID" => {
                let args = self.call_args()?;
                let hex = match args.first() {
                    Some(a) => arg_str(a).ok_or_else(|| fail(self, "ObjectId expects a hex string"))?,
                    None => bson::oid::ObjectId::new().to_hex(),
                };
                if bson::oid::ObjectId::parse_str(&hex).is_err() {
                    return Err(fail(self, "invalid ObjectId hex string"));
                }
                self.out.push_str(&format!("{{\"$oid\":\"{hex}\"}}"));
            }
            "ISODate" | "Date" => {
                let args = self.call_args()?;
                match args.first() {
                    None => {
                        let now = chrono::Utc::now().timestamp_millis();
                        self.out.push_str(&format!("{{\"$date\":{{\"$numberLong\":\"{now}\"}}}}"));
                    }
                    Some(a) => {
                        if let Some(s) = arg_str(a) {
                            let ms = parse_date_string(&s).ok_or_else(|| fail(self, "invalid date string"))?;
                            self.out.push_str(&format!("{{\"$date\":{{\"$numberLong\":\"{ms}\"}}}}"));
                        } else if let Some(n) = arg_num(a) {
                            let ms = n.parse::<f64>().map_err(|_| fail(self, "invalid date"))? as i64;
                            self.out.push_str(&format!("{{\"$date\":{{\"$numberLong\":\"{ms}\"}}}}"));
                        } else {
                            return Err(fail(self, "invalid date argument"));
                        }
                    }
                }
            }
            "NumberLong" => {
                let args = self.call_args()?;
                let n = args.first().and_then(arg_num).unwrap_or_else(|| "0".into());
                n.parse::<i64>().map_err(|_| fail(self, "invalid NumberLong"))?;
                self.out.push_str(&format!("{{\"$numberLong\":\"{n}\"}}"));
            }
            "NumberInt" => {
                let args = self.call_args()?;
                let n = args.first().and_then(arg_num).unwrap_or_else(|| "0".into());
                n.parse::<i32>().map_err(|_| fail(self, "invalid NumberInt"))?;
                self.out.push_str(&format!("{{\"$numberInt\":\"{n}\"}}"));
            }
            "NumberDecimal" | "Decimal128" => {
                let args = self.call_args()?;
                let n = args.first().and_then(arg_num).unwrap_or_else(|| "0".into());
                self.out.push_str(&format!("{{\"$numberDecimal\":\"{n}\"}}"));
            }
            "UUID" => {
                let args = self.call_args()?;
                let s = match args.first() {
                    Some(a) => arg_str(a).ok_or_else(|| fail(self, "UUID expects a string"))?,
                    None => uuid::Uuid::new_v4().to_string(),
                };
                let u = uuid::Uuid::parse_str(&s).map_err(|_| fail(self, "invalid UUID"))?;
                let b64 = base64_encode(u.as_bytes());
                self.out.push_str(&format!("{{\"$binary\":{{\"base64\":\"{b64}\",\"subType\":\"04\"}}}}"));
            }
            "BinData" => {
                let args = self.call_args()?;
                if args.len() != 2 {
                    return Err(fail(self, "BinData expects (subtype, base64)"));
                }
                let st: u8 = arg_num(&args[0]).and_then(|n| n.parse().ok()).ok_or_else(|| fail(self, "invalid subtype"))?;
                let data = arg_str(&args[1]).ok_or_else(|| fail(self, "invalid base64"))?;
                self.out
                    .push_str(&format!("{{\"$binary\":{{\"base64\":\"{data}\",\"subType\":\"{st:02x}\"}}}}"));
            }
            "Timestamp" => {
                let args = self.call_args()?;
                let t = args.first().and_then(arg_num).unwrap_or_else(|| "0".into());
                let i = args.get(1).and_then(arg_num).unwrap_or_else(|| "0".into());
                self.out.push_str(&format!("{{\"$timestamp\":{{\"t\":{t},\"i\":{i}}}}}"));
            }
            "RegExp" => {
                let args = self.call_args()?;
                let p = args.first().and_then(arg_str).unwrap_or_default();
                let mut f: Vec<char> = args.get(1).and_then(arg_str).unwrap_or_default().chars().collect();
                f.sort_unstable();
                let f: String = f.into_iter().collect();
                self.out.push_str("{\"$regularExpression\":{\"pattern\":");
                self.push_json_string(&p);
                self.out.push_str(",\"options\":");
                self.push_json_string(&f);
                self.out.push_str("}}");
            }
            other => {
                self.pos = start;
                return Err(self.err(format!("unknown identifier '{other}'")));
            }
        }
        Ok(())
    }
}

fn parse_date_string(s: &str) -> Option<i64> {
    use chrono::{DateTime, NaiveDate, NaiveDateTime};
    if let Ok(d) = DateTime::parse_from_rfc3339(s) {
        return Some(d.timestamp_millis());
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(d) = NaiveDateTime::parse_from_str(s.trim_end_matches('Z'), fmt) {
            return Some(d.and_utc().timestamp_millis());
        }
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .ok()
        .map(|d| d.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp_millis())
}

pub fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

// ---------------------------------------------------------------------------
// Formatting
// ---------------------------------------------------------------------------

/// Human-readable BSON type name, as shown in the type column of the tree view.
pub fn type_name(b: &Bson) -> &'static str {
    match b {
        Bson::Double(_) => "Double",
        Bson::String(_) => "String",
        Bson::Array(_) => "Array",
        Bson::Document(_) => "Object",
        Bson::Boolean(_) => "Boolean",
        Bson::Null => "Null",
        Bson::RegularExpression(_) => "Regex",
        Bson::JavaScriptCode(_) => "JavaScript",
        Bson::JavaScriptCodeWithScope(_) => "JavaScript (scope)",
        Bson::Int32(_) => "Int32",
        Bson::Int64(_) => "Int64",
        Bson::Timestamp(_) => "Timestamp",
        Bson::Binary(b) if b.subtype == bson::spec::BinarySubtype::Uuid => "UUID",
        Bson::Binary(_) => "Binary",
        Bson::ObjectId(_) => "ObjectId",
        Bson::DateTime(_) => "Date",
        Bson::Symbol(_) => "Symbol",
        Bson::Decimal128(_) => "Decimal128",
        Bson::Undefined => "Undefined",
        Bson::MaxKey => "MaxKey",
        Bson::MinKey => "MinKey",
        Bson::DbPointer(_) => "DBPointer",
    }
}

/// Short one-line rendering of a scalar value (or a summary for containers).
pub fn format_scalar(b: &Bson) -> String {
    match b {
        Bson::Document(d) => format!("{{ {} fields }}", d.len()),
        Bson::Array(a) => format!("[ {} elements ]", a.len()),
        Bson::String(s) => s.clone(),
        other => format_inline(other),
    }
}

/// Compact single-line shell syntax.
pub fn format_inline(b: &Bson) -> String {
    let mut s = String::new();
    write_value(&mut s, b, None, 0);
    s
}

/// Pretty multi-line shell syntax, re-parseable by [`parse_value`].
pub fn format_pretty(b: &Bson) -> String {
    let mut s = String::new();
    write_value(&mut s, b, Some(2), 0);
    s
}

pub fn format_document(d: &Document) -> String {
    format_pretty(&Bson::Document(d.clone()))
}

fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}

fn key_str(k: &str) -> String {
    json_str(k)
}

fn write_value(out: &mut String, b: &Bson, indent: Option<usize>, level: usize) {
    let nl = |out: &mut String, lvl: usize| {
        if let Some(w) = indent {
            out.push('\n');
            out.push_str(&" ".repeat(w * lvl));
        }
    };
    match b {
        Bson::Document(d) => {
            if d.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (k, v)) in d.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                    if indent.is_none() {
                        out.push(' ');
                    }
                }
                nl(out, level + 1);
                out.push_str(&key_str(k));
                out.push_str(": ");
                write_value(out, v, indent, level + 1);
            }
            nl(out, level);
            out.push('}');
        }
        Bson::Array(a) => {
            if a.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, v) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                    if indent.is_none() {
                        out.push(' ');
                    }
                }
                nl(out, level + 1);
                write_value(out, v, indent, level + 1);
            }
            nl(out, level);
            out.push(']');
        }
        Bson::String(s) => out.push_str(&json_str(s)),
        Bson::Double(f) => {
            if f.is_nan() {
                out.push_str("NaN")
            } else if f.is_infinite() {
                out.push_str(if *f > 0.0 { "Infinity" } else { "-Infinity" })
            } else if f.fract() == 0.0 && f.abs() < 1e15 {
                out.push_str(&format!("{f:.1}"))
            } else {
                out.push_str(&f.to_string())
            }
        }
        Bson::Int32(i) => out.push_str(&i.to_string()),
        Bson::Int64(i) => out.push_str(&format!("NumberLong({i})")),
        Bson::Boolean(v) => out.push_str(if *v { "true" } else { "false" }),
        Bson::Null => out.push_str("null"),
        Bson::Undefined => out.push_str("undefined"),
        Bson::ObjectId(o) => out.push_str(&format!("ObjectId(\"{}\")", o.to_hex())),
        Bson::DateTime(d) => match d.try_to_rfc3339_string() {
            Ok(s) => out.push_str(&format!("ISODate(\"{s}\")")),
            Err(_) => out.push_str(&format!("new Date({})", d.timestamp_millis())),
        },
        Bson::Decimal128(d) => out.push_str(&format!("NumberDecimal(\"{d}\")")),
        Bson::Timestamp(t) => out.push_str(&format!("Timestamp({}, {})", t.time, t.increment)),
        Bson::RegularExpression(r) => {
            let mut p = String::new();
            let mut escaped = false;
            for c in r.pattern.as_str().chars() {
                if c == '/' && !escaped {
                    p.push('\\');
                }
                escaped = c == '\\' && !escaped;
                p.push(c);
            }
            out.push_str(&format!("/{}/{}", p, r.options.as_str()))
        }
        Bson::Binary(bin) => {
            if bin.subtype == bson::spec::BinarySubtype::Uuid && bin.bytes.len() == 16 {
                let u = uuid::Uuid::from_slice(&bin.bytes).unwrap();
                out.push_str(&format!("UUID(\"{u}\")"));
            } else {
                let st: u8 = bin.subtype.into();
                out.push_str(&format!("BinData({st}, \"{}\")", base64_encode(&bin.bytes)));
            }
        }
        Bson::MinKey => out.push_str("MinKey"),
        Bson::MaxKey => out.push_str("MaxKey"),
        other => {
            // Rare legacy types: fall back to canonical Extended JSON.
            out.push_str(&other.clone().into_canonical_extjson().to_string());
        }
    }
}

/// Relaxed Extended JSON (strict JSON) text, for export / copy.
pub fn to_relaxed_json(d: &Document, pretty: bool) -> String {
    let v = Bson::Document(d.clone()).into_relaxed_extjson();
    if pretty { serde_json::to_string_pretty(&v).unwrap() } else { v.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bson::doc;

    #[test]
    fn empty_is_empty_doc() {
        assert_eq!(parse_document("  ").unwrap(), Document::new());
    }

    #[test]
    fn shell_syntax() {
        let d = parse_document(
            r#"{ name: 'Ana', age: NumberInt(30), big: NumberLong("9007199254740993"),
                 _id: ObjectId("507f1f77bcf86cd799439011"), // comment
                 when: ISODate("2024-01-02T03:04:05Z"), re: /ab\/c/i, tags: ['a', "b",], n: -.5,
                 "q.x": {$gt: 1}, }"#,
        )
        .unwrap();
        assert_eq!(d.get_str("name").unwrap(), "Ana");
        assert_eq!(d.get_i32("age").unwrap(), 30);
        assert_eq!(d.get_i64("big").unwrap(), 9007199254740993);
        assert_eq!(d.get_object_id("_id").unwrap().to_hex(), "507f1f77bcf86cd799439011");
        assert_eq!(d.get_datetime("when").unwrap().timestamp_millis(), 1704164645000);
        assert_eq!(d.get_f64("n").unwrap(), -0.5);
        assert_eq!(d.get_document("q.x").unwrap(), &doc! {"$gt": 1});
        match d.get("re").unwrap() {
            Bson::RegularExpression(r) => {
                assert_eq!(r.pattern.as_str(), "ab/c");
                assert_eq!(r.options.as_str(), "i");
            }
            _ => panic!(),
        }
    }

    #[test]
    fn extended_json() {
        let d = parse_document(r#"{"a": {"$numberLong": "5"}, "d": {"$date": "2020-01-01T00:00:00Z"}}"#).unwrap();
        assert_eq!(d.get_i64("a").unwrap(), 5);
        assert!(d.get_datetime("d").is_ok());
    }

    #[test]
    fn roundtrip() {
        let original = doc! {
            "_id": bson::oid::ObjectId::new(),
            "s": "x\"y",
            "i": 1_i32,
            "l": 2_i64,
            "f": 1.5,
            "fi": 2.0,
            "b": true,
            "n": Bson::Null,
            "dt": bson::DateTime::from_millis(1_700_000_000_123),
            "arr": [1, "two", { "three": 3 }],
            "dec": "1.25".parse::<bson::Decimal128>().unwrap(),
            "uuid": bson::Binary { subtype: bson::spec::BinarySubtype::Uuid, bytes: uuid::Uuid::new_v4().as_bytes().to_vec() },
            "bin": bson::Binary { subtype: bson::spec::BinarySubtype::Generic, bytes: vec![1, 2, 3, 4, 5] },
            "ts": bson::Timestamp { time: 10, increment: 2 },
            "re": bson::Regex { pattern: "^a/b".try_into().unwrap(), options: "im".try_into().unwrap() },
        };
        let text = format_document(&original);
        let parsed = parse_document(&text).unwrap();
        assert_eq!(parsed, original, "text was:\n{text}");
        let inline = format_inline(&Bson::Document(original.clone()));
        assert_eq!(parse_document(&inline).unwrap(), original);
    }

    #[test]
    fn pipeline() {
        let p = parse_pipeline("[{$match: {a: 1}}, {$limit: 5}]").unwrap();
        assert_eq!(p.len(), 2);
        assert!(parse_pipeline("[1]").is_err());
    }

    #[test]
    fn errors() {
        assert!(parse_document("{a: }").is_err());
        assert!(parse_document("{a: foo}").is_err());
        assert!(parse_document("[1,2]").is_err());
        assert!(parse_document("{a: ObjectId('xyz')}").is_err());
    }

    #[test]
    fn b64() {
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(base64_encode(b"hi!"), "aGkh");
    }
}
