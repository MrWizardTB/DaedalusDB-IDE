//! The Database Explorer: connections, their schemas, and in each the tables, views,
//! routines and sequences; a table opens to its columns, indexes, foreign keys and
//! triggers. A field at the top finds objects by name.

use std::collections::HashSet;

use daedalus_ui::dialogs::Confirm;
use daedalus_ui::egui::{Align2, Id, ScrollArea, Ui, pos2};
use daedalus_ui::ext::{Side, ToolWindow};
use daedalus_ui::ide::Ide;
use daedalus_ui::widgets::{empty_action, field, icon_button, menu_item, menu_line, row, text};
use daedalus_ui::{icons, theme};

use crate::state::{self, Conn, Group, Item, db};
use crate::{connect, dialogs, kinds};

pub const ICONS: &[(&str, &[u8])] = &[
    ("db-table", include_bytes!("../assets/icons/db-table.svg")),
    ("db-view", include_bytes!("../assets/icons/db-view.svg")),
    ("db-column", include_bytes!("../assets/icons/db-column.svg")),
    ("db-key", include_bytes!("../assets/icons/db-key.svg")),
    ("db-index", include_bytes!("../assets/icons/db-index.svg")),
    ("db-fk", include_bytes!("../assets/icons/db-fk.svg")),
    ("db-function", include_bytes!("../assets/icons/db-function.svg")),
    ("db-procedure", include_bytes!("../assets/icons/db-procedure.svg")),
    ("db-sequence", include_bytes!("../assets/icons/db-sequence.svg")),
    ("db-trigger", include_bytes!("../assets/icons/db-trigger.svg")),
    ("db-schema", include_bytes!("../assets/icons/db-schema.svg")),
];

#[derive(Default)]
pub struct Databases {
    open: HashSet<String>,
    /// Connections that opened by themselves once they were there.
    shown: HashSet<String>,
    find: String,
}

/// What to do after the lists are let go.
enum Do {
    Connect(String),
    Disconnect(String),
    Query(String),
    Console(String),
    Refresh(String),
    Edit(String),
    Remove(String),
    Choose(String),
    Data(String, String, String),
    Ddl(String, String, Item),
    Trigger(String, String, String),
    Run(String, Vec<String>, String),
    Create(String, String),
    Export(String, String, String),
    Import(String, String, String),
    History(String),
    Manual(String, bool),
}

struct Line<'a> {
    depth: f32,
    icon: &'a str,
    /// Its icon has its own colours.
    colored: bool,
    tint: Option<daedalus_ui::egui::Color32>,
    name: &'a str,
    more: &'a str,
    /// `None` without an arrow.
    open: Option<bool>,
    selected: bool,
}

impl<'a> Line<'a> {
    fn new(depth: f32, icon: &'a str, name: &'a str) -> Self {
        Self {
            depth,
            icon,
            colored: false,
            tint: None,
            name,
            more: "",
            open: None,
            selected: false,
        }
    }
}

fn line(ui: &mut Ui, l: &Line) -> daedalus_ui::egui::Response {
    let p = theme::p();
    let (r, resp) = row(ui, 24.0, l.selected, l.name);
    if !ui.is_rect_visible(r) {
        return resp;
    }
    let x = r.left() + 14.0 + l.depth * 16.0;
    let y = r.center().y;
    if let Some(open) = l.open {
        let arrow = if open { "chevron-down" } else { "chevron-right" };
        icons::mono(ui.painter(), arrow, pos2(x, y), 14.0, p.dim);
    }
    if l.colored {
        icons::color(ui.painter(), l.icon, pos2(x + 18.0, y), 15.0, p.text);
    } else {
        icons::mono(ui.painter(), l.icon, pos2(x + 18.0, y), 14.0, l.tint.unwrap_or(p.dim));
    }
    let at = pos2(x + 32.0, y);
    let width = r.right() - at.x - 8.0;
    let used = text(
        ui.painter(),
        at,
        Align2::LEFT_CENTER,
        l.name,
        theme::ui(13.0),
        p.text,
        width,
    );
    let left = width - used.width() - 8.0;
    if !l.more.is_empty() && left > 20.0 {
        let at = pos2(used.right() + 8.0, y);
        text(
            ui.painter(),
            at,
            Align2::LEFT_CENTER,
            l.more,
            theme::ui(12.0),
            p.dim,
            left,
        );
    }
    resp
}

/// The folders of a schema, in DataGrip's order.
const FOLDERS: &[(&str, &[&str])] = &[
    ("tables", &["table", "foreign table", "collection", "key"]),
    ("views", &["view", "materialized view"]),
    ("routines", &["function", "procedure"]),
    ("sequences", &["sequence"]),
];

fn icon_of(i: &Item) -> &'static str {
    match i.kind.as_str() {
        "view" | "materialized view" => "db-view",
        "function" => "db-function",
        "procedure" => "db-procedure",
        "sequence" => "db-sequence",
        "key" => "keyword",
        _ => "db-table",
    }
}

/// What a column is, after its name.
fn column_more(c: &state::Column) -> String {
    let mut s = c.kind.clone();
    if c.not_null && !c.key {
        s.push_str(" not null");
    }
    if let Some(d) = &c.default {
        let d: String = d.chars().take(40).collect();
        s.push_str(&format!(" = {d}"));
    }
    s
}

impl Databases {
    fn arrow(&mut self, key: &str) {
        if !self.open.remove(key) {
            self.open.insert(key.into());
        }
    }

    fn found(&self, name: &str) -> bool {
        self.find.is_empty() || name.to_lowercase().contains(&self.find.to_lowercase())
    }

    fn group_items<'a>(&self, g: &'a Group, kinds_of: &[&str]) -> Vec<&'a Item> {
        g.items
            .iter()
            .filter(|i| kinds_of.contains(&i.kind.as_str()) && self.found(&i.name))
            .collect()
    }

    /// A table, view or routine, and what is in it.
    fn item(&mut self, ui: &mut Ui, c: &Conn, group: &str, depth: f32, i: &Item, act: &mut Option<Do>) {
        let (conn, kind) = (c.name.as_str(), c.kind.as_str());
        let key = format!("{conn}\n{group}\n{}\n{}", i.name, i.arguments);
        let has_inside = !i.columns.is_empty() || !i.indexes.is_empty();
        let open = self.open.contains(&key) && has_inside;
        let label = if i.arguments.is_empty() || !matches!(i.kind.as_str(), "function" | "procedure") {
            i.name.clone()
        } else {
            format!("{}({})", i.name, i.arguments)
        };
        let more = match i.kind.as_str() {
            "key" => i.holds.clone(),
            "materialized view" => "materialized".into(),
            "foreign table" => "foreign".into(),
            _ => String::new(),
        };
        let l = Line {
            open: has_inside.then_some(open),
            more: &more,
            ..Line::new(depth, icon_of(i), &label)
        };
        let tip = if i.has_rows() {
            "Double-click opens its data"
        } else {
            "Double-click shows the statement that makes it"
        };
        let resp = line(ui, &l).on_hover_text(tip);
        let sql = c.sql();
        let full = kinds::full_name(kind, group, &i.name);
        let data = || Do::Data(conn.into(), group.into(), i.name.clone());
        let ddl = || Do::Ddl(conn.into(), group.into(), i.clone());
        resp.context_menu(|ui| {
            let mut item = |ui: &mut Ui, icon: &str, label: &str, then: Do| {
                if menu_item(ui, icon, label, "", true).clicked() {
                    *act = Some(then);
                    ui.close();
                }
            };
            if i.has_rows() {
                item(ui, "list", "Open Data", data());
            }
            if sql && i.kind != "key" && i.kind != "collection" {
                item(ui, "code-review", "Show DDL", ddl());
            }
            if i.has_rows() {
                item(
                    ui,
                    "save",
                    "Export Data…",
                    Do::Export(conn.into(), group.into(), i.name.clone()),
                );
            }
            if i.kind == "table" && sql && !c.read_only {
                item(
                    ui,
                    "insert",
                    "Import Data from CSV…",
                    Do::Import(conn.into(), group.into(), i.name.clone()),
                );
            }
            menu_line(ui);
            if menu_item(ui, "copy", "Copy Name", "", true).clicked() {
                ui.copy_text(kinds::quoted(kind, &i.name));
                ui.close();
            }
            if sql && i.has_rows() && menu_item(ui, "copy", "Copy SELECT Statement", "", true).clicked() {
                let cols: Vec<String> = i.columns.iter().map(|x| kinds::quoted(kind, &x.name)).collect();
                let cols = if cols.is_empty() { "*".into() } else { cols.join(", ") };
                ui.copy_text(format!("select {cols}\nfrom {full};"));
                ui.close();
            }
            if sql && !c.read_only {
                menu_line(ui);
                if i.kind == "table" {
                    let truncate = if kind == "sqlite" {
                        format!("delete from {full}")
                    } else {
                        format!("truncate table {full}")
                    };
                    item(
                        ui,
                        "delete",
                        "Truncate…",
                        Do::Run(conn.into(), vec![truncate], format!("Delete every row of {}?", i.name)),
                    );
                }
                let what = match i.kind.as_str() {
                    "materialized view" => "materialized view",
                    "foreign table" => "foreign table",
                    k => k,
                };
                let target = if matches!(i.kind.as_str(), "function" | "procedure") && kind == "postgresql" {
                    format!("{full}({})", i.arguments)
                } else {
                    full.clone()
                };
                item(
                    ui,
                    "delete",
                    "Drop…",
                    Do::Run(
                        conn.into(),
                        vec![format!("drop {what} {target}")],
                        format!("Drop {what} {}?", i.name),
                    ),
                );
            }
        });
        if resp.double_clicked() {
            *act = Some(if i.has_rows() { data() } else { ddl() });
        } else if resp.clicked() && has_inside {
            self.arrow(&key);
        }
        if !open {
            return;
        }
        let d = depth + 1.0;
        let fk_cols: HashSet<&str> = i
            .keys
            .iter()
            .flat_map(|k| k.columns.iter().map(String::as_str))
            .collect();
        for col in &i.columns {
            let more = column_more(col);
            let (icon, tint) = if col.key {
                ("db-key", Some(theme::p().yellow))
            } else if fk_cols.contains(col.name.as_str()) {
                ("db-fk", Some(theme::p().blue))
            } else {
                ("db-column", None)
            };
            let l = Line {
                tint,
                more: &more,
                ..Line::new(d, icon, &col.name)
            };
            line(ui, &l).context_menu(|ui| {
                if menu_item(ui, "copy", "Copy Name", "", true).clicked() {
                    ui.copy_text(kinds::quoted(kind, &col.name));
                    ui.close();
                }
            });
        }
        let folder = |me: &mut Self, ui: &mut Ui, name: &str, n: usize| -> bool {
            let k = format!("{key}\n{name}");
            let open = me.open.contains(&k);
            let more = n.to_string();
            let l = Line {
                open: Some(open),
                more: &more,
                ..Line::new(d, "folder", name)
            };
            if line(ui, &l).clicked() {
                me.arrow(&k);
            }
            open
        };
        if !i.indexes.is_empty() && folder(self, ui, "indexes", i.indexes.len()) {
            for x in &i.indexes {
                let mut more = x.columns.join(", ");
                if x.primary {
                    more = format!("primary key ({more})");
                } else if x.unique {
                    more = format!("unique ({more})");
                }
                let tint = x.primary.then_some(theme::p().yellow);
                let icon = if x.primary { "db-key" } else { "db-index" };
                line(
                    ui,
                    &Line {
                        tint,
                        more: &more,
                        ..Line::new(d + 1.0, icon, &x.name)
                    },
                );
            }
        }
        if !i.keys.is_empty() && folder(self, ui, "foreign keys", i.keys.len()) {
            for k in &i.keys {
                let more = format!(
                    "({}) → {}({})",
                    k.columns.join(", "),
                    k.ref_table,
                    k.ref_columns.join(", ")
                );
                let resp = line(
                    ui,
                    &Line {
                        tint: Some(theme::p().blue),
                        more: &more,
                        ..Line::new(d + 1.0, "db-fk", &k.name)
                    },
                )
                .on_hover_text("Double-click opens the table it points to");
                if resp.double_clicked() {
                    *act = Some(Do::Data(conn.into(), k.ref_schema.clone(), k.ref_table.clone()));
                }
            }
        }
        if !i.triggers.is_empty() && folder(self, ui, "triggers", i.triggers.len()) {
            for t in &i.triggers {
                let resp = line(ui, &Line::new(d + 1.0, "db-trigger", t)).on_hover_text("Double-click shows it");
                if resp.double_clicked() {
                    *act = Some(Do::Trigger(conn.into(), group.into(), t.clone()));
                }
            }
        }
    }

    fn schema(&mut self, ui: &mut Ui, c: &Conn, g: &Group, depth: f32, act: &mut Option<Do>) {
        // Documents and keys are not sorted into folders.
        if !c.sql() {
            let items: Vec<&Item> = g.items.iter().filter(|i| self.found(&i.name)).take(2000).collect();
            for i in items {
                self.item(ui, c, &g.name, depth, i, act);
            }
            return;
        }
        for (name, of) in FOLDERS {
            let items = self.group_items(g, of);
            if items.is_empty() {
                continue;
            }
            let key = format!("{}\n{}\n{name}", c.name, g.name);
            // Tables are open from the start; while finding, everything is.
            let open = !self.find.is_empty() || (self.open.contains(&key) != (*name == "tables"));
            let more = items.len().to_string();
            let l = Line {
                open: Some(open),
                more: &more,
                ..Line::new(depth, "folder", name)
            };
            let resp = line(ui, &l);
            if *name == "tables" && !c.read_only {
                resp.context_menu(|ui| {
                    if menu_item(ui, "add", "New Table…", "", true).clicked() {
                        *act = Some(Do::Create(c.name.clone(), g.name.clone()));
                        ui.close();
                    }
                });
            }
            if resp.clicked() {
                self.arrow(&key);
            }
            if open {
                for i in items.into_iter().take(2000) {
                    self.item(ui, c, &g.name, depth + 1.0, i, act);
                }
            }
        }
    }
}

impl ToolWindow for Databases {
    fn id(&self) -> &'static str {
        "database"
    }
    fn title(&self) -> &'static str {
        "Database Explorer"
    }
    fn icon(&self) -> &'static str {
        "database"
    }
    fn side(&self) -> Side {
        Side::Left
    }
    fn header(&mut self, ui: &mut Ui, ide: &mut Ide) {
        if icon_button(ui, "add", "Connect to a database", false).clicked() {
            connect::open(ide, None);
        }
        let active = db(&ide.env).active.clone();
        if let Some(a) = active {
            if icon_button(ui, "terminal", &format!("Open the console of {a}"), false).clicked() {
                state::open_query(ide, &a);
            }
            if icon_button(ui, "refresh", "Read the schema again", false).clicked() {
                state::refresh(ide, &a);
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui, ide: &mut Ide) {
        let d = db(&ide.env);
        if d.conns.is_empty() {
            drop(d);
            if empty_action(
                ui,
                "No database yet",
                "PostgreSQL, MySQL, SQLite, SQL Server, Oracle, MongoDB and Redis.",
                "Connect to Database…",
            ) {
                connect::open(ide, None);
            }
            return;
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            let w = ui.available_width() - 8.0;
            field(
                ui,
                Id::unique("database find"),
                &mut self.find,
                "Find a table, view or routine",
                w,
            );
        });
        ui.add_space(4.0);
        let mut act = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for c in &d.conns {
                let live = d.live.get(&c.name);
                if live.is_some_and(|l| !l.groups.is_empty()) && self.shown.insert(c.name.clone()) {
                    self.open.insert(c.name.clone());
                } else if live.is_none() {
                    self.shown.remove(&c.name);
                }
                let k = kinds::of(&c.kind);
                let more = match live {
                    None => "not connected".into(),
                    Some(l) if !l.ready => "connecting…".into(),
                    Some(l) => {
                        let mut s = format!("{} {}", k.name, l.version);
                        if c.read_only {
                            s.push_str(", only reads");
                        }
                        if l.tx {
                            s.push_str(", transaction open");
                        } else if l.manual {
                            s.push_str(", manual commit");
                        }
                        s
                    }
                };
                let open = (self.open.contains(&c.name) || !self.find.is_empty()) && live.is_some();
                let l = Line {
                    colored: true,
                    more: &more,
                    open: live.map(|_| open),
                    selected: d.active.as_ref() == Some(&c.name),
                    ..Line::new(0.0, k.icon, &c.name)
                };
                let resp = line(ui, &l);
                resp.context_menu(|ui| {
                    let mut item = |ui: &mut Ui, icon: &str, label: &str, then: Do| {
                        if menu_item(ui, icon, label, "", true).clicked() {
                            act = Some(then);
                            ui.close();
                        }
                    };
                    let n = || c.name.clone();
                    if let Some(l) = live {
                        item(ui, "terminal", "Open Console", Do::Query(n()));
                        item(ui, "file", "New Console", Do::Console(n()));
                        item(ui, "clock", "Query History…", Do::History(n()));
                        item(ui, "refresh", "Read the Schema Again", Do::Refresh(n()));
                        if c.sql() && c.kind != "redis" {
                            let label = if l.manual {
                                "Commit Each Statement (Auto)"
                            } else {
                                "Commit by Hand (Manual)"
                            };
                            item(ui, "commit", label, Do::Manual(n(), !l.manual));
                        }
                        if c.sql() && !c.read_only {
                            let schema = l.groups.first().map(|g| g.name.clone()).unwrap_or_default();
                            item(ui, "add", "New Table…", Do::Create(n(), schema));
                        }
                        item(ui, "stop", "Disconnect", Do::Disconnect(n()));
                    } else {
                        item(ui, "play", "Connect", Do::Connect(n()));
                        item(ui, "terminal", "Open Console", Do::Query(n()));
                        item(ui, "clock", "Query History…", Do::History(n()));
                    }
                    menu_line(ui);
                    item(ui, "settings", "Properties…", Do::Edit(n()));
                    item(ui, "delete", "Remove…", Do::Remove(n()));
                });
                if resp.double_clicked() && live.is_none() {
                    act = Some(Do::Connect(c.name.clone()));
                } else if resp.clicked() {
                    if live.is_some() && d.active.as_ref() == Some(&c.name) {
                        self.arrow(&c.name);
                    }
                    act = Some(Do::Choose(c.name.clone()));
                }
                let Some(live) = live.filter(|_| open) else { continue };
                let one = live.groups.len() == 1;
                for g in &live.groups {
                    let key = format!("{}\n{}", c.name, g.name);
                    // The first schema is the one most people work in.
                    let first = live.groups.first().is_some_and(|f| f.name == g.name);
                    let finding = !self.find.is_empty();
                    if finding && !g.items.iter().any(|i| self.found(&i.name)) {
                        continue;
                    }
                    let open = one || finding || (self.open.contains(&key) != first);
                    if !one {
                        let more = g.items.iter().filter(|i| i.has_rows()).count().to_string();
                        let l = Line {
                            open: Some(open),
                            more: &more,
                            ..Line::new(1.0, "db-schema", &g.name)
                        };
                        let resp = line(ui, &l);
                        if c.sql() && !c.read_only {
                            resp.context_menu(|ui| {
                                if menu_item(ui, "add", "New Table…", "", true).clicked() {
                                    act = Some(Do::Create(c.name.clone(), g.name.clone()));
                                    ui.close();
                                }
                            });
                        }
                        if resp.clicked() {
                            self.arrow(&key);
                        }
                    }
                    if open {
                        let depth = if one { 1.0 } else { 2.0 };
                        self.schema(ui, c, g, depth, &mut act);
                    }
                }
            }
        });
        drop(d);
        match act {
            Some(Do::Connect(n)) => state::connect(ide, &n),
            Some(Do::Disconnect(n)) => state::disconnect(ide, &n),
            Some(Do::Query(n)) => state::open_query(ide, &n),
            Some(Do::Console(n)) => state::new_console(ide, &n),
            Some(Do::Refresh(n)) => state::refresh(ide, &n),
            Some(Do::Edit(n)) => connect::open(ide, Some(&n)),
            Some(Do::Choose(n)) => db(&ide.env).active = Some(n),
            Some(Do::Data(n, s, t)) => state::open_data(ide, &n, &s, &t),
            Some(Do::Ddl(n, s, i)) => state::show_ddl(ide, &n, &s, &i),
            Some(Do::Trigger(n, s, t)) => state::show_trigger(ide, &n, &s, &t),
            Some(Do::Run(n, statements, title)) => {
                let text = statements.join(";\n");
                ide.dialogs.push(Box::new(Confirm {
                    title,
                    text: format!("{text};\n\nThis cannot be undone."),
                    button: "Run".into(),
                    danger: true,
                    then: Box::new(move |ide| state::run_now(ide, &n, statements.clone())),
                }));
            }
            Some(Do::Create(n, s)) => dialogs::create_table(ide, &n, &s),
            Some(Do::Export(n, s, t)) => dialogs::export_table(ide, &n, &s, &t),
            Some(Do::Import(n, s, t)) => dialogs::import(ide, &n, &s, &t),
            Some(Do::History(n)) => dialogs::history(ide, &n),
            Some(Do::Manual(n, on)) => state::set_manual(ide, &n, on),
            Some(Do::Remove(n)) => ide.dialogs.push(Box::new(Confirm {
                title: format!("Remove {n} from the list?"),
                text: "The database itself stays as it is.".into(),
                button: "Remove".into(),
                danger: true,
                then: Box::new(move |ide| state::remove(ide, &n)),
            })),
            None => {}
        }
    }
}
