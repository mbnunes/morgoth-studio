//! Thin async layer over the official driver: connect, browse, query, CRUD.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use bson::{Bson, Document, doc};
use futures_util::TryStreamExt;
use mongodb::options::{ClientOptions, IndexOptions};
use mongodb::results::CollectionType;
use mongodb::{Client, IndexModel};
use serde::{Deserialize, Serialize};

use crate::connection::ConnectionProfile;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfo {
    pub version: String,
    pub latency_ms: u128,
    pub topology: String,
}

#[derive(Debug, Clone)]
pub struct DatabaseInfo {
    pub name: String,
    pub size_on_disk: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollectionKind {
    Collection,
    View,
    Timeseries,
}

#[derive(Debug, Clone)]
pub struct CollectionInfo {
    pub name: String,
    pub kind: CollectionKind,
}

#[derive(Debug, Clone)]
pub struct IndexInfo {
    pub name: String,
    pub keys: Document,
    pub unique: bool,
    pub sparse: bool,
    pub ttl_seconds: Option<u64>,
}

/// Parameters of a find query (the Studio-3T style query bar).
#[derive(Debug, Clone, Default)]
pub struct FindSpec {
    pub filter: Document,
    pub projection: Option<Document>,
    pub sort: Option<Document>,
    pub skip: u64,
    pub limit: i64,
}

#[derive(Debug, Clone)]
pub struct QueryResult {
    pub docs: Vec<Document>,
    /// Total count matching the filter (`None` when counting failed or was skipped).
    pub total: Option<u64>,
    pub elapsed: Duration,
}

/// Connect and verify the connection with a `ping`.
pub async fn connect(profile: &ConnectionProfile) -> Result<(Client, ServerInfo)> {
    profile.validate().map_err(|e| anyhow!(e))?;
    let uri = zeroize::Zeroizing::new(profile.to_uri(true));
    let opts = ClientOptions::parse(uri.as_str()).await.context("invalid connection string")?;
    let client = Client::with_options(opts).context("creating client")?;
    let info = server_info(&client).await?;
    Ok((client, info))
}

pub async fn server_info(client: &Client) -> Result<ServerInfo> {
    let admin = client.database("admin");
    let start = Instant::now();
    admin.run_command(doc! { "ping": 1 }).await.context("ping failed")?;
    let latency_ms = start.elapsed().as_millis();
    let build = admin.run_command(doc! { "buildInfo": 1 }).await.unwrap_or_default();
    let version = build.get_str("version").unwrap_or("?").to_string();
    let hello = admin.run_command(doc! { "hello": 1 }).await.unwrap_or_default();
    let topology = if hello.get_str("msg").ok() == Some("isdbgrid") {
        "sharded cluster (mongos)".to_string()
    } else if let Ok(set) = hello.get_str("setName") {
        format!("replica set '{set}'")
    } else {
        "standalone".to_string()
    };
    Ok(ServerInfo { version, latency_ms, topology })
}

pub async fn list_databases(client: &Client) -> Result<Vec<DatabaseInfo>> {
    match client.list_databases().await {
        Ok(dbs) => {
            let mut v: Vec<DatabaseInfo> = dbs
                .into_iter()
                .map(|d| DatabaseInfo {
                    name: d.name,
                    size_on_disk: d.size_on_disk,
                })
                .collect();
            v.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(v)
        }
        Err(e) => {
            // Users without listDatabases privilege: fall back to authorized dbs.
            let names = client.list_database_names().authorized_databases(true).await.map_err(|_| anyhow!(e))?;
            Ok(names.into_iter().map(|name| DatabaseInfo { name, size_on_disk: 0 }).collect())
        }
    }
}

pub async fn list_collections(client: &Client, db: &str) -> Result<Vec<CollectionInfo>> {
    let specs: Vec<_> = client.database(db).list_collections().await?.try_collect().await?;
    let mut v: Vec<CollectionInfo> = specs
        .into_iter()
        .map(|s| CollectionInfo {
            name: s.name,
            kind: match s.collection_type {
                CollectionType::View => CollectionKind::View,
                CollectionType::Timeseries => CollectionKind::Timeseries,
                _ => CollectionKind::Collection,
            },
        })
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(v)
}

pub async fn list_indexes(client: &Client, db: &str, coll: &str) -> Result<Vec<IndexInfo>> {
    let coll = client.database(db).collection::<Document>(coll);
    let models: Vec<IndexModel> = coll.list_indexes().await?.try_collect().await?;
    Ok(models
        .into_iter()
        .map(|m| {
            let o = m.options.unwrap_or_default();
            IndexInfo {
                name: o.name.unwrap_or_default(),
                keys: m.keys,
                unique: o.unique.unwrap_or(false),
                sparse: o.sparse.unwrap_or(false),
                ttl_seconds: o.expire_after.map(|d| d.as_secs()),
            }
        })
        .collect())
}

pub async fn find(client: &Client, db: &str, coll: &str, spec: &FindSpec, count: bool) -> Result<QueryResult> {
    let c = client.database(db).collection::<Document>(coll);
    let start = Instant::now();
    let mut action = c.find(spec.filter.clone()).skip(spec.skip);
    if spec.limit > 0 {
        action = action.limit(spec.limit);
    }
    if let Some(p) = &spec.projection
        && !p.is_empty()
    {
        action = action.projection(p.clone());
    }
    if let Some(s) = &spec.sort
        && !s.is_empty()
    {
        action = action.sort(s.clone());
    }
    let docs: Vec<Document> = action.await?.try_collect().await?;
    let elapsed = start.elapsed();
    let total = if count {
        if spec.filter.is_empty() {
            c.estimated_document_count().await.ok()
        } else {
            c.count_documents(spec.filter.clone()).await.ok()
        }
    } else {
        None
    };
    Ok(QueryResult { docs, total, elapsed })
}

pub async fn aggregate(client: &Client, db: &str, coll: &str, pipeline: Vec<Document>, max_docs: usize) -> Result<QueryResult> {
    let c = client.database(db).collection::<Document>(coll);
    let start = Instant::now();
    let mut cursor = c.aggregate(pipeline).allow_disk_use(true).await?;
    let mut docs = Vec::new();
    while let Some(d) = cursor.try_next().await? {
        docs.push(d);
        if docs.len() >= max_docs {
            break;
        }
    }
    Ok(QueryResult {
        docs,
        total: None,
        elapsed: start.elapsed(),
    })
}

pub async fn explain_find(client: &Client, db: &str, coll: &str, spec: &FindSpec) -> Result<Document> {
    let mut find = doc! { "find": coll, "filter": spec.filter.clone() };
    if let Some(p) = &spec.projection
        && !p.is_empty()
    {
        find.insert("projection", p.clone());
    }
    if let Some(s) = &spec.sort
        && !s.is_empty()
    {
        find.insert("sort", s.clone());
    }
    if spec.skip > 0 {
        find.insert("skip", spec.skip as i64);
    }
    if spec.limit > 0 {
        find.insert("limit", spec.limit);
    }
    Ok(client.database(db).run_command(doc! { "explain": find, "verbosity": "executionStats" }).await?)
}

pub async fn run_command(client: &Client, db: &str, cmd: Document) -> Result<Document> {
    Ok(client.database(db).run_command(cmd).await?)
}

// ---------------------------------------------------------------------------
// CRUD
// ---------------------------------------------------------------------------

pub async fn insert_documents(client: &Client, db: &str, coll: &str, docs: Vec<Document>) -> Result<Vec<Bson>> {
    let c = client.database(db).collection::<Document>(coll);
    if docs.len() == 1 {
        let r = c.insert_one(docs.into_iter().next().unwrap()).await?;
        Ok(vec![r.inserted_id])
    } else {
        let r = c.insert_many(docs).await?;
        let mut ids: Vec<(usize, Bson)> = r.inserted_ids.into_iter().collect();
        ids.sort_by_key(|(i, _)| *i);
        Ok(ids.into_iter().map(|(_, id)| id).collect())
    }
}

/// Replace a document identified by its `_id`. When the user changed the
/// `_id` itself, `original_id` must hold the old value.
pub async fn replace_document(client: &Client, db: &str, coll: &str, original_id: &Bson, new_doc: Document) -> Result<u64> {
    let c = client.database(db).collection::<Document>(coll);
    if new_doc.get("_id").is_some_and(|id| id != original_id) {
        // _id is immutable: insert the new one then delete the old one.
        c.insert_one(new_doc).await?;
        c.delete_one(doc! { "_id": original_id.clone() }).await?;
        return Ok(1);
    }
    let r = c.replace_one(doc! { "_id": original_id.clone() }, new_doc).await?;
    if r.matched_count == 0 {
        return Err(anyhow!("no document matched _id (it may have been deleted)"));
    }
    Ok(r.modified_count)
}

pub async fn update_one(client: &Client, db: &str, coll: &str, filter: Document, update: Document) -> Result<u64> {
    let c = client.database(db).collection::<Document>(coll);
    Ok(c.update_one(filter, update).await?.modified_count)
}

/// Set (or unset, with `None`) a field by dotted path on the doc with `id`.
pub async fn set_field(client: &Client, db: &str, coll: &str, id: &Bson, path: &str, value: Option<Bson>) -> Result<u64> {
    let update = match value {
        Some(v) => doc! { "$set": { path: v } },
        None => doc! { "$unset": { path: "" } },
    };
    update_one(client, db, coll, doc! { "_id": id.clone() }, update).await
}

pub async fn delete_documents(client: &Client, db: &str, coll: &str, ids: Vec<Bson>) -> Result<u64> {
    let c = client.database(db).collection::<Document>(coll);
    let r = c.delete_many(doc! { "_id": { "$in": ids } }).await?;
    Ok(r.deleted_count)
}

pub async fn delete_by_filter(client: &Client, db: &str, coll: &str, filter: Document) -> Result<u64> {
    let c = client.database(db).collection::<Document>(coll);
    Ok(c.delete_many(filter).await?.deleted_count)
}

/// Duplicate a document, giving the copy a fresh ObjectId.
pub async fn duplicate_document(client: &Client, db: &str, coll: &str, doc: &Document) -> Result<Bson> {
    let mut copy = doc.clone();
    copy.insert("_id", bson::oid::ObjectId::new());
    let c = client.database(db).collection::<Document>(coll);
    Ok(c.insert_one(copy).await?.inserted_id)
}

pub async fn create_collection(client: &Client, db: &str, coll: &str) -> Result<()> {
    client.database(db).create_collection(coll).await?;
    Ok(())
}

pub async fn drop_collection(client: &Client, db: &str, coll: &str) -> Result<()> {
    client.database(db).collection::<Document>(coll).drop().await?;
    Ok(())
}

pub async fn rename_collection(client: &Client, db: &str, from: &str, to: &str) -> Result<()> {
    client
        .database("admin")
        .run_command(doc! { "renameCollection": format!("{db}.{from}"), "to": format!("{db}.{to}") })
        .await?;
    Ok(())
}

pub async fn drop_database(client: &Client, db: &str) -> Result<()> {
    client.database(db).drop().await?;
    Ok(())
}

pub async fn create_index(client: &Client, db: &str, coll: &str, keys: Document, name: Option<String>, unique: bool, sparse: bool) -> Result<String> {
    let c = client.database(db).collection::<Document>(coll);
    let opts = IndexOptions::builder()
        .name(name.filter(|n| !n.is_empty()))
        .unique(unique.then_some(true))
        .sparse(sparse.then_some(true))
        .build();
    let r = c.create_index(IndexModel::builder().keys(keys).options(opts).build()).await?;
    Ok(r.index_name)
}

pub async fn drop_index(client: &Client, db: &str, coll: &str, name: &str) -> Result<()> {
    client.database(db).collection::<Document>(coll).drop_index(name).await?;
    Ok(())
}

pub async fn collection_stats(client: &Client, db: &str, coll: &str) -> Result<Document> {
    run_command(client, db, doc! { "collStats": coll }).await
}

/// Validate names the server would reject, to give an early, clear error.
pub fn validate_collection_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(anyhow!("name cannot be empty"));
    }
    if name.contains('$') || name.contains('\0') {
        return Err(anyhow!("name cannot contain '$' or null characters"));
    }
    if name.starts_with("system.") {
        return Err(anyhow!("names starting with 'system.' are reserved"));
    }
    Ok(())
}

pub fn validate_database_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(anyhow!("name cannot be empty"));
    }
    if name.chars().any(|c| "/\\. \"$*<>:|?".contains(c)) {
        return Err(anyhow!("database names cannot contain /\\. \"$*<>:|?"));
    }
    if name.len() >= 64 {
        return Err(anyhow!("database names must be shorter than 64 characters"));
    }
    Ok(())
}
