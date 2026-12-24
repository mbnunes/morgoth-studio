pub mod completion;
pub mod conn_dialogs;
pub mod doc_editor;
pub mod results;
pub mod tabs;
pub mod tools;
pub mod tree;
pub mod widgets;

use std::collections::HashMap;

use crate::backend::{Backend, ConnId, Mutation, ReqId, Request};

/// Where a backend response must be delivered.
#[derive(Debug, Clone)]
pub enum Route {
    Tab(u64),
    /// Browsing data for the tree of a connection.
    Tree(ConnId),
    /// A mutation started from the tree; refresh afterwards.
    TreeMutation {
        conn: ConnId,
        refresh_db: Option<String>,
    },
    Connect(ConnId),
    Disconnect,
    TestConnection,
    /// Export / import: report in the status bar, maybe refresh the tree.
    Background {
        conn: ConnId,
        refresh_db: Option<String>,
    },
    /// Commands sent by the Users window.
    Users,
}

#[derive(Debug, Clone)]
pub enum PromptKind {
    CreateCollection {
        conn: ConnId,
        db: String,
    },
    CreateDatabase {
        conn: ConnId,
    },
    RenameCollection {
        conn: ConnId,
        db: String,
        from: String,
    },
    Password {
        profile: Box<morgoth_core::connection::ConnectionProfile>,
    },
}

#[derive(Debug, Clone)]
pub struct Prompt {
    pub title: String,
    pub label: String,
    pub value: String,
    /// Optional second field (label, value).
    pub second: Option<(String, String)>,
    pub kind: PromptKind,
    pub password: bool,
}

#[derive(Debug, Clone)]
pub struct Confirm {
    pub title: String,
    pub message: String,
    pub conn: ConnId,
    pub op: Mutation,
    pub refresh_db: Option<String>,
}

#[derive(Debug, Clone)]
pub struct IndexDialog {
    pub conn: ConnId,
    pub db: String,
    pub coll: String,
    pub keys: String,
    pub name: String,
    pub unique: bool,
    pub sparse: bool,
    pub error: Option<String>,
}

/// Requests from widgets that the application object carries out.
#[derive(Debug, Clone)]
pub enum AppAction {
    OpenCollection {
        conn: ConnId,
        db: String,
        coll: String,
    },
    OpenAggregate {
        conn: ConnId,
        db: String,
        coll: String,
    },
    OpenShell {
        conn: ConnId,
        db: String,
    },
    /// Double-click on a collection: opens the tab chosen in Preferences.
    OpenDefault {
        conn: ConnId,
        db: String,
        coll: String,
    },
    Prompt(Prompt),
    Confirm(Confirm),
    CreateIndex {
        conn: ConnId,
        db: String,
        coll: String,
    },
    RefreshDatabases(ConnId),
    RefreshCollections {
        conn: ConnId,
        db: String,
    },
    Disconnect(ConnId),
    ShowConnectionManager,
    /// Open the export dialog, prefilled with a query.
    Export {
        conn: ConnId,
        db: String,
        coll: String,
        filter: String,
        projection: String,
        sort: String,
    },
    /// Open the import dialog for a database (and maybe a collection).
    Import {
        conn: ConnId,
        db: String,
        coll: Option<String>,
    },
    ShowUsers {
        conn: ConnId,
        db: String,
    },
    /// Remember the result view mode picked for a collection.
    RememberViewMode {
        key: String,
        mode: results::ViewMode,
    },
}

/// Settings key under which the view mode of a collection is remembered.
pub fn view_mode_key(conn: ConnId, db: &str, coll: &str) -> String {
    format!("{conn}/{db}/{coll}")
}

#[derive(Default)]
pub struct Status {
    pub message: String,
    pub is_error: bool,
}

impl Status {
    pub fn info(&mut self, msg: impl Into<String>) {
        self.message = msg.into();
        self.is_error = false;
    }
    pub fn error(&mut self, msg: impl Into<String>) {
        self.message = msg.into();
        self.is_error = true;
    }
}

/// Shared mutable context handed to widgets during a frame.
pub struct Ctx<'a> {
    pub backend: &'a Backend,
    pub routes: &'a mut HashMap<ReqId, Route>,
    pub actions: &'a mut Vec<AppAction>,
    pub status: &'a mut Status,
    pub conn_names: &'a HashMap<ConnId, String>,
}

impl Ctx<'_> {
    pub fn send(&mut self, route: Route, req: Request) -> ReqId {
        let id = self.backend.send(req);
        self.routes.insert(id, route);
        id
    }

    pub fn cancel(&mut self, id: ReqId) {
        self.backend.cancel(id);
    }

    pub fn conn_name(&self, conn: ConnId) -> String {
        self.conn_names.get(&conn).cloned().unwrap_or_else(|| "(disconnected)".into())
    }
}
