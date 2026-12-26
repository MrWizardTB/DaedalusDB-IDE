//! Connections, who is connected, and what is asked. A connection is a program of its
//! own that talks to the server, so the IDE never waits. Results are kept in tabs: one
//! for each connection's console, and one for each table whose data is open.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use daedalus_ui::dialogs::Confirm;
use daedalus_ui::ide::{Ide, Tone};
use daedalus_ui::platform::env::Env;
use daedalus_ui::platform::ext::Launch;
use daedalus_ui::platform::process::{Talk, TalkEvent};
use serde_json::{Map, Value, json};

use crate::{connect, kinds, sql};

/// Rows a console statement shows at most.
const LIMIT: usize = 500;
/// Rows of table data on one page.
pub const PAGE: usize = 100;
/// Result tabs kept at most; the oldest unpinned one without edits goes first.
const TABS: usize = 12;
/// Statements kept in a connection's history.
const HISTORY: usize = 500;

/// What is written down about a connection. Never its password.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Conn {
    pub name: String,
    pub kind: String,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub file: String,
    pub tls: bool,
    pub any_certificate: bool,
    pub read_only: bool,
    /// A MongoDB address that is looked up by its name.
    pub srv: bool,
}

/// A name that can be a file's name.
fn file_name(name: &str) -> String {
    let n: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " -_.".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    n.trim_start_matches('.').to_string()
}

impl Conn {
    pub fn json(&self) -> Value {
        json!({
            "name": self.name, "kind": self.kind, "host": self.host, "port": self.port, "database": self.database,
            "user": self.user, "file": self.file, "tls": self.tls, "anyCertificate": self.any_certificate,
            "readOnly": self.read_only, "srv": self.srv,
        })
    }

    pub fn read(v: &Value) -> Option<Self> {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        let b = |k: &str| v[k].as_bool().unwrap_or(false);
        let c = Self {
            name: s("name"),
            kind: s("kind"),
            host: s("host"),
            port: v["port"].as_u64().and_then(|p| p.try_into().ok()).unwrap_or(0),
            database: s("database"),
            user: s("user"),
            file: s("file"),
            tls: b("tls"),
            any_certificate: b("anyCertificate"),
            read_only: b("readOnly"),
            srv: b("srv"),
        };
        (!c.name.is_empty() && kinds::ALL.iter().any(|k| k.id == c.kind)).then_some(c)
    }

    /// Its first console.
    fn query_file(&self, env: &Env) -> PathBuf {
        env.data
            .join("queries")
            .join(format!("{}.{}", file_name(&self.name), kinds::of(&self.kind).ending))
    }

    /// The folder of its other consoles and of the statements that make its objects.
    fn folder(&self, env: &Env, what: &str) -> PathBuf {
        env.data.join(what).join(file_name(&self.name))
    }

    /// Whether a value of this kind of database can be written back as text.
    pub fn sql(&self) -> bool {
        !matches!(self.kind.as_str(), "mongodb" | "redis")
    }
}

#[derive(Clone, Debug, Default)]
pub struct Column {
    pub name: String,
    pub kind: String,
    pub key: bool,
    pub not_null: bool,
    pub default: Option<String>,
}

impl Column {
    /// Bytes are shown as hex and maybe cut: they are never written back from here.
    pub fn binary(&self) -> bool {
        let k = self.kind.to_lowercase();
        ["blob", "bytea", "binary", "image", "raw"]
            .iter()
            .any(|b| k.contains(b))
    }
}

#[derive(Clone, Debug, Default)]
pub struct Index {
    pub name: String,
    pub unique: bool,
    pub primary: bool,
    pub columns: Vec<String>,
}

/// A foreign key.
#[derive(Clone, Debug, Default)]
pub struct Fk {
    pub name: String,
    pub columns: Vec<String>,
    pub ref_schema: String,
    pub ref_table: String,
    pub ref_columns: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Item {
    pub name: String,
    /// table, view, materialized view, foreign table, collection, key, function,
    /// procedure or sequence
    pub kind: String,
    /// What a key holds.
    pub holds: String,
    /// A routine's arguments, which tell routines of the same name apart.
    pub arguments: String,
    pub columns: Vec<Column>,
    pub indexes: Vec<Index>,
    pub keys: Vec<Fk>,
    pub triggers: Vec<String>,
}

impl Item {
    /// It holds rows that can be shown.
    pub fn has_rows(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "table" | "view" | "materialized view" | "foreign table" | "collection" | "key"
        )
    }

    /// The columns that find one row: the primary key, else a unique index of columns
    /// that are never null. Empty when there are none, and then rows are not edited.
    pub fn row_key(&self) -> Vec<String> {
        let pk: Vec<String> = self.columns.iter().filter(|c| c.key).map(|c| c.name.clone()).collect();
        if !pk.is_empty() {
            return pk;
        }
        let never_null = |n: &String| self.columns.iter().any(|c| &c.name == n && c.not_null);
        self.indexes
            .iter()
            .find(|i| (i.unique || i.primary) && !i.columns.is_empty() && i.columns.iter().all(never_null))
            .map(|i| i.columns.clone())
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Group {
    pub name: String,
    pub items: Vec<Item>,
}

fn read_tree(v: &Value) -> Vec<Group> {
    let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let words = |v: &Value| list(v).iter().map(s).collect::<Vec<_>>();
    let column = |c: &Value| Column {
        name: s(&c["name"]),
        kind: s(&c["type"]),
        key: c["key"] == true,
        not_null: c["notNull"] == true,
        default: c["default"].as_str().map(str::to_string),
    };
    let index = |i: &Value| Index {
        name: s(&i["name"]),
        unique: i["unique"] == true,
        primary: i["primary"] == true,
        columns: words(&i["columns"]),
    };
    let fk = |k: &Value| Fk {
        name: s(&k["name"]),
        columns: words(&k["columns"]),
        ref_schema: s(&k["refSchema"]),
        ref_table: s(&k["refTable"]),
        ref_columns: words(&k["refColumns"]),
    };
    let item = |i: &Value| Item {
        name: s(&i["name"]),
        kind: s(&i["kind"]),
        holds: s(&i["type"]),
        arguments: s(&i["arguments"]),
        columns: list(&i["columns"]).iter().map(column).collect(),
        indexes: list(&i["indexes"]).iter().map(index).collect(),
        keys: list(&i["keys"]).iter().map(fk).collect(),
        triggers: words(&i["triggers"]),
    };
    let group = |g: &Value| Group {
        name: s(&g["name"]),
        items: list(&g["items"]).iter().map(item).collect(),
    };
    list(&v["groups"]).iter().map(group).collect()
}

#[derive(Default)]
pub struct Live {
    talk: Option<Talk>,
    /// Goes up with every start, so an old program is not mistaken for it.
    turn: u64,
    pub ready: bool,
    pub version: String,
    pub groups: Vec<Group>,
    /// Statements wait for Commit or Rollback.
    pub manual: bool,
    /// A transaction is open on the server.
    pub tx: bool,
}

/// Where a tab's rows come from when they are a table's data.
#[derive(Clone, Debug, Default)]
pub struct Source {
    pub schema: String,
    pub table: String,
    /// The item's kind: rows of views are not edited.
    pub item_kind: String,
    /// What a Redis key holds.
    pub holds: String,
    /// Typed by the user: the part after WHERE, and after ORDER BY.
    pub filter: String,
    pub order: String,
    pub offset: usize,
    pub page: usize,
    /// The columns that find one row; empty when rows cannot be edited.
    pub key: Vec<String>,
    pub columns: Vec<Column>,
    /// Counted when asked.
    pub total: Option<u64>,
}

impl Source {
    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.name == name)
    }
}

/// A value of a row that is added: left to the database, null, or text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Val {
    Default,
    Null,
    Text(String),
}

/// Changes to a table's data that are not submitted yet.
#[derive(Clone, Debug, Default)]
pub struct Edits {
    /// (row, column) → new value; `None` is null.
    pub cells: BTreeMap<(usize, usize), Option<String>>,
    pub deleted: BTreeSet<usize>,
    pub added: Vec<Vec<Val>>,
}

impl Edits {
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty() && self.deleted.is_empty() && self.added.is_empty()
    }

    /// Rows that change: edited, deleted and added.
    pub fn count(&self) -> usize {
        let edited: BTreeSet<usize> = self
            .cells
            .keys()
            .map(|k| k.0)
            .filter(|r| !self.deleted.contains(r))
            .collect();
        edited.len() + self.deleted.len() + self.added.len()
    }
}

#[derive(Default)]
pub struct Table {
    pub id: u64,
    pub title: String,
    pub from: String,
    pub kind: String,
    pub statement: String,
    pub busy: bool,
    pub error: String,
    pub note: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub more: bool,
    pub ms: u64,
    /// Goes up with every answer.
    pub turn: u64,
    pub source: Option<Source>,
    pub edits: Edits,
    /// Kept when other results come.
    pub pinned: bool,
}

impl Table {
    /// Rows can be changed here.
    pub fn editable(&self, read_only: bool) -> bool {
        let Some(s) = &self.source else { return false };
        !read_only
            && !self.kind.is_empty()
            && !matches!(self.kind.as_str(), "mongodb" | "redis")
            && s.item_kind == "table"
            && !s.key.is_empty()
            && s.key.iter().all(|k| self.columns.contains(k))
            && s.key.iter().all(|k| s.column(k).is_none_or(|c| !c.binary()))
    }

    /// The value shown for a cell, with its edit.
    pub fn value(&self, row: usize, col: usize) -> Option<&str> {
        if let Some(v) = self.edits.cells.get(&(row, col)) {
            return v.as_deref();
        }
        self.rows.get(row)?.get(col)?.as_deref()
    }
}

enum What {
    Open,
    Tree,
    Run { changes: bool, tab: u64 },
    Count { tab: u64 },
    Ddl { file: PathBuf },
    Apply { tab: u64 },
    Tx,
    Done { title: String, tab: Option<u64> },
}

#[derive(Default)]
pub struct Db {
    loaded: bool,
    pub conns: Vec<Conn>,
    pub live: HashMap<String, Live>,
    /// Only here, never in a file.
    pub passwords: HashMap<String, String>,
    pub active: Option<String>,
    waiting: HashMap<u64, (String, What)>,
    /// What still has to run: on which connection, into which tab, the next one first.
    queue: Vec<(String, u64, String)>,
    next: u64,
    pub tabs: Vec<Table>,
    pub current: usize,
    /// Files that were told which connection they are for.
    pub attached: BTreeMap<PathBuf, String>,
}

static DB: Mutex<Option<Db>> = Mutex::new(None);

pub struct Guard(MutexGuard<'static, Option<Db>>);

impl std::ops::Deref for Guard {
    type Target = Db;
    fn deref(&self) -> &Db {
        self.0.as_ref().expect("db() fills it")
    }
}

impl std::ops::DerefMut for Guard {
    fn deref_mut(&mut self) -> &mut Db {
        self.0.as_mut().expect("db() fills it")
    }
}

fn list_file(env: &Env) -> PathBuf {
    env.config.join("databases.json")
}

fn attached_file(env: &Env) -> PathBuf {
    env.config.join("database-files.json")
}

/// Everything there is. Let it go before a dialog or a note is opened.
pub fn db(env: &Env) -> Guard {
    let mut g = DB.lock().unwrap_or_else(PoisonError::into_inner);
    let d = g.get_or_insert_with(Db::default);
    if !d.loaded {
        d.loaded = true;
        let text = std::fs::read_to_string(list_file(env)).unwrap_or_default();
        let v: Value = serde_json::from_str(&text).unwrap_or_default();
        d.conns = v.as_array().into_iter().flatten().filter_map(Conn::read).collect();
        d.active = d.conns.first().map(|c| c.name.clone());
        let text = std::fs::read_to_string(attached_file(env)).unwrap_or_default();
        let v: Value = serde_json::from_str(&text).unwrap_or_default();
        if let Some(m) = v.as_object() {
            d.attached = m
                .iter()
                .filter_map(|(k, v)| Some((PathBuf::from(k), v.as_str()?.to_string())))
                .collect();
        }
    }
    Guard(g)
}

fn write_list(ide: &mut Ide) {
    let all: Vec<Value> = db(&ide.env).conns.iter().map(Conn::json).collect();
    let text = serde_json::to_string_pretty(&all).unwrap_or_default();
    std::fs::create_dir_all(&ide.env.config).ok();
    if let Err(e) = std::fs::write(list_file(&ide.env), text) {
        ide.note(Tone::Error, "The connection was not saved", &e.to_string());
    }
}

/// Adds a connection, or puts it in the place of `old`.
pub fn keep(ide: &mut Ide, old: Option<&str>, c: Conn, password: Option<String>) {
    {
        let mut d = db(&ide.env);
        if let Some(o) = old {
            d.live.remove(o);
            d.passwords.remove(o);
        }
        if let Some(p) = password {
            d.passwords.insert(c.name.clone(), p);
        }
        d.active = Some(c.name.clone());
        let at = d
            .conns
            .iter()
            .position(|x| Some(x.name.as_str()) == old || x.name == c.name);
        match at {
            Some(i) => d.conns[i] = c,
            None => d.conns.push(c),
        }
    }
    write_list(ide);
}

pub fn remove(ide: &mut Ide, name: &str) {
    {
        let mut d = db(&ide.env);
        d.conns.retain(|c| c.name != name);
        d.live.remove(name);
        d.passwords.remove(name);
        d.attached.retain(|_, c| c != name);
        if d.active.as_deref() == Some(name) {
            d.active = d.conns.first().map(|c| c.name.clone());
        }
    }
    write_list(ide);
}

impl Db {
    fn ask(&mut self, name: &str, what: What, mut message: Value) -> bool {
        self.next += 1;
        let id = self.next;
        message["id"] = json!(id);
        let sent = self
            .live
            .get_mut(name)
            .and_then(|l| l.talk.as_mut())
            .is_some_and(|t| t.send(&message.to_string()));
        if sent {
            self.waiting.insert(id, (name.into(), what));
        }
        sent
    }

    pub fn conn(&self, name: &str) -> Option<&Conn> {
        self.conns.iter().find(|c| c.name == name)
    }

    pub fn tab(&self, id: u64) -> Option<&Table> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn tab_mut(&mut self, id: u64) -> Option<&mut Table> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub fn item(&self, conn: &str, schema: &str, name: &str) -> Option<&Item> {
        let l = self.live.get(conn)?;
        let g = l.groups.iter().find(|g| g.name == schema)?;
        g.items.iter().find(|i| i.name == name && i.has_rows())
    }

    /// A tab that is not in the list yet, put first.
    fn new_tab(&mut self, t: Table) -> u64 {
        self.next += 1;
        let id = self.next;
        if self.tabs.len() >= TABS
            && let Some(i) = self
                .tabs
                .iter()
                .position(|t| !t.pinned && !t.busy && t.edits.is_empty())
        {
            self.tabs.remove(i);
        }
        self.tabs.push(Table { id, ..t });
        self.current = self.tabs.len() - 1;
        id
    }

    fn show_tab(&mut self, id: u64) {
        if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
            self.current = i;
        }
    }
}

/// The helper runs with the IDE's own Node.
fn launch(env: &Env) -> Result<Launch, String> {
    let node = if cfg!(windows) { "node/node.exe" } else { "node/node" };
    match (
        env.bundled("dbtools/db.mjs"),
        env.bundled(node).or_else(|| env.find("node")),
    ) {
        (Some(js), Some(node)) => Ok(Launch::new(node, &["--no-warnings", &js.to_string_lossy()])),
        _ => Err(
            "Databases come with the installed IDE. In a build from source, run DaedalusWeb/scripts/bundle, then scripts/bundle."
                .into(),
        ),
    }
}

/// Connects; asks for the password first if it is not known.
pub fn connect(ide: &mut Ide, name: &str) {
    let known = {
        let d = db(&ide.env);
        let Some(c) = d.conn(name) else { return };
        if d.live.contains_key(name) {
            return;
        }
        c.kind == "sqlite" || d.passwords.contains_key(name)
    };
    if !known {
        ide.dialogs.push(Box::new(connect::Password::new(name)));
        return;
    }
    start(ide, name);
}

pub fn start(ide: &mut Ide, name: &str) {
    let launch = match launch(&ide.env) {
        Ok(l) => l,
        Err(e) => return failed(ide, name, &e),
    };
    let mut d = db(&ide.env);
    let Some(c) = d.conn(name).cloned() else { return };
    d.next += 1;
    let turn = d.next;
    let (post, who) = (ide.jobs.post(), name.to_string());
    let on = move |e: TalkEvent| {
        let who = who.clone();
        post.send(move |ide: &mut Ide| match e {
            TalkEvent::Line(l) => answer(ide, &who, &l),
            TalkEvent::Ended(words) => ended(ide, &who, turn, &words),
        });
    };
    let dir = ide.env.home.clone();
    let talk = match Talk::start(&ide.env, &launch, &dir, on) {
        Ok(t) => t,
        Err(e) => {
            drop(d);
            return failed(ide, name, &e);
        }
    };
    let live = Live {
        talk: Some(talk),
        turn,
        ..Live::default()
    };
    d.live.insert(name.into(), live);
    let mut m = c.json();
    m["op"] = json!("open");
    m["password"] = json!(d.passwords.get(name).cloned().unwrap_or_default());
    d.ask(name, What::Open, m);
}

/// Ends the connection, and with it whatever it is doing. An open transaction is asked
/// about first.
pub fn disconnect(ide: &mut Ide, name: &str) {
    let open = db(&ide.env).live.get(name).is_some_and(|l| l.tx);
    if open {
        let n = name.to_string();
        ide.dialogs.push(Box::new(Confirm {
            title: format!("Disconnect {name}?"),
            text: "Its transaction is not committed. Disconnecting rolls it back.".into(),
            button: "Disconnect".into(),
            danger: true,
            then: Box::new(move |ide| drop_conn(ide, &n)),
        }));
        return;
    }
    drop_conn(ide, name);
}

fn drop_conn(ide: &Ide, name: &str) {
    let mut d = db(&ide.env);
    d.live.remove(name);
    d.waiting.retain(|_, w| w.0 != name);
    d.queue.retain(|q| q.0 != name);
    for t in d.tabs.iter_mut().filter(|t| t.busy && t.from == name) {
        t.busy = false;
        t.error = "Stopped".into();
        t.turn += 1;
    }
}

fn failed(ide: &mut Ide, name: &str, why: &str) {
    drop_conn(ide, name);
    {
        let mut d = db(&ide.env);
        d.queue.retain(|q| q.0 != name);
        for t in d.tabs.iter_mut().filter(|t| t.from == name) {
            if t.error.is_empty() && t.rows.is_empty() {
                t.error = why.into();
            }
        }
        // Another try asks again: it may have been mistyped.
        d.passwords.remove(name);
    }
    ide.note(Tone::Error, &format!("{name} is not connected"), why);
}

fn ended(ide: &mut Ide, name: &str, turn: u64, words: &str) {
    let mine = db(&ide.env).live.get(name).is_some_and(|l| l.turn == turn);
    if mine {
        let why = if words.is_empty() {
            "The connection ended."
        } else {
            words
        };
        drop_conn(ide, name);
        ide.note(Tone::Warning, &format!("{name} is not connected any more"), why);
    }
}

fn strings(v: &Value) -> Vec<Option<String>> {
    v.as_array()
        .into_iter()
        .flatten()
        .map(|c| c.as_str().map(str::to_string))
        .collect()
}

fn answer(ide: &mut Ide, conn: &str, line: &str) {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return;
    };
    if v["id"] == "cancel" {
        // The server could not be asked to stop: the only way left is to end the connection.
        if v["error"].is_string() {
            disconnect(ide, conn);
        }
        return;
    }
    let mut d = db(&ide.env);
    let Some((name, what)) = v["id"].as_u64().and_then(|i| d.waiting.remove(&i)) else {
        return;
    };
    let error = v["error"].as_str().map(str::to_string);
    if let (Some(tx), Some(l)) = (v["tx"].as_bool(), d.live.get_mut(&name)) {
        l.tx = tx;
    }
    match what {
        What::Open => {
            if let Some(e) = error {
                drop(d);
                return failed(ide, &name, &e);
            }
            if let Some(l) = d.live.get_mut(&name) {
                l.ready = true;
                l.version = v["version"].as_str().unwrap_or_default().into();
            }
            d.ask(&name, What::Tree, json!({"op": "tree"}));
            next(&mut d, &name);
        }
        What::Tree => {
            if let Some(l) = d.live.get_mut(&name) {
                l.groups = read_tree(&v);
            }
            // Data tabs learn their keys once the tree is there.
            let groups = d.live.get(&name).map(|l| l.groups.clone()).unwrap_or_default();
            for t in d.tabs.iter_mut().filter(|t| t.from == name) {
                if let Some(s) = t.source.as_mut()
                    && let Some(i) = groups
                        .iter()
                        .find(|g| g.name == s.schema)
                        .and_then(|g| g.items.iter().find(|i| i.name == s.table))
                {
                    s.key = i.row_key();
                    s.columns.clone_from(&i.columns);
                    s.item_kind.clone_from(&i.kind);
                }
            }
            if let Some(e) = error {
                drop(d);
                ide.note(Tone::Warning, &format!("The tables of {name} were not read"), &e);
            }
        }
        What::Run { changes, tab } => {
            let statement = {
                let Some(t) = d.tab_mut(tab) else { return };
                t.busy = false;
                t.turn += 1;
                t.ms = v["ms"].as_u64().unwrap_or(0);
                t.error = error.unwrap_or_default();
                t.note = v["note"].as_str().unwrap_or_default().into();
                t.more = v["more"] == true;
                t.columns = strings(&v["columns"]).into_iter().flatten().collect();
                t.rows = v["rows"].as_array().into_iter().flatten().map(strings).collect();
                t.edits = Edits::default();
                t.statement.clone()
            };
            let well = d.tab(tab).is_some_and(|t| t.error.is_empty());
            if changes && well {
                d.ask(&name, What::Tree, json!({"op": "tree"}));
            }
            if well {
                next(&mut d, &name);
            } else if d.queue.iter().any(|q| q.1 == tab) {
                let left = d.queue.iter().filter(|q| q.1 == tab).count();
                let s = if left == 1 { "" } else { "s" };
                if let Some(t) = d.tab_mut(tab) {
                    let more = format!("\n\nIn:\n{statement}\n\n{left} statement{s} after it did not run.");
                    t.error.push_str(&more);
                }
                d.queue.retain(|q| q.1 != tab);
                next(&mut d, &name);
            }
        }
        What::Count { tab } => {
            let n = v["rows"][0][0].as_str().and_then(|s| s.parse().ok());
            if let Some(s) = d.tab_mut(tab).and_then(|t| t.source.as_mut()) {
                s.total = n;
            }
            if let Some(e) = error {
                drop(d);
                ide.note(Tone::Warning, "The rows were not counted", &e);
            }
        }
        What::Ddl { file } => {
            drop(d);
            if let Some(e) = error {
                return ide.note(Tone::Warning, "The statement was not read", &e);
            }
            let text = v["text"].as_str().unwrap_or_default();
            let made = file.parent().map_or(Ok(()), std::fs::create_dir_all);
            match made.and_then(|()| std::fs::write(&file, format!("{text}\n"))) {
                Ok(()) => {
                    // Shown afresh when it was open already.
                    ide.reload_changed();
                    ide.open(&file);
                }
                Err(e) => ide.note(Tone::Error, "The statement was not written", &e.to_string()),
            }
        }
        What::Apply { tab } => {
            if let Some(e) = error {
                drop(d);
                return ide.note(Tone::Error, "The changes were not saved", &e);
            }
            if let Some(t) = d.tab_mut(tab) {
                t.edits = Edits::default();
            }
            drop(d);
            reload(ide, tab);
        }
        What::Tx => {
            drop(d);
            if let Some(e) = error {
                ide.note(Tone::Error, "The transaction did not end", &e);
            }
        }
        What::Done { title, tab } => {
            drop(d);
            match error {
                Some(e) => ide.note(Tone::Error, &format!("{title} did not work"), &e),
                None => {
                    ide.note(Tone::Info, &title, v["note"].as_str().unwrap_or_default());
                    if let Some(t) = tab {
                        reload(ide, t);
                    }
                }
            }
        }
    }
}

pub fn refresh(ide: &Ide, name: &str) {
    db(&ide.env).ask(name, What::Tree, json!({"op": "tree"}));
}

/// Starts what waits in the queue for this connection.
fn next(d: &mut Db, name: &str) {
    if d.live.get(name).is_none_or(|l| !l.ready) {
        return;
    }
    let Some(i) = d.queue.iter().position(|q| q.0 == name) else {
        return;
    };
    let (_, tab, statement) = d.queue.remove(i);
    let limit = d.tab(tab).and_then(|t| t.source.as_ref()).map_or(LIMIT, |s| s.page);
    if let Some(t) = d.tab_mut(tab) {
        t.busy = true;
        t.statement.clone_from(&statement);
    }
    let first = sql::verb(&statement);
    // What changes the list of tables or keys.
    let kind = d.conn(name).map(|c| c.kind.clone()).unwrap_or_default();
    let changes = match kind.as_str() {
        "redis" => matches!(
            first.as_str(),
            "set" | "del" | "hset" | "lpush" | "rpush" | "sadd" | "zadd" | "flushdb" | "flushall"
        ),
        "mongodb" => statement.contains("insert") || statement.contains("drop"),
        _ => matches!(first.as_str(), "create" | "drop" | "alter" | "rename" | "comment"),
    };
    d.ask(
        name,
        What::Run { changes, tab },
        json!({"op": "run", "text": statement, "limit": limit}),
    );
}

/// Runs statements of a console one after the other, after a question if one deletes much.
pub fn run(ide: &mut Ide, name: &str, statements: Vec<String>) {
    let kind = db(&ide.env).conn(name).map(|c| (c.kind.clone(), c.read_only));
    let Some((kind, read_only)) = kind else { return };
    let risky = statements.iter().find_map(|s| Some((s, sql::danger(&kind, s)?)));
    if let Some((statement, why)) = risky.filter(|_| !read_only) {
        let short: String = statement.chars().take(300).collect();
        let (n, s) = (name.to_string(), statements.clone());
        ide.dialogs.push(Box::new(Confirm {
            title: format!("Run this on {name}?"),
            text: format!("{why}\n\n{short}"),
            button: "Run".into(),
            danger: true,
            then: Box::new(move |ide| run_now(ide, &n, s.clone())),
        }));
        return;
    }
    run_now(ide, name, statements);
}

/// Runs without asking: what deletes much was asked about already.
pub fn run_now(ide: &mut Ide, name: &str, statements: Vec<String>) {
    remember(&ide.env, name, &statements);
    {
        let mut d = db(&ide.env);
        let Some(c) = d.conn(name).cloned() else { return };
        let mine = |t: &Table| t.source.is_none() && t.from == name && !t.pinned;
        let tab = match d.tabs.iter().find(|t| mine(t)).map(|t| (t.id, t.busy)) {
            Some((_, true)) => {
                drop(d);
                return ide.note(
                    Tone::Info,
                    "One statement at a time",
                    "The last one still runs. Stop it in the Result window.",
                );
            }
            Some((id, false)) => id,
            None => d.new_tab(Table {
                title: name.into(),
                ..Table::default()
            }),
        };
        if let Some(t) = d.tab_mut(tab) {
            let (id, title, turn, pinned) = (t.id, t.title.clone(), t.turn, t.pinned);
            *t = Table {
                id,
                title,
                from: name.into(),
                kind: c.kind.clone(),
                busy: true,
                turn,
                pinned,
                ..Table::default()
            };
        }
        d.show_tab(tab);
        d.queue.retain(|q| q.1 != tab);
        d.queue
            .extend(statements.into_iter().map(|s| (name.to_string(), tab, s)));
        next(&mut d, name);
    }
    wake(ide, name);
    ide.show_window("result");
    ide.focus_editor = true;
}

/// Connects when it is not connected; what waits runs once it is.
fn wake(ide: &mut Ide, name: &str) {
    let live = db(&ide.env).live.contains_key(name);
    if !live {
        connect(ide, name);
    }
}

/// Opens a table's rows in a tab of their own, or shows the tab they are in.
/// Table data wants room for its rows, as in DataGrip: the Result window grows
/// to a good height, and a bigger one the user chose is kept.
fn show_data(ide: &mut Ide) {
    ide.show_window("result");
    ide.layout.bottom_size = ide.layout.bottom_size.max(420.0);
}

pub fn open_data(ide: &mut Ide, name: &str, schema: &str, table: &str) {
    let tab = {
        let mut d = db(&ide.env);
        let Some(c) = d.conn(name).cloned() else { return };
        let found = d
            .tabs
            .iter()
            .find(|t| {
                t.from == name
                    && t.source
                        .as_ref()
                        .is_some_and(|s| s.schema == schema && s.table == table)
            })
            .map(|t| t.id);
        if let Some(id) = found {
            d.show_tab(id);
            drop(d);
            show_data(ide);
            return;
        }
        let item = d.item(name, schema, table).cloned().unwrap_or_default();
        let source = Source {
            schema: schema.into(),
            table: table.into(),
            item_kind: item.kind.clone(),
            holds: item.holds.clone(),
            page: if c.kind == "redis" { LIMIT } else { PAGE },
            key: item.row_key(),
            columns: item.columns.clone(),
            order: kinds::first_order(&c.kind, &item),
            ..Source::default()
        };
        d.new_tab(Table {
            title: table.into(),
            from: name.into(),
            kind: c.kind.clone(),
            source: Some(source),
            ..Table::default()
        })
    };
    load(ide, tab);
    show_data(ide);
}

/// The statement that shows a data tab's page.
pub fn page_statement(t: &Table) -> Option<String> {
    let s = t.source.as_ref()?;
    Some(kinds::page(&t.kind, s))
}

/// Reads a data tab's page again. Edits that are not submitted are asked about.
pub fn reload(ide: &mut Ide, tab: u64) {
    let edited = db(&ide.env).tab(tab).is_some_and(|t| !t.edits.is_empty());
    if edited {
        ide.dialogs.push(Box::new(Confirm {
            title: "Throw the changes away?".into(),
            text: "They are not submitted. Reading the rows again forgets them.".into(),
            button: "Throw Away".into(),
            danger: true,
            then: Box::new(move |ide| {
                if let Some(t) = db(&ide.env).tab_mut(tab) {
                    t.edits = Edits::default();
                }
                load(ide, tab);
            }),
        }));
        return;
    }
    load(ide, tab);
}

fn load(ide: &mut Ide, tab: u64) {
    let name = {
        let mut d = db(&ide.env);
        let Some(t) = d.tab_mut(tab) else { return };
        if t.busy {
            return;
        }
        let Some(statement) = page_statement(t) else {
            let (from, statement) = (t.from.clone(), t.statement.clone());
            drop(d);
            if !statement.is_empty() {
                run(ide, &from, vec![statement]);
            }
            return;
        };
        t.busy = true;
        t.error.clear();
        let name = t.from.clone();
        d.queue.retain(|q| q.1 != tab);
        d.queue.push((name.clone(), tab, statement));
        next(&mut d, &name);
        name
    };
    wake(ide, &name);
}

/// Changes a data tab's place, filter or order, then reads its rows.
pub fn change(ide: &mut Ide, tab: u64, f: impl FnOnce(&mut Source)) {
    if let Some(s) = db(&ide.env).tab_mut(tab).and_then(|t| t.source.as_mut()) {
        f(s);
        s.total = None;
    }
    reload(ide, tab);
}

pub fn count(ide: &mut Ide, tab: u64) {
    let mut d = db(&ide.env);
    let Some(t) = d.tab(tab) else { return };
    let Some(s) = t.source.as_ref() else { return };
    let Some(statement) = kinds::count(&t.kind, s) else {
        return;
    };
    let name = t.from.clone();
    d.ask(
        &name,
        What::Count { tab },
        json!({"op": "run", "text": statement, "limit": 1}),
    );
}

/// The changes of a tab as the helper takes them.
pub fn changes(t: &Table) -> Vec<Value> {
    let Some(s) = &t.source else { return Vec::new() };
    let key = |row: usize| -> Map<String, Value> {
        s.key
            .iter()
            .filter_map(|k| {
                let c = t.columns.iter().position(|x| x == k)?;
                Some((k.clone(), json!(t.rows.get(row)?.get(c)?.clone())))
            })
            .collect()
    };
    let mut out = Vec::new();
    let mut rows: BTreeMap<usize, Map<String, Value>> = BTreeMap::new();
    for ((r, c), v) in &t.edits.cells {
        if t.edits.deleted.contains(r) || t.rows.get(*r).and_then(|x| x.get(*c)) == Some(v) {
            continue;
        }
        if let Some(name) = t.columns.get(*c) {
            rows.entry(*r).or_default().insert(name.clone(), json!(v));
        }
    }
    for (r, set) in rows {
        out.push(json!({"op": "update", "schema": s.schema, "table": s.table, "key": key(r), "set": set}));
    }
    for r in &t.edits.deleted {
        out.push(json!({"op": "delete", "schema": s.schema, "table": s.table, "key": key(*r)}));
    }
    for row in &t.edits.added {
        let values: Map<String, Value> = t
            .columns
            .iter()
            .zip(row)
            .filter_map(|(c, v)| match v {
                Val::Default => None,
                Val::Null => Some((c.clone(), Value::Null)),
                Val::Text(s) => Some((c.clone(), json!(s))),
            })
            .collect();
        out.push(json!({"op": "insert", "schema": s.schema, "table": s.table, "values": values}));
    }
    out
}

/// The changes as statements to read, with their values written in.
pub fn preview(t: &Table) -> String {
    let kind = t.kind.as_str();
    let lit = |v: &Value| match v.as_str() {
        None => "null".to_string(),
        Some(s) => format!("'{}'", s.replace('\'', "''")),
    };
    let name = |s: &str| kinds::quoted(kind, s);
    let mut out = String::new();
    for c in changes(t) {
        let table = kinds::full_name(
            kind,
            c["schema"].as_str().unwrap_or_default(),
            c["table"].as_str().unwrap_or_default(),
        );
        let pairs = |m: &Value, sep: &str, null_is: bool| {
            m.as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| {
                    if null_is && v.is_null() {
                        format!("{} is null", name(k))
                    } else {
                        format!("{} = {}", name(k), lit(v))
                    }
                })
                .collect::<Vec<_>>()
                .join(sep)
        };
        let line = match c["op"].as_str() {
            Some("update") => format!(
                "update {table} set {} where {};",
                pairs(&c["set"], ", ", false),
                pairs(&c["key"], " and ", true)
            ),
            Some("delete") => format!("delete from {table} where {};", pairs(&c["key"], " and ", true)),
            _ => {
                let m = c["values"].as_object().cloned().unwrap_or_default();
                if m.is_empty() {
                    format!("insert into {table} default values;")
                } else {
                    let cols: Vec<String> = m.keys().map(|k| name(k)).collect();
                    let vals: Vec<String> = m.values().map(lit).collect();
                    format!(
                        "insert into {table} ({}) values ({});",
                        cols.join(", "),
                        vals.join(", ")
                    )
                }
            }
        };
        out.push_str(&line);
        out.push('\n');
    }
    out
}

/// Sends a tab's changes, all in one transaction.
pub fn submit(ide: &mut Ide, tab: u64) {
    let mut d = db(&ide.env);
    let Some(t) = d.tab(tab) else { return };
    let list = changes(t);
    if list.is_empty() {
        if let Some(t) = d.tab_mut(tab) {
            t.edits = Edits::default();
        }
        return;
    }
    let name = t.from.clone();
    if !d.ask(&name, What::Apply { tab }, json!({"op": "apply", "changes": list})) {
        drop(d);
        ide.note(
            Tone::Warning,
            "Not connected",
            "Connect again, then submit the changes.",
        );
    }
}

pub fn set_manual(ide: &mut Ide, name: &str, manual: bool) {
    let open = {
        let mut d = db(&ide.env);
        let Some(l) = d.live.get_mut(name) else { return };
        if !manual && l.tx {
            true
        } else {
            l.manual = manual;
            d.ask(name, What::Tx, json!({"op": "mode", "manual": manual}));
            false
        }
    };
    if open {
        let n = name.to_string();
        ide.dialogs.push(Box::new(Confirm {
            title: "Commit first?".into(),
            text: "A transaction is open. Its changes are committed, then each statement is committed by itself."
                .into(),
            button: "Commit".into(),
            danger: false,
            then: Box::new(move |ide| {
                end_tx(ide, &n, true);
                set_manual(ide, &n, false);
            }),
        }));
    }
}

/// Commits, or rolls back, the open transaction.
pub fn end_tx(ide: &Ide, name: &str, commit: bool) {
    let mut d = db(&ide.env);
    let op = if commit { "commit" } else { "rollback" };
    d.ask(name, What::Tx, json!({"op": op}));
}

/// Stops what runs in a tab: the server is asked to stop the statement where it can be,
/// else the connection ends.
pub fn stop(ide: &mut Ide, tab: u64) {
    let (name, kind) = {
        let d = db(&ide.env);
        let Some(t) = d.tab(tab) else { return };
        (t.from.clone(), t.kind.clone())
    };
    if matches!(kind.as_str(), "postgresql" | "mysql" | "sqlserver" | "oracle") {
        let mut d = db(&ide.env);
        d.queue.retain(|q| q.1 != tab);
        let sent = d
            .live
            .get_mut(&name)
            .and_then(|l| l.talk.as_mut())
            .is_some_and(|t| t.send(r#"{"op":"cancel"}"#));
        if sent {
            return;
        }
    }
    // SQLite works in the helper's only thread, so nothing is heard until it ends.
    disconnect(ide, &name);
}

pub fn show_ddl(ide: &mut Ide, name: &str, schema: &str, item: &Item) {
    let file = {
        let d = db(&ide.env);
        let Some(c) = d.conn(name) else { return };
        let base = if item.kind == "function" || item.kind == "procedure" {
            format!("{schema}.{}({})", item.name, item.arguments)
        } else {
            format!("{schema}.{}", item.name)
        };
        let mut n = file_name(&base);
        n.truncate(120);
        c.folder(&ide.env, "ddl").join(format!("{n}.sql"))
    };
    show_ddl_of(ide, name, schema, &item.name, &item.kind, &item.arguments, file);
}

pub fn show_trigger(ide: &mut Ide, name: &str, schema: &str, trigger: &str) {
    let file = {
        let d = db(&ide.env);
        let Some(c) = d.conn(name) else { return };
        c.folder(&ide.env, "ddl")
            .join(format!("{}.sql", file_name(&format!("{schema}.{trigger}"))))
    };
    show_ddl_of(ide, name, schema, trigger, "trigger", "", file);
}

fn show_ddl_of(ide: &mut Ide, name: &str, schema: &str, object: &str, kind: &str, args: &str, file: PathBuf) {
    let sent = db(&ide.env).ask(
        name,
        What::Ddl { file },
        json!({"op": "ddl", "schema": schema, "name": object, "kind": kind, "arguments": args}),
    );
    if !sent {
        ide.note(Tone::Info, "Not connected", "Connect first, then ask again.");
    }
}

/// Writes all rows of a statement into a file.
pub fn export(ide: &mut Ide, name: &str, statement: &str, format: &str, file: &str, table: &str) {
    let sent = db(&ide.env).ask(
        name,
        What::Done {
            title: "Exported".into(),
            tab: None,
        },
        json!({"op": "export", "text": statement, "format": format, "file": file, "table": table}),
    );
    if !sent {
        ide.note(Tone::Info, "Not connected", "Connect first, then export.");
    }
}

/// Adds the rows of a CSV file to a table.
pub fn import(ide: &mut Ide, name: &str, schema: &str, table: &str, file: &str, header: bool) {
    let tab = {
        let d = db(&ide.env);
        d.tabs
            .iter()
            .find(|t| {
                t.from == name
                    && t.source
                        .as_ref()
                        .is_some_and(|s| s.schema == schema && s.table == table)
            })
            .map(|t| t.id)
    };
    let sent = db(&ide.env).ask(
        name,
        What::Done {
            title: "Imported".into(),
            tab,
        },
        json!({"op": "import", "file": file, "schema": schema, "table": table, "header": header}),
    );
    if !sent {
        ide.note(Tone::Info, "Not connected", "Connect first, then import.");
    }
}

/// The same, for a file without a line of names: its fields go into these columns.
pub fn import_columns(ide: &mut Ide, name: &str, schema: &str, table: &str, file: &str, columns: &[String]) {
    let sent = db(&ide.env).ask(
        name,
        What::Done {
            title: "Imported".into(),
            tab: None,
        },
        json!({"op": "import", "file": file, "schema": schema, "table": table, "header": false, "columns": columns}),
    );
    if !sent {
        ide.note(Tone::Info, "Not connected", "Connect first, then import.");
    }
}

/// Nobody gave the password.
pub fn gave_up(ide: &Ide, name: &str) {
    db(&ide.env).queue.retain(|q| q.0 != name);
    drop_conn(ide, name);
}

// ---- consoles and the files they are for -----------------------------------

/// The connection a file is for: the one it was told, its own console's, or the chosen
/// one of that kind.
fn conn_for(d: &Db, env: &Env, path: &Path) -> Option<String> {
    if let Some(n) = d.attached.get(path).filter(|n| d.conn(n).is_some()) {
        return Some(n.clone());
    }
    let ending = path.extension()?.to_str()?;
    let own = |c: &&Conn| {
        c.query_file(env) == path
            || path.starts_with(c.folder(env, "queries"))
            || path.starts_with(c.folder(env, "ddl"))
    };
    if let Some(c) = d.conns.iter().find(own) {
        return Some(c.name.clone());
    }
    let ending = if matches!(ending, "ddl" | "psql") {
        "sql"
    } else {
        ending
    };
    let fits = |c: &&Conn| kinds::of(&c.kind).ending == ending;
    let active = d.active.as_deref().and_then(|a| d.conn(a)).filter(fits);
    active.or_else(|| d.conns.iter().find(fits)).map(|c| c.name.clone())
}

/// The connection of a file, for the editor's corner.
pub fn conn_of(ide: &Ide, path: &Path) -> Option<String> {
    conn_for(&db(&ide.env), &ide.env, path)
}

/// Tells a file which connection it is for.
pub fn attach(ide: &mut Ide, path: &Path, name: &str) {
    let text = {
        let mut d = db(&ide.env);
        d.attached.insert(path.to_path_buf(), name.into());
        d.active = Some(name.into());
        let m: Map<String, Value> = d
            .attached
            .iter()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), json!(v)))
            .collect();
        serde_json::to_string_pretty(&m).unwrap_or_default()
    };
    std::fs::create_dir_all(&ide.env.config).ok();
    std::fs::write(attached_file(&ide.env), text).ok();
}

pub fn with_tree<R>(ide: &Ide, path: &Path, f: impl FnOnce(&str, &[Group]) -> R) -> Option<R> {
    let d = db(&ide.env);
    let name = conn_for(&d, &ide.env, path)?;
    let (c, l) = (d.conn(&name)?, d.live.get(&name)?);
    Some(f(&c.kind, &l.groups))
}

/// The statements to run: the selected ones, the one around the caret, or all.
fn picked(ide: &Ide, all: bool) -> Option<(PathBuf, String, Vec<String>)> {
    let e = ide.editor()?;
    let language = e.language.as_ref().map_or("", |l| l.id);
    let c = e.carets.primary();
    let rope = e.buffer.rope();
    let list = if all {
        sql::statements(language, &rope.to_string())
    } else if c.has_selection() {
        sql::statements(language, &e.buffer.slice(c.range()))
    } else {
        let s = sql::statement_at(language, &rope.to_string(), rope.char_to_byte(c.head));
        vec![s]
    };
    let list = list
        .iter()
        .map(|s| sql::without_lead(language, s))
        .filter(|s| !s.is_empty())
        .collect();
    Some((e.path.clone(), language.to_string(), list))
}

pub fn run_here(ide: &mut Ide) {
    run_file(ide, false);
}

pub fn run_all(ide: &mut Ide) {
    run_file(ide, true);
}

fn run_file(ide: &mut Ide, all: bool) {
    let Some((path, _, list)) = picked(ide, all) else {
        return;
    };
    if list.is_empty() {
        return ide.note(
            Tone::Info,
            "There is no statement here",
            "Put the caret in one and try again.",
        );
    }
    let name = conn_for(&db(&ide.env), &ide.env, &path);
    match name {
        Some(n) => run(ide, &n, list),
        None => connect::open(ide, None),
    }
}

/// Shows how the database runs the statement at the caret.
pub fn explain(ide: &mut Ide) {
    let Some((path, _, list)) = picked(ide, false) else {
        return;
    };
    let Some(statement) = list.into_iter().next() else {
        return ide.note(
            Tone::Info,
            "There is no statement here",
            "Put the caret in one and try again.",
        );
    };
    let d = db(&ide.env);
    let Some(name) = conn_for(&d, &ide.env, &path) else {
        return;
    };
    let kind = d.conn(&name).map(|c| c.kind.clone()).unwrap_or_default();
    drop(d);
    match kinds::explain(&kind, &statement) {
        Some(s) => run(ide, &name, vec![s]),
        None => ide.note(
            Tone::Info,
            "No plan here",
            "Plans are shown for PostgreSQL, MySQL and SQLite.",
        ),
    }
}

pub fn open_query(ide: &mut Ide, name: &str) {
    let file = {
        let mut d = db(&ide.env);
        d.active = Some(name.into());
        d.conn(name).map(|c| (c.query_file(&ide.env), c.kind.clone()))
    };
    let Some((path, kind)) = file else { return };
    open_console(ide, &path, &kind);
}

fn open_console(ide: &mut Ide, path: &Path, kind: &str) {
    if !path.exists() {
        let hello = match kind {
            "mongodb" => "// Ctrl+Enter runs the statement at the caret.\n",
            "redis" => "# Ctrl+Enter runs the line of the caret.\n",
            _ => "-- Ctrl+Enter runs the statement at the caret, Ctrl+Alt+Enter all of them.\n",
        };
        let made = path.parent().map_or(Ok(()), std::fs::create_dir_all);
        if let Err(e) = made.and_then(|()| std::fs::write(path, hello)) {
            return ide.note(Tone::Error, "The console was not made", &e.to_string());
        }
    }
    ide.open(path);
}

/// One more console for a connection: `console 2.sql`, `console 3.sql`…
pub fn new_console(ide: &mut Ide, name: &str) {
    let file = {
        let mut d = db(&ide.env);
        d.active = Some(name.into());
        d.conn(name).map(|c| {
            let dir = c.folder(&ide.env, "queries");
            let ending = kinds::of(&c.kind).ending;
            let path = (2..)
                .map(|i| dir.join(format!("console {i}.{ending}")))
                .find(|p| !p.exists())
                .unwrap_or_default();
            (path, c.kind.clone())
        })
    };
    if let Some((path, kind)) = file {
        open_console(ide, &path, &kind);
    }
}

pub fn new_query(ide: &mut Ide) {
    let name = db(&ide.env).active.clone();
    match name {
        Some(n) => open_query(ide, &n),
        None => connect::open(ide, None),
    }
}

// ---- history ----------------------------------------------------------------

fn history_file(env: &Env, name: &str) -> PathBuf {
    env.data.join("history").join(format!("{}.jsonl", file_name(name)))
}

/// Keeps what ran, the newest last.
fn remember(env: &Env, name: &str, statements: &[String]) {
    let file = history_file(env, name);
    let mut lines: Vec<String> = std::fs::read_to_string(&file)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    for s in statements {
        let line = json!({"t": now, "text": s}).to_string();
        // The same statement again moves to the end.
        lines.retain(|l| {
            serde_json::from_str::<Value>(l)
                .ok()
                .and_then(|v| v["text"].as_str().map(str::to_string))
                .as_deref()
                != Some(s)
        });
        lines.push(line);
    }
    let from = lines.len().saturating_sub(HISTORY);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    std::fs::write(&file, lines[from..].join("\n") + "\n").ok();
}

/// What ran on a connection, the newest first: when (seconds since 1970) and what.
pub fn history(env: &Env, name: &str) -> Vec<(u64, String)> {
    let text = std::fs::read_to_string(history_file(env, name)).unwrap_or_default();
    let mut out: Vec<(u64, String)> = text
        .lines()
        .filter_map(|l| {
            let v: Value = serde_json::from_str(l).ok()?;
            Some((v["t"].as_u64().unwrap_or(0), v["text"].as_str()?.to_string()))
        })
        .collect();
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_is_written_and_read_without_its_password() {
        let c = Conn {
            name: "Shop: test/1".into(),
            kind: "mysql".into(),
            host: "localhost".into(),
            port: 3306,
            read_only: true,
            ..Conn::default()
        };
        assert_eq!(Conn::read(&c.json()), Some(c.clone()));
        assert!(!c.json().to_string().contains("password"));
        assert_eq!(Conn::read(&json!({"name": "a", "kind": "other"})), None);
        let env = Env::new("Test");
        let f = c.query_file(&env);
        assert_eq!(f.file_name().and_then(|n| n.to_str()), Some("Shop_ test_1.sql"));
    }

    #[test]
    fn the_tree_is_read() {
        let v = json!({"groups": [{"name": "a", "items": [{"name": "t", "kind": "table",
            "columns": [{"name": "c", "type": "int", "key": true, "notNull": true}, {"name": "d", "type": "text", "default": "'x'"}],
            "indexes": [{"name": "i", "unique": true, "columns": ["d"]}],
            "keys": [{"name": "f", "columns": ["c"], "refSchema": "a", "refTable": "u", "refColumns": ["id"]}],
            "triggers": ["g"]}]}]});
        let t = read_tree(&v);
        let i = &t[0].items[0];
        assert!(i.columns[0].key && i.columns[0].not_null);
        assert_eq!(i.columns[1].default.as_deref(), Some("'x'"));
        assert_eq!(i.keys[0].ref_table, "u");
        assert_eq!(i.triggers, ["g"]);
        assert_eq!(i.row_key(), ["c"]);
        assert!(read_tree(&json!({})).is_empty());
    }

    #[test]
    fn a_unique_index_of_columns_never_null_finds_rows() {
        let col = |n: &str, not_null: bool| Column {
            name: n.into(),
            not_null,
            ..Column::default()
        };
        let mut i = Item {
            name: "t".into(),
            kind: "table".into(),
            columns: vec![col("a", true), col("b", false)],
            indexes: vec![Index {
                name: "u".into(),
                unique: true,
                columns: vec!["b".into()],
                ..Index::default()
            }],
            ..Item::default()
        };
        assert!(i.row_key().is_empty(), "b may be null");
        i.indexes[0].columns = vec!["a".into()];
        assert_eq!(i.row_key(), ["a"]);
    }

    fn data() -> Table {
        let c = |s: &str| Some(s.to_string());
        Table {
            kind: "postgresql".into(),
            columns: vec!["id".into(), "name".into(), "note".into()],
            rows: vec![vec![c("1"), c("Ann"), None], vec![c("2"), c("Bob"), c("x")]],
            source: Some(Source {
                schema: "shop".into(),
                table: "users".into(),
                item_kind: "table".into(),
                key: vec!["id".into()],
                ..Source::default()
            }),
            ..Table::default()
        }
    }

    #[test]
    fn edits_become_changes_and_statements() {
        let mut t = data();
        assert!(t.editable(false));
        assert!(!t.editable(true), "read-only connections are not edited");
        t.edits.cells.insert((0, 1), Some("Anna".into()));
        t.edits.cells.insert((0, 2), Some("tea".into()));
        // The same value as before is no change.
        t.edits.cells.insert((1, 1), Some("Bob".into()));
        t.edits.deleted.insert(1);
        t.edits
            .added
            .push(vec![Val::Default, Val::Text("Cy's".into()), Val::Null]);
        let list = changes(&t);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0]["op"], "update");
        assert_eq!(list[0]["key"]["id"], "1");
        assert_eq!(list[0]["set"]["name"], "Anna");
        assert_eq!(list[0]["set"]["note"], "tea");
        assert_eq!(list[1]["op"], "delete");
        assert_eq!(list[2]["values"], json!({"name": "Cy's", "note": null}));
        assert_eq!(
            preview(&t),
            "update shop.users set name = 'Anna', note = 'tea' where id = '1';\n\
             delete from shop.users where id = '2';\n\
             insert into shop.users (name, note) values ('Cy''s', null);\n"
        );
        assert_eq!(t.edits.count(), 3);
        assert_eq!(t.value(0, 1), Some("Anna"));
    }

    #[test]
    fn tables_without_a_key_or_with_a_binary_key_are_not_edited() {
        let mut t = data();
        t.source.as_mut().expect("is there").key.clear();
        assert!(!t.editable(false));
        let mut t = data();
        if let Some(s) = t.source.as_mut() {
            s.columns = vec![Column {
                name: "id".into(),
                kind: "bytea".into(),
                ..Column::default()
            }];
        }
        assert!(!t.editable(false));
        let mut t = data();
        t.source.as_mut().expect("is there").item_kind = "view".into();
        assert!(!t.editable(false));
    }
}
