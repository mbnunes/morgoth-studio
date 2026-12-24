//! Bridge between the immediate-mode UI thread and the async MongoDB world.
//!
//! The UI sends [`Request`]s and never blocks; a tokio runtime on its own
//! thread executes them and sends back [`Response`]s, waking the UI with
//! `request_repaint`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use morgoth_core::bson::{Bson, Document};
use morgoth_core::client::{self, CollectionInfo, DatabaseInfo, FindSpec, IndexInfo, QueryResult, ServerInfo};
use morgoth_core::connection::ConnectionProfile;
use morgoth_core::mongodb::Client;
use morgoth_core::shell::{self, ShellOutput};
use morgoth_core::transfer::{self, ExportSpec, ImportFormat};
use tokio::sync::mpsc;
use uuid::Uuid;

pub type ReqId = u64;
pub type ConnId = Uuid;

#[derive(Debug, Clone)]
pub enum Mutation {
    Insert {
        db: String,
        coll: String,
        docs: Vec<Document>,
    },
    Replace {
        db: String,
        coll: String,
        id: Bson,
        doc: Document,
    },
    SetField {
        db: String,
        coll: String,
        id: Bson,
        path: String,
        value: Option<Bson>,
    },
    Delete {
        db: String,
        coll: String,
        ids: Vec<Bson>,
    },
    Duplicate {
        db: String,
        coll: String,
        doc: Document,
    },
    CreateCollection {
        db: String,
        coll: String,
    },
    DropCollection {
        db: String,
        coll: String,
    },
    RenameCollection {
        db: String,
        from: String,
        to: String,
    },
    DropDatabase {
        db: String,
    },
    CreateIndex {
        db: String,
        coll: String,
        keys: Document,
        name: String,
        unique: bool,
        sparse: bool,
    },
    DropIndex {
        db: String,
        coll: String,
        name: String,
    },
}

#[derive(Debug, Clone)]
pub enum Request {
    Connect {
        profile: ConnectionProfile,
    },
    Disconnect {
        conn: ConnId,
    },
    Test {
        profile: ConnectionProfile,
    },
    ListDatabases {
        conn: ConnId,
    },
    ListCollections {
        conn: ConnId,
        db: String,
    },
    ListIndexes {
        conn: ConnId,
        db: String,
        coll: String,
    },
    Find {
        conn: ConnId,
        db: String,
        coll: String,
        spec: FindSpec,
        count: bool,
    },
    Aggregate {
        conn: ConnId,
        db: String,
        coll: String,
        pipeline: Vec<Document>,
        max_docs: usize,
    },
    Explain {
        conn: ConnId,
        db: String,
        coll: String,
        spec: FindSpec,
    },
    Mutate {
        conn: ConnId,
        op: Mutation,
    },
    Shell {
        conn: ConnId,
        db: String,
        script: String,
    },
    Export {
        conn: ConnId,
        db: String,
        coll: String,
        spec: ExportSpec,
    },
    Import {
        conn: ConnId,
        db: String,
        coll: String,
        path: String,
        format: ImportFormat,
    },
    /// A database command (`usersInfo`, `createUser`…). Never logged: it may
    /// carry a password.
    RunCommand {
        conn: ConnId,
        db: String,
        cmd: Document,
    },
    Cancel {
        target: ReqId,
    },
}

#[derive(Debug)]
pub enum Reply {
    Connected(ServerInfo),
    Disconnected,
    Tested(ServerInfo),
    Databases(Vec<DatabaseInfo>),
    Collections { db: String, list: Vec<CollectionInfo> },
    Indexes { db: String, coll: String, list: Vec<IndexInfo> },
    Query(QueryResult),
    Explain(Document),
    Mutated(String),
    Shell(ShellOutput),
    Exported(u64),
    Imported(u64),
    Command(Document),
    Cancelled,
}

impl Mutation {
    fn describe(&self) -> String {
        match self {
            Mutation::Insert { db, coll, docs } => format!("Insert {} document(s) into {db}.{coll}", docs.len()),
            Mutation::Replace { db, coll, .. } => format!("Save document in {db}.{coll}"),
            Mutation::SetField { db, coll, path, value, .. } => {
                if value.is_some() {
                    format!("Update field '{path}' in {db}.{coll}")
                } else {
                    format!("Remove field '{path}' in {db}.{coll}")
                }
            }
            Mutation::Delete { db, coll, ids } => format!("Delete {} document(s) from {db}.{coll}", ids.len()),
            Mutation::Duplicate { db, coll, .. } => format!("Duplicate document in {db}.{coll}"),
            Mutation::CreateCollection { db, coll } => format!("Create collection {db}.{coll}"),
            Mutation::DropCollection { db, coll } => format!("Drop collection {db}.{coll}"),
            Mutation::RenameCollection { db, from, to } => format!("Rename {db}.{from} to {to}"),
            Mutation::DropDatabase { db } => format!("Drop database {db}"),
            Mutation::CreateIndex { db, coll, .. } => format!("Create index on {db}.{coll}"),
            Mutation::DropIndex { db, coll, name } => format!("Drop index {name} on {db}.{coll}"),
        }
    }
}

impl Request {
    /// Title shown in the Tasks panel, for requests worth listing there.
    fn task(&self) -> Option<(Option<ConnId>, String)> {
        Some(match self {
            Request::Connect { profile } => (Some(profile.id), format!("Connect to {}", profile.name)),
            Request::Find { conn, db, coll, .. } => (Some(*conn), format!("Find in {db}.{coll}")),
            Request::Aggregate { conn, db, coll, .. } => (Some(*conn), format!("Aggregate {db}.{coll}")),
            Request::Explain { conn, db, coll, .. } => (Some(*conn), format!("Explain query on {db}.{coll}")),
            Request::Mutate { conn, op } => (Some(*conn), op.describe()),
            Request::Shell { conn, db, .. } => (Some(*conn), format!("Shell script on {}", if db.is_empty() { "test" } else { db })),
            Request::Export { conn, db, coll, spec } => (Some(*conn), format!("Export {db}.{coll} to {}", spec.path)),
            Request::Import { conn, db, coll, path, .. } => (Some(*conn), format!("Import {path} into {db}.{coll}")),
            Request::RunCommand { conn, db, cmd } => {
                let name = cmd.keys().next().cloned().unwrap_or_default();
                (Some(*conn), format!("Run {name} on {db}"))
            }
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TaskState {
    Running,
    Done(String),
    Failed(String),
    Cancelled,
}

/// An operation listed in the Tasks panel.
#[derive(Debug, Clone)]
pub struct TaskInfo {
    pub id: ReqId,
    pub conn: Option<ConnId>,
    pub title: String,
    pub started: Instant,
    pub started_at: chrono::DateTime<chrono::Local>,
    pub finished: Option<Instant>,
    pub state: TaskState,
}

impl TaskInfo {
    pub fn elapsed(&self) -> Duration {
        self.finished.unwrap_or_else(Instant::now) - self.started
    }
}

const MAX_TASKS: usize = 300;

fn reply_summary(r: &Reply) -> String {
    match r {
        Reply::Connected(i) => format!("MongoDB {}", i.version),
        Reply::Query(q) => match q.total {
            Some(t) => format!("{} document(s) of {t}", q.docs.len()),
            None => format!("{} document(s)", q.docs.len()),
        },
        Reply::Mutated(m) => m.clone(),
        Reply::Exported(n) => format!("{n} document(s) exported"),
        Reply::Imported(n) => format!("{n} document(s) imported"),
        Reply::Shell(o) => {
            if o.success {
                "Finished".into()
            } else {
                "Finished with errors".into()
            }
        }
        _ => "Done".into(),
    }
}

#[derive(Debug)]
pub struct Response {
    pub id: ReqId,
    pub result: Result<Reply, String>,
}

type Sessions = Arc<Mutex<HashMap<ConnId, (Client, ConnectionProfile)>>>;
type Running = Arc<Mutex<HashMap<ReqId, tokio::task::AbortHandle>>>;

pub struct Backend {
    tx: mpsc::UnboundedSender<(ReqId, Request)>,
    rx: std::sync::mpsc::Receiver<Response>,
    next_id: AtomicU64,
    pub mongosh: Option<PathBuf>,
    tasks: Mutex<Vec<TaskInfo>>,
}

impl Backend {
    pub fn start(ctx: egui::Context) -> Self {
        let (tx, mut req_rx) = mpsc::unbounded_channel::<(ReqId, Request)>();
        let (resp_tx, rx) = std::sync::mpsc::channel::<Response>();
        let mongosh = shell::find_mongosh();
        let mongosh_bg = mongosh.clone();
        std::thread::Builder::new()
            .name("morgoth-backend".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .thread_name("morgoth-io")
                    .build()
                    .expect("tokio runtime");
                rt.block_on(async move {
                    let sessions: Sessions = Default::default();
                    let running: Running = Default::default();
                    while let Some((id, req)) = req_rx.recv().await {
                        if let Request::Cancel { target } = req {
                            if let Some(h) = running.lock().unwrap().remove(&target) {
                                h.abort();
                                let _ = resp_tx.send(Response {
                                    id: target,
                                    result: Ok(Reply::Cancelled),
                                });
                                ctx.request_repaint();
                            }
                            continue;
                        }
                        let sessions = sessions.clone();
                        let running2 = running.clone();
                        let resp_tx = resp_tx.clone();
                        let ctx = ctx.clone();
                        let mongosh = mongosh_bg.clone();
                        // Hold the lock while spawning so the task cannot finish
                        // (and remove itself) before it is registered.
                        let mut guard = running.lock().unwrap();
                        let handle = tokio::spawn(async move {
                            let result = execute(req, &sessions, mongosh.as_deref()).await.map_err(|e| format!("{e:#}"));
                            running2.lock().unwrap().remove(&id);
                            let _ = resp_tx.send(Response { id, result });
                            ctx.request_repaint();
                        });
                        guard.insert(id, handle.abort_handle());
                    }
                });
            })
            .expect("spawn backend thread");
        Self {
            tx,
            rx,
            next_id: AtomicU64::new(1),
            mongosh,
            tasks: Mutex::new(Vec::new()),
        }
    }

    pub fn send(&self, req: Request) -> ReqId {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        if let Some((conn, title)) = req.task() {
            let mut tasks = self.tasks.lock().unwrap();
            tasks.push(TaskInfo {
                id,
                conn,
                title,
                started: Instant::now(),
                started_at: chrono::Local::now(),
                finished: None,
                state: TaskState::Running,
            });
            if tasks.len() > MAX_TASKS
                && let Some(pos) = tasks.iter().position(|t| t.state != TaskState::Running)
            {
                tasks.remove(pos);
            }
        }
        let _ = self.tx.send((id, req));
        id
    }

    /// Snapshot of the Tasks list, oldest first.
    pub fn tasks(&self) -> Vec<TaskInfo> {
        self.tasks.lock().unwrap().clone()
    }

    pub fn running_tasks(&self) -> usize {
        self.tasks.lock().unwrap().iter().filter(|t| t.state == TaskState::Running).count()
    }

    pub fn clear_finished_tasks(&self) {
        self.tasks.lock().unwrap().retain(|t| t.state == TaskState::Running);
    }

    pub fn cancel(&self, target: ReqId) {
        self.send(Request::Cancel { target });
    }

    pub fn poll(&self) -> Vec<Response> {
        let responses: Vec<Response> = self.rx.try_iter().collect();
        if !responses.is_empty() {
            let mut tasks = self.tasks.lock().unwrap();
            for r in &responses {
                if let Some(t) = tasks.iter_mut().find(|t| t.id == r.id && t.state == TaskState::Running) {
                    t.finished = Some(Instant::now());
                    t.state = match &r.result {
                        Ok(Reply::Cancelled) => TaskState::Cancelled,
                        Ok(reply) => TaskState::Done(reply_summary(reply)),
                        Err(e) => TaskState::Failed(e.clone()),
                    };
                }
            }
        }
        responses
    }
}

fn session(sessions: &Sessions, conn: ConnId) -> anyhow::Result<(Client, ConnectionProfile)> {
    sessions.lock().unwrap().get(&conn).cloned().ok_or_else(|| anyhow::anyhow!("not connected"))
}

async fn execute(req: Request, sessions: &Sessions, mongosh: Option<&std::path::Path>) -> anyhow::Result<Reply> {
    Ok(match req {
        Request::Connect { profile } => {
            let (c, info) = client::connect(&profile).await?;
            sessions.lock().unwrap().insert(profile.id, (c, profile));
            Reply::Connected(info)
        }
        Request::Disconnect { conn } => {
            let removed = sessions.lock().unwrap().remove(&conn);
            if let Some((c, _)) = removed {
                c.shutdown().await;
            }
            Reply::Disconnected
        }
        Request::Test { profile } => {
            let (c, info) = client::connect(&profile).await?;
            c.shutdown().await;
            Reply::Tested(info)
        }
        Request::ListDatabases { conn } => {
            let (c, _) = session(sessions, conn)?;
            Reply::Databases(client::list_databases(&c).await?)
        }
        Request::ListCollections { conn, db } => {
            let (c, _) = session(sessions, conn)?;
            let list = client::list_collections(&c, &db).await?;
            Reply::Collections { db, list }
        }
        Request::ListIndexes { conn, db, coll } => {
            let (c, _) = session(sessions, conn)?;
            let list = client::list_indexes(&c, &db, &coll).await?;
            Reply::Indexes { db, coll, list }
        }
        Request::Find { conn, db, coll, spec, count } => {
            let (c, _) = session(sessions, conn)?;
            Reply::Query(client::find(&c, &db, &coll, &spec, count).await?)
        }
        Request::Aggregate {
            conn,
            db,
            coll,
            pipeline,
            max_docs,
        } => {
            let (c, _) = session(sessions, conn)?;
            Reply::Query(client::aggregate(&c, &db, &coll, pipeline, max_docs).await?)
        }
        Request::Explain { conn, db, coll, spec } => {
            let (c, _) = session(sessions, conn)?;
            Reply::Explain(client::explain_find(&c, &db, &coll, &spec).await?)
        }
        Request::Mutate { conn, op } => {
            let (c, _) = session(sessions, conn)?;
            Reply::Mutated(mutate(&c, op).await?)
        }
        Request::Shell { conn, db, script } => {
            let (_, profile) = session(sessions, conn)?;
            let Some(sh) = mongosh else {
                anyhow::bail!("mongosh was not found. Install it (https://www.mongodb.com/try/download/shell) or set MORGOTHSTUDIO_MONGOSH to its path.");
            };
            let uri = zeroize::Zeroizing::new(profile.to_uri(true));
            Reply::Shell(shell::run_mongosh(sh, &uri, &db, &script, Duration::from_secs(600)).await?)
        }
        Request::Export { conn, db, coll, spec } => {
            let (c, _) = session(sessions, conn)?;
            Reply::Exported(transfer::export_collection(&c, &db, &coll, &spec).await?)
        }
        Request::Import { conn, db, coll, path, format } => {
            let (c, _) = session(sessions, conn)?;
            Reply::Imported(transfer::import_file(&c, &db, &coll, &path, format).await?)
        }
        Request::RunCommand { conn, db, cmd } => {
            let (c, _) = session(sessions, conn)?;
            Reply::Command(client::run_command(&c, &db, cmd).await?)
        }
        Request::Cancel { .. } => Reply::Cancelled,
    })
}

async fn mutate(c: &Client, op: Mutation) -> anyhow::Result<String> {
    Ok(match op {
        Mutation::Insert { db, coll, docs } => {
            let n = client::insert_documents(c, &db, &coll, docs).await?.len();
            format!("{n} document(s) inserted")
        }
        Mutation::Replace { db, coll, id, doc } => {
            client::replace_document(c, &db, &coll, &id, doc).await?;
            "Document saved".into()
        }
        Mutation::SetField { db, coll, id, path, value } => {
            let unset = value.is_none();
            client::set_field(c, &db, &coll, &id, &path, value).await?;
            if unset {
                format!("Field '{path}' removed")
            } else {
                format!("Field '{path}' updated")
            }
        }
        Mutation::Delete { db, coll, ids } => {
            let n = client::delete_documents(c, &db, &coll, ids).await?;
            format!("{n} document(s) deleted")
        }
        Mutation::Duplicate { db, coll, doc } => {
            client::duplicate_document(c, &db, &coll, &doc).await?;
            "Document duplicated".into()
        }
        Mutation::CreateCollection { db, coll } => {
            client::validate_collection_name(&coll)?;
            client::create_collection(c, &db, &coll).await?;
            format!("Collection '{db}.{coll}' created")
        }
        Mutation::DropCollection { db, coll } => {
            client::drop_collection(c, &db, &coll).await?;
            format!("Collection '{db}.{coll}' dropped")
        }
        Mutation::RenameCollection { db, from, to } => {
            client::validate_collection_name(&to)?;
            client::rename_collection(c, &db, &from, &to).await?;
            format!("Collection renamed to '{to}'")
        }
        Mutation::DropDatabase { db } => {
            client::drop_database(c, &db).await?;
            format!("Database '{db}' dropped")
        }
        Mutation::CreateIndex {
            db,
            coll,
            keys,
            name,
            unique,
            sparse,
        } => {
            let n = client::create_index(c, &db, &coll, keys, Some(name), unique, sparse).await?;
            format!("Index '{n}' created")
        }
        Mutation::DropIndex { db, coll, name } => {
            client::drop_index(c, &db, &coll, &name).await?;
            format!("Index '{name}' dropped")
        }
    })
}
