//! Dialogs of the Database plugin: exporting rows to a file, importing a CSV file into a
//! table, making a table, and the history of what ran.

use std::path::{Path, PathBuf};

use daedalus_ui::dialogs::{Folder, buttons, error, focus_once, modal, name_label};
use daedalus_ui::egui::{Id, Label, RichText, ScrollArea, Ui};
use daedalus_ui::ext::Dialog;
use daedalus_ui::ide::{Ide, Tone};
use daedalus_ui::widgets::{Look, button, check, code_field, dropdown, field, icon_button, row, text};
use daedalus_ui::{egui, theme};

use crate::kinds;
use crate::state::{self, db};

fn labeled(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        name_label(ui, label);
        add(ui);
    });
}

/// Where a file goes first: the project's folder, else the home folder.
fn place(ide: &Ide) -> PathBuf {
    ide.project
        .as_ref()
        .map_or_else(|| ide.env.home.clone(), |p| p.root.clone())
}

// ---- export -----------------------------------------------------------------

const FORMATS: &[(&str, &str, &str)] = &[
    ("csv", "CSV", "csv"),
    ("tsv", "TSV", "tsv"),
    ("json", "JSON", "json"),
    ("sql", "SQL INSERT statements", "sql"),
    ("markdown", "Markdown table", "md"),
];

pub struct Export {
    conn: String,
    statement: String,
    /// The table the INSERT statements are for.
    table: String,
    format: usize,
    file: String,
    error: String,
}

impl Export {
    fn ending(&self) -> &'static str {
        FORMATS[self.format].2
    }

    /// The file name follows the format until it is changed by hand.
    fn set_format(&mut self, i: usize) {
        let old = self.ending();
        self.format = i;
        if let Some(stem) = self.file.strip_suffix(&format!(".{old}")) {
            self.file = format!("{stem}.{}", self.ending());
        }
    }
}

fn open_export(ide: &mut Ide, conn: &str, statement: String, table: &str) {
    let name = if table.is_empty() { "result" } else { table };
    let file = place(ide).join(format!("{name}.csv")).to_string_lossy().into_owned();
    ide.dialogs.push(Box::new(Export {
        conn: conn.into(),
        statement,
        table: table.into(),
        format: 0,
        file,
        error: String::new(),
    }));
}

/// All rows of a table, with no filter.
pub fn export_table(ide: &mut Ide, conn: &str, schema: &str, table: &str) {
    let kind = db(&ide.env).conn(conn).map(|c| c.kind.clone()).unwrap_or_default();
    let item = db(&ide.env).item(conn, schema, table).cloned().unwrap_or_default();
    let s = state::Source {
        schema: schema.into(),
        table: table.into(),
        holds: item.holds,
        ..state::Source::default()
    };
    open_export(ide, conn, kinds::everything(&kind, &s), table);
}

/// All rows of a tab: its table's with the filter and order, or its statement's.
pub fn export_tab(ide: &mut Ide, tab: u64) {
    let found = {
        let d = db(&ide.env);
        d.tab(tab).map(|t| {
            let statement = t
                .source
                .as_ref()
                .map_or_else(|| t.statement.clone(), |s| kinds::everything(&t.kind, s));
            let table = t.source.as_ref().map(|s| s.table.clone()).unwrap_or_default();
            (t.from.clone(), t.kind.clone(), statement, table)
        })
    };
    let Some((conn, kind, statement, table)) = found else {
        return;
    };
    if !kinds::only_reads(&kind, &statement) {
        return ide.note(
            Tone::Info,
            "Only results of reading statements are exported",
            "Exporting runs the statement again, and this one changes data.",
        );
    }
    open_export(ide, &conn, statement, &table);
}

impl Dialog for Export {
    fn show(&mut self, ui: &mut Ui, ide: &mut Ide) -> bool {
        let mut done = false;
        let mut cancel = false;
        let mut browse = false;
        let keep = modal(ui, "export data", 520.0, "Export Data", |ui| {
            let names: Vec<String> = FORMATS.iter().map(|f| f.1.to_string()).collect();
            labeled(ui, "Format", |ui| {
                if let Some(i) = dropdown(ui, Id::unique("export format"), FORMATS[self.format].1, &names, 500.0) {
                    self.set_format(i);
                }
            });
            labeled(ui, "File", |ui| {
                ui.horizontal(|ui| {
                    field(ui, Id::unique("export file"), &mut self.file, "", 462.0);
                    browse = icon_button(ui, "folder-open", "Choose the folder", false).clicked();
                });
            });
            let short: String = self.statement.chars().take(160).collect();
            ui.label(
                RichText::new(format!("Every row of: {short}"))
                    .font(theme::mono(11.5))
                    .color(theme::p().dim),
            );
            error(ui, &self.error);
            buttons(ui, |ui| {
                done = button(ui, "Export", Look::Main).clicked() || daedalus_ui::dialogs::entered(ui);
                cancel = button(ui, "Cancel", Look::Plain).clicked();
            });
        });
        if browse {
            let from = Path::new(&self.file)
                .parent()
                .map_or_else(|| place(ide), Path::to_path_buf);
            let name = Path::new(&self.file)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let me = Export {
                conn: self.conn.clone(),
                statement: self.statement.clone(),
                table: self.table.clone(),
                format: self.format,
                file: self.file.clone(),
                error: String::new(),
            };
            let back = std::rc::Rc::new(std::cell::RefCell::new(Some(me)));
            let b2 = back.clone();
            ide.dialogs.push(Box::new(
                Folder::new("Export to Folder", "Choose", &from, move |ide, dir| {
                    if let Some(mut e) = back.borrow_mut().take() {
                        e.file = Path::new(dir).join(&name).to_string_lossy().into_owned();
                        ide.dialogs.push(Box::new(e));
                    }
                })
                .on_cancel(move |ide| {
                    if let Some(e) = b2.borrow_mut().take() {
                        ide.dialogs.push(Box::new(e));
                    }
                }),
            ));
            return false;
        }
        if done {
            let file = self.file.trim();
            let dir_ok = Path::new(file).parent().is_some_and(Path::is_dir);
            if file.is_empty() || !dir_ok {
                self.error = "Choose a file in a folder that is there.".into();
                return true;
            }
            state::export(
                ide,
                &self.conn,
                &self.statement,
                FORMATS[self.format].0,
                file,
                &self.table,
            );
            return false;
        }
        keep && !cancel
    }
}

// ---- import -----------------------------------------------------------------

pub struct Import {
    conn: String,
    schema: String,
    table: String,
    file: String,
    header: bool,
    columns: Vec<String>,
}

pub fn import(ide: &mut Ide, conn: &str, schema: &str, table: &str) {
    let columns: Vec<String> = db(&ide.env)
        .item(conn, schema, table)
        .map(|i| i.columns.iter().map(|c| c.name.clone()).collect())
        .unwrap_or_default();
    let (conn, schema, table) = (conn.to_string(), schema.to_string(), table.to_string());
    let from = place(ide);
    ide.dialogs.push(Box::new(Folder::file(
        "Import from CSV",
        "Choose",
        &from,
        ".csv",
        move |ide, file| {
            ide.dialogs.push(Box::new(Import {
                conn: conn.clone(),
                schema: schema.clone(),
                table: table.clone(),
                file: file.into(),
                header: true,
                columns: columns.clone(),
            }));
        },
    )));
}

pub fn import_tab(ide: &mut Ide, tab: u64) {
    let found = db(&ide.env).tab(tab).and_then(|t| {
        Some((
            t.from.clone(),
            t.source.as_ref()?.schema.clone(),
            t.source.as_ref()?.table.clone(),
        ))
    });
    if let Some((c, s, t)) = found {
        import(ide, &c, &s, &t);
    }
}

/// The first line of a CSV file, split.
fn header_of(file: &str) -> Vec<String> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let first = text.trim_start_matches('\u{feff}').lines().next().unwrap_or_default();
    let sep = if !first.contains(',') && first.contains('\t') {
        '\t'
    } else {
        ','
    };
    first
        .split(sep)
        .map(|s| s.trim().trim_matches('"').to_string())
        .collect()
}

impl Dialog for Import {
    fn show(&mut self, ui: &mut Ui, ide: &mut Ide) -> bool {
        let mut done = false;
        let mut cancel = false;
        let head = header_of(&self.file);
        let unknown: Vec<&String> = head.iter().filter(|h| !self.columns.contains(h)).collect();
        let keep = modal(ui, "import data", 560.0, &format!("Import into {}", self.table), |ui| {
            ui.label(RichText::new(&self.file).font(theme::mono(12.0)));
            check(ui, &mut self.header, "The first line names the columns");
            let p = theme::p();
            if self.header {
                ui.label(RichText::new(format!("Columns: {}", head.join(", "))).color(p.dim));
                if !unknown.is_empty() && !self.columns.is_empty() {
                    let names: Vec<&str> = unknown.iter().map(|s| s.as_str()).collect();
                    ui.label(RichText::new(format!("Not in {}: {}", self.table, names.join(", "))).color(p.red));
                }
            } else {
                ui.label(
                    RichText::new(format!(
                        "Fields go into the table's columns in their order: {}",
                        self.columns.join(", ")
                    ))
                    .color(p.dim),
                );
            }
            let preview: String = std::fs::read_to_string(&self.file)
                .unwrap_or_default()
                .lines()
                .take(6)
                .collect::<Vec<_>>()
                .join("\n");
            ui.add(Label::new(RichText::new(preview).font(theme::mono(11.5))).wrap());
            ui.label(RichText::new("All rows are added in one transaction; empty fields are null.").color(p.dim));
            buttons(ui, |ui| {
                let ok = !self.header || unknown.is_empty() || self.columns.is_empty();
                ui.add_enabled_ui(ok, |ui| {
                    done = button(ui, "Import", Look::Main).clicked() || (ok && daedalus_ui::dialogs::entered(ui));
                });
                cancel = button(ui, "Cancel", Look::Plain).clicked();
            });
        });
        if done {
            if self.header {
                state::import(ide, &self.conn, &self.schema, &self.table, &self.file, true);
            } else {
                state::import_columns(ide, &self.conn, &self.schema, &self.table, &self.file, &self.columns);
            }
            return false;
        }
        keep && !cancel
    }
}

// ---- a new table --------------------------------------------------------------

#[derive(Clone, Default)]
struct ColumnDef {
    name: String,
    kind: String,
    not_null: bool,
    key: bool,
    default: String,
}

pub struct CreateTable {
    conn: String,
    kind: String,
    schema: String,
    name: String,
    columns: Vec<ColumnDef>,
    first: bool,
}

/// Types offered for a new column, the first for a key.
fn types(kind: &str) -> &'static [&'static str] {
    match kind {
        "postgresql" => &[
            "bigint generated always as identity",
            "integer",
            "bigint",
            "text",
            "varchar(255)",
            "boolean",
            "numeric(12,2)",
            "double precision",
            "date",
            "timestamptz",
            "jsonb",
            "uuid",
            "bytea",
        ],
        "mysql" => &[
            "bigint auto_increment",
            "int",
            "bigint",
            "varchar(255)",
            "text",
            "boolean",
            "decimal(12,2)",
            "double",
            "date",
            "datetime",
            "json",
            "blob",
        ],
        "sqlite" => &["integer", "text", "real", "numeric", "blob"],
        "sqlserver" => &[
            "bigint identity",
            "int",
            "bigint",
            "nvarchar(255)",
            "nvarchar(max)",
            "bit",
            "decimal(12,2)",
            "float",
            "date",
            "datetime2",
            "uniqueidentifier",
            "varbinary(max)",
        ],
        _ => &[
            "number generated always as identity",
            "number",
            "varchar2(255)",
            "clob",
            "number(12,2)",
            "date",
            "timestamp",
            "blob",
        ],
    }
}

pub fn create_table(ide: &mut Ide, conn: &str, schema: &str) {
    let kind = db(&ide.env).conn(conn).map(|c| c.kind.clone()).unwrap_or_default();
    let t = types(&kind);
    ide.dialogs.push(Box::new(CreateTable {
        conn: conn.into(),
        schema: schema.into(),
        name: String::new(),
        columns: vec![
            ColumnDef {
                name: "id".into(),
                kind: t[0].into(),
                not_null: true,
                key: true,
                default: String::new(),
            },
            ColumnDef {
                name: "name".into(),
                kind: t
                    .iter()
                    .find(|x| x.contains("char") || **x == "text")
                    .unwrap_or(&t[1])
                    .to_string(),
                not_null: true,
                ..ColumnDef::default()
            },
        ],
        kind,
        first: true,
    }));
}

impl CreateTable {
    fn statement(&self) -> String {
        let k = self.kind.as_str();
        let name = if self.name.trim().is_empty() {
            "new_table"
        } else {
            self.name.trim()
        };
        let mut lines: Vec<String> = self
            .columns
            .iter()
            .filter(|c| !c.name.trim().is_empty())
            .map(|c| {
                let mut s = format!("    {} {}", kinds::quoted(k, c.name.trim()), c.kind.trim());
                if !c.default.trim().is_empty() {
                    s.push_str(&format!(" default {}", c.default.trim()));
                }
                if c.not_null && !c.key {
                    s.push_str(" not null");
                }
                s
            })
            .collect();
        let keys: Vec<String> = self
            .columns
            .iter()
            .filter(|c| c.key && !c.name.trim().is_empty())
            .map(|c| kinds::quoted(k, c.name.trim()))
            .collect();
        if !keys.is_empty() {
            lines.push(format!("    primary key ({})", keys.join(", ")));
        }
        format!(
            "create table {}\n(\n{}\n)",
            kinds::full_name(k, &self.schema, name),
            lines.join(",\n")
        )
    }
}

impl Dialog for CreateTable {
    fn show(&mut self, ui: &mut Ui, ide: &mut Ide) -> bool {
        let mut done = false;
        let mut cancel = false;
        let mut remove = None;
        let keep = modal(ui, "create table", 680.0, "New Table", |ui| {
            labeled(ui, &format!("Name, in {}", self.schema), |ui| {
                let id = Id::unique("new table name");
                focus_once(ui, id, &mut self.first);
                field(ui, id, &mut self.name, "orders", 660.0);
            });
            name_label(ui, "Columns: name, type, default; not null; primary key");
            let all: Vec<String> = types(&self.kind).iter().map(|s| (*s).to_string()).collect();
            for (i, c) in self.columns.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    field(ui, Id::unique(("new column name", i)), &mut c.name, "name", 150.0);
                    field(ui, Id::unique(("new column type", i)), &mut c.kind, "type", 190.0);
                    if let Some(t) = dropdown(ui, Id::unique(("new column types", i)), "", &all, 28.0) {
                        c.kind.clone_from(&all[t]);
                    }
                    field(
                        ui,
                        Id::unique(("new column default", i)),
                        &mut c.default,
                        "default",
                        110.0,
                    );
                    if c.key {
                        // A primary key is never null: the box says so and cannot be cleared.
                        let mut always = true;
                        ui.add_enabled_ui(false, |ui| check(ui, &mut always, "not null"));
                    } else {
                        check(ui, &mut c.not_null, "not null");
                    }
                    check(ui, &mut c.key, "key");
                    if icon_button(ui, "minus", "Remove the column", false).clicked() {
                        remove = Some(i);
                    }
                });
            }
            if button(ui, "Add Column", Look::Plain).clicked() {
                self.columns.push(ColumnDef {
                    kind: types(&self.kind).get(1).unwrap_or(&"text").to_string(),
                    ..ColumnDef::default()
                });
            }
            name_label(ui, "Statement");
            let mut s = self.statement();
            code_field(ui, Id::unique("new table statement"), &mut s, "", 660.0, 6);
            buttons(ui, |ui| {
                ui.add_enabled_ui(!self.name.trim().is_empty(), |ui| {
                    done = button(ui, "Create", Look::Main).clicked();
                });
                cancel = button(ui, "Cancel", Look::Plain).clicked();
            });
        });
        if let Some(i) = remove {
            self.columns.remove(i);
        }
        if done {
            state::run_now(ide, &self.conn, vec![self.statement()]);
            return false;
        }
        keep && !cancel
    }
}

// ---- history -----------------------------------------------------------------

pub struct History {
    conn: String,
    find: String,
    list: Vec<(u64, String)>,
    at: usize,
    first: bool,
}

pub fn history(ide: &mut Ide, conn: &str) {
    let list = state::history(&ide.env, conn);
    ide.dialogs.push(Box::new(History {
        conn: conn.into(),
        find: String::new(),
        list,
        at: 0,
        first: true,
    }));
}

/// "3 min ago", "5 h ago", "12 days ago".
fn ago(t: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let s = now.saturating_sub(t);
    match s {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", s / 60),
        3600..86_400 => format!("{} h ago", s / 3600),
        _ => format!("{} days ago", s / 86_400),
    }
}

impl Dialog for History {
    fn show(&mut self, ui: &mut Ui, ide: &mut Ide) -> bool {
        let mut chosen = None;
        let mut cancel = false;
        let keep = modal(
            ui,
            "query history",
            640.0,
            &format!("Query History of {}", self.conn),
            |ui| {
                let id = Id::unique("history find");
                focus_once(ui, id, &mut self.first);
                field(ui, id, &mut self.find, "Find in what ran", 620.0);
                let words = self.find.to_lowercase();
                let shown: Vec<&(u64, String)> = self
                    .list
                    .iter()
                    .filter(|(_, s)| words.is_empty() || s.to_lowercase().contains(&words))
                    .take(300)
                    .collect();
                let (up, down) = ui.input(|i| (i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::ArrowDown)));
                if down {
                    self.at = (self.at + 1).min(shown.len().saturating_sub(1));
                }
                if up {
                    self.at = self.at.saturating_sub(1);
                }
                let p = theme::p();
                if shown.is_empty() {
                    ui.label(RichText::new("Nothing ran here yet.").color(p.dim));
                }
                ScrollArea::vertical()
                    .max_height(360.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for (i, (t, s)) in shown.iter().enumerate() {
                            let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
                            let (r, resp) = row(ui, 26.0, i == self.at, &one);
                            text(
                                ui.painter(),
                                egui::pos2(r.left() + 10.0, r.center().y),
                                egui::Align2::LEFT_CENTER,
                                &one,
                                theme::mono(12.0),
                                p.text,
                                r.width() - 110.0,
                            );
                            text(
                                ui.painter(),
                                egui::pos2(r.right() - 10.0, r.center().y),
                                egui::Align2::RIGHT_CENTER,
                                &ago(*t),
                                theme::ui(11.5),
                                p.dim,
                                100.0,
                            );
                            let resp = resp.on_hover_text(s.as_str());
                            if resp.clicked() {
                                self.at = i;
                            }
                            if resp.double_clicked() {
                                chosen = Some(s.clone());
                            }
                        }
                    });
                if daedalus_ui::dialogs::entered(ui) {
                    chosen = shown.get(self.at).map(|(_, s)| s.clone());
                }
                ui.label(RichText::new("Enter or a double-click puts it into the console.").color(p.dim));
                buttons(ui, |ui| {
                    if button(ui, "Insert", Look::Main).clicked() {
                        chosen = shown.get(self.at).map(|(_, s)| s.clone());
                    }
                    cancel = button(ui, "Close", Look::Plain).clicked();
                });
            },
        );
        if let Some(s) = chosen {
            insert(ide, &self.conn, &s);
            return false;
        }
        keep && !cancel
    }
}

/// Puts a statement into the console of a connection (or the query open now, if it is
/// for that connection), on a line of its own.
fn insert(ide: &mut Ide, conn: &str, statement: &str) {
    let here = ide
        .editor()
        .is_some_and(|e| state::conn_of(ide, &e.path).as_deref() == Some(conn));
    if !here {
        state::open_query(ide, conn);
    }
    let syntaxes = ide.syntaxes.clone();
    if let Some(e) = ide.editor_mut() {
        let text = format!("\n{};\n", statement.trim_end().trim_end_matches(';'));
        e.type_text(&text, &syntaxes);
    }
    ide.focus_editor = true;
}
