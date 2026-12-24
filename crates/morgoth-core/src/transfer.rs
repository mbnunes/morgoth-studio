//! Export a collection to JSON / CSV files and import such files back.

use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use bson::{Bson, Document, oid::ObjectId};
use futures_util::TryStreamExt;
use mongodb::Client;
use serde::{Deserialize, Serialize};

use crate::ejson;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ExportFormat {
    /// A JSON array of pretty-printed relaxed Extended JSON documents.
    #[default]
    JsonArray,
    /// One compact relaxed Extended JSON document per line (mongoexport style).
    JsonLines,
    /// Comma-separated values; nested documents become dotted columns.
    Csv,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::JsonArray => "json",
            Self::JsonLines => "jsonl",
            Self::Csv => "csv",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::JsonArray => "JSON (array)",
            Self::JsonLines => "JSON (one document per line)",
            Self::Csv => "CSV",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ImportFormat {
    /// JSON array, one document per line, or a single document.
    #[default]
    Json,
    Csv,
}

impl ImportFormat {
    pub fn from_path(path: &str) -> Self {
        if path.to_ascii_lowercase().ends_with(".csv") { Self::Csv } else { Self::Json }
    }
}

#[derive(Debug, Clone)]
pub struct ExportSpec {
    pub filter: Document,
    pub projection: Option<Document>,
    pub sort: Option<Document>,
    pub format: ExportFormat,
    pub path: String,
}

/// Expand a leading `~` to the home directory.
pub fn expand_path(path: &str) -> PathBuf {
    let path = path.trim();
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\"))
        && let Some(home) = home_dir()
    {
        return home.join(rest);
    }
    if path == "~"
        && let Some(home) = home_dir()
    {
        return home;
    }
    PathBuf::from(path)
}

pub fn home_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf())
}

/// Export the documents matching `spec` and return how many were written.
pub async fn export_collection(client: &Client, db: &str, coll: &str, spec: &ExportSpec) -> Result<u64> {
    let path = expand_path(&spec.path);
    if spec.path.trim().is_empty() {
        bail!("choose a file to export to");
    }
    let c = client.database(db).collection::<Document>(coll);
    let mut action = c.find(spec.filter.clone());
    if let Some(p) = spec.projection.as_ref().filter(|p| !p.is_empty()) {
        action = action.projection(p.clone());
    }
    if let Some(s) = spec.sort.as_ref().filter(|s| !s.is_empty()) {
        action = action.sort(s.clone());
    }
    let mut cursor = action.await?;
    let file = std::fs::File::create(&path).with_context(|| format!("cannot create {}", path.display()))?;
    let mut out = BufWriter::new(file);
    let mut n = 0u64;
    match spec.format {
        ExportFormat::JsonArray => {
            out.write_all(b"[")?;
            while let Some(d) = cursor.try_next().await? {
                out.write_all(if n == 0 { b"\n" } else { b",\n" })?;
                out.write_all(ejson::to_relaxed_json(&d, true).as_bytes())?;
                n += 1;
            }
            out.write_all(b"\n]\n")?;
        }
        ExportFormat::JsonLines => {
            while let Some(d) = cursor.try_next().await? {
                out.write_all(ejson::to_relaxed_json(&d, false).as_bytes())?;
                out.write_all(b"\n")?;
                n += 1;
            }
        }
        ExportFormat::Csv => {
            // Columns are only known once every document has been seen.
            let docs: Vec<Document> = cursor.try_collect().await?;
            write_csv(&mut out, &docs)?;
            n = docs.len() as u64;
        }
    }
    out.flush()?;
    Ok(n)
}

/// Import a file into a collection and return how many documents were inserted.
pub async fn import_file(client: &Client, db: &str, coll: &str, path: &str, format: ImportFormat) -> Result<u64> {
    if coll.trim().is_empty() {
        bail!("enter the target collection");
    }
    let p = expand_path(path);
    let text = std::fs::read_to_string(&p).with_context(|| format!("cannot read {}", p.display()))?;
    let docs = match format {
        ImportFormat::Json => parse_json_docs(&text)?,
        ImportFormat::Csv => parse_csv_docs(&text)?,
    };
    if docs.is_empty() {
        bail!("the file has no documents");
    }
    let total = docs.len() as u64;
    let c = client.database(db).collection::<Document>(coll);
    let mut it = docs.into_iter().peekable();
    while it.peek().is_some() {
        let batch: Vec<Document> = it.by_ref().take(1000).collect();
        c.insert_many(batch).await?;
    }
    Ok(total)
}

// ---------------------------------------------------------------------------
// JSON
// ---------------------------------------------------------------------------

/// Documents from a JSON array, JSON lines, or a single (pretty) document.
/// Extended JSON and mongo shell syntax are both accepted.
pub fn parse_json_docs(text: &str) -> Result<Vec<Document>> {
    let t = text.trim_start_matches('\u{feff}').trim();
    if t.is_empty() {
        return Ok(Vec::new());
    }
    if t.starts_with('[') {
        return ejson::parse_pipeline(t).map_err(|e| anyhow::anyhow!("{e}"));
    }
    let mut docs = Vec::new();
    for (i, line) in t.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match ejson::parse_document(line) {
            Ok(d) => docs.push(d),
            Err(e) => {
                // Not one document per line: maybe a single pretty document.
                return match ejson::parse_document(t) {
                    Ok(d) => Ok(vec![d]),
                    Err(_) => bail!("line {}: {e}", i + 1),
                };
            }
        }
    }
    Ok(docs)
}

// ---------------------------------------------------------------------------
// CSV
// ---------------------------------------------------------------------------

fn flatten_into(prefix: &str, d: &Document, out: &mut Vec<(String, Bson)>) {
    for (k, v) in d {
        let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
        match v {
            Bson::Document(sub) if !sub.is_empty() => flatten_into(&key, sub, out),
            other => out.push((key, other.clone())),
        }
    }
}

fn csv_cell(v: &Bson) -> String {
    match v {
        Bson::String(s) => s.clone(),
        Bson::ObjectId(o) => o.to_hex(),
        Bson::DateTime(d) => d.try_to_rfc3339_string().unwrap_or_else(|_| d.timestamp_millis().to_string()),
        Bson::Int32(i) => i.to_string(),
        Bson::Int64(i) => i.to_string(),
        Bson::Double(f) => f.to_string(),
        Bson::Decimal128(d) => d.to_string(),
        Bson::Boolean(b) => b.to_string(),
        Bson::Null | Bson::Undefined => String::new(),
        Bson::Array(_) | Bson::Document(_) => v.clone().into_relaxed_extjson().to_string(),
        other => ejson::format_inline(other),
    }
}

fn csv_quote(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) || s.starts_with(' ') || s.ends_with(' ') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

pub fn write_csv(out: &mut impl Write, docs: &[Document]) -> Result<()> {
    let rows: Vec<Vec<(String, Bson)>> = docs
        .iter()
        .map(|d| {
            let mut r = Vec::new();
            flatten_into("", d, &mut r);
            r
        })
        .collect();
    let mut cols: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for r in &rows {
        for (k, _) in r {
            if seen.insert(k.clone()) {
                cols.push(k.clone());
            }
        }
    }
    writeln!(out, "{}", cols.iter().map(|c| csv_quote(c)).collect::<Vec<_>>().join(","))?;
    for r in &rows {
        let map: std::collections::HashMap<&str, &Bson> = r.iter().map(|(k, v)| (k.as_str(), v)).collect();
        let line: Vec<String> = cols
            .iter()
            .map(|c| map.get(c.as_str()).map(|v| csv_quote(&csv_cell(v))).unwrap_or_default())
            .collect();
        writeln!(out, "{}", line.join(","))?;
    }
    Ok(())
}

/// RFC 4180 parser (quoted fields, doubled quotes, newlines inside quotes).
pub fn parse_csv(text: &str, delim: char) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    quoted = false;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' && field.is_empty() {
            quoted = true;
        } else if c == delim {
            row.push(std::mem::take(&mut field));
        } else if c == '\n' || c == '\r' {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            row.push(std::mem::take(&mut field));
            if !(row.len() == 1 && row[0].is_empty()) {
                rows.push(std::mem::take(&mut row));
            }
            row.clear();
        } else {
            field.push(c);
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// Value of a CSV cell, inferring the most likely BSON type.
fn infer(col: &str, s: &str) -> Option<Bson> {
    if s.is_empty() {
        return None;
    }
    if col == "_id"
        && s.len() == 24
        && let Ok(o) = ObjectId::parse_str(s)
    {
        return Some(Bson::ObjectId(o));
    }
    match s {
        "true" => return Some(Bson::Boolean(true)),
        "false" => return Some(Bson::Boolean(false)),
        "null" => return Some(Bson::Null),
        _ => {}
    }
    // Keep leading zeros ("007", zip codes) as text.
    let leading_zero = s.len() > 1 && (s.starts_with('0') && !s.starts_with("0.") || s.starts_with("-0") && !s.starts_with("-0."));
    if !leading_zero {
        if let Ok(i) = s.parse::<i32>() {
            return Some(Bson::Int32(i));
        }
        if let Ok(i) = s.parse::<i64>() {
            return Some(Bson::Int64(i));
        }
        if s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E'))
            && let Ok(f) = s.parse::<f64>()
        {
            return Some(Bson::Double(f));
        }
    }
    if s.len() >= 20
        && s.as_bytes().get(10) == Some(&b'T')
        && let Ok(d) = chrono::DateTime::parse_from_rfc3339(s)
    {
        return Some(Bson::DateTime(bson::DateTime::from_millis(d.timestamp_millis())));
    }
    if ((s.starts_with('[') && s.ends_with(']')) || (s.starts_with('{') && s.ends_with('}')))
        && let Ok(v) = ejson::parse_value(s)
    {
        return Some(v);
    }
    Some(Bson::String(s.to_string()))
}

fn set_dotted(doc: &mut Document, path: &str, v: Bson) {
    match path.split_once('.') {
        Some((head, rest)) if !head.is_empty() && !rest.is_empty() => {
            if !matches!(doc.get(head), Some(Bson::Document(_))) {
                doc.insert(head, Document::new());
            }
            if let Some(Bson::Document(sub)) = doc.get_mut(head) {
                set_dotted(sub, rest, v);
            }
        }
        _ => {
            doc.insert(path, v);
        }
    }
}

pub fn parse_csv_docs(text: &str) -> Result<Vec<Document>> {
    let first = text.lines().next().unwrap_or("");
    let delim = if !first.contains(',') && first.contains(';') {
        ';'
    } else if !first.contains(',') && first.contains('\t') {
        '\t'
    } else {
        ','
    };
    let mut rows = parse_csv(text, delim).into_iter();
    let Some(header) = rows.next() else { return Ok(Vec::new()) };
    if header.iter().all(|h| h.trim().is_empty()) {
        bail!("the CSV file has no header row");
    }
    let header: Vec<String> = header.into_iter().map(|h| h.trim().to_string()).collect();
    let mut docs = Vec::new();
    for row in rows {
        let mut d = Document::new();
        for (col, cell) in header.iter().zip(row.iter()) {
            if col.is_empty() {
                continue;
            }
            if let Some(v) = infer(col, cell) {
                set_dotted(&mut d, col, v);
            }
        }
        if !d.is_empty() {
            docs.push(d);
        }
    }
    Ok(docs)
}

/// Default file name for exporting a collection in a format.
pub fn default_export_path(coll: &str, format: ExportFormat) -> String {
    let name = format!("{coll}.{}", format.extension());
    match home_dir() {
        Some(h) => h.join(name).display().to_string(),
        None => name,
    }
}

/// Replace the extension of `path` with the one of `format`.
pub fn with_extension(path: &str, format: ExportFormat) -> String {
    let p = Path::new(path);
    if p.file_name().is_none() {
        return path.to_string();
    }
    p.with_extension(format.extension()).display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bson::doc;

    #[test]
    fn csv_round_trip() {
        let oid = ObjectId::new();
        let docs = vec![
            doc! { "_id": oid, "name": "A, \"quoted\"", "n": 5, "addr": { "city": "X", "zip": "007" }, "tags": ["a", "b"] },
            doc! { "_id": 2, "name": "B\nline", "f": 1.5, "ok": true },
        ];
        let mut buf = Vec::new();
        write_csv(&mut buf, &docs).unwrap();
        let text = String::from_utf8(buf).unwrap();
        let back = parse_csv_docs(&text).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].get_object_id("_id").unwrap(), oid);
        assert_eq!(back[0].get_str("name").unwrap(), "A, \"quoted\"");
        assert_eq!(back[0].get_i32("n").unwrap(), 5);
        assert_eq!(back[0].get_document("addr").unwrap().get_str("zip").unwrap(), "007");
        assert_eq!(back[0].get_array("tags").unwrap().len(), 2);
        assert_eq!(back[1].get_str("name").unwrap(), "B\nline");
        assert_eq!(back[1].get_f64("f").unwrap(), 1.5);
        assert!(back[1].get_bool("ok").unwrap());
        assert!(!back[1].contains_key("n"));
    }

    #[test]
    fn json_forms() {
        assert_eq!(parse_json_docs(r#"[{"a":1},{"a":2}]"#).unwrap().len(), 2);
        assert_eq!(parse_json_docs("{\"a\":1}\n{\"a\":2}\n\n{\"a\":3}").unwrap().len(), 3);
        assert_eq!(
            parse_json_docs("{\n  \"a\": 1,\n  \"b\": {\"$oid\": \"55f14312c7447c3da7051b26\"}\n}")
                .unwrap()
                .len(),
            1
        );
        assert!(parse_json_docs("{\"a\":1}\nnot json").is_err());
    }

    #[test]
    fn semicolon_csv() {
        let d = parse_csv_docs("a;b\n1;x\n").unwrap();
        assert_eq!(d[0].get_i32("a").unwrap(), 1);
        assert_eq!(d[0].get_str("b").unwrap(), "x");
    }
}
