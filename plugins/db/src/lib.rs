//! Databases for Daedalus DB: connections, the explorer, consoles, table data and its
//! editing. Forked from Daedalus Web's Database plugin (DaedalusWeb/plugins/database).

mod connect;
mod dialogs;
mod files;
mod kinds;
mod languages;
mod projects;
mod result;
mod sql;
mod state;
mod window;

use std::path::Path;

use daedalus_ui::egui::{RichText, Ui};
use daedalus_ui::ext::{Action, Corner, EditorHook, Extensions, Plugin};
use daedalus_ui::ide::Ide;
use daedalus_ui::widgets::{icon_button, menu_item, menu_of};
use daedalus_ui::{icons, theme};

pub struct Database;

fn is_query(ide: &Ide) -> bool {
    ide.editor()
        .and_then(|e| e.language.as_ref())
        .is_some_and(|l| matches!(l.id, "sql" | "mongodb" | "redis"))
}

fn query_path(_: &Ide, path: &Path) -> bool {
    let ending = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    matches!(ending, "sql" | "ddl" | "psql" | "mongodb" | "redis")
}

/// The connection of the file open now, connected.
fn live_conn(ide: &Ide) -> Option<String> {
    let path = ide.active_path()?;
    let name = state::conn_of(ide, &path)?;
    state::db(&ide.env).live.contains_key(&name).then_some(name)
}

/// The console's own bar, as DataGrip's: which database it runs on, and its
/// transaction.
fn corner_width(ide: &Ide) -> f32 {
    let manual = live_conn(ide).is_some_and(|n| state::db(&ide.env).live.get(&n).is_some_and(|l| l.manual));
    let name = ide
        .active_path()
        .and_then(|p| state::conn_of(ide, &p))
        .unwrap_or_default();
    #[allow(clippy::cast_precision_loss)]
    let w = name.chars().count().clamp(8, 28) as f32 * 7.0 + 40.0;
    w + 64.0 + if manual { 52.0 } else { 0.0 }
}

fn corner(ui: &mut Ui, ide: &mut Ide, path: &Path) {
    let p = theme::p();
    let now = state::conn_of(ide, path);
    let all: Vec<(String, &'static str)> = state::db(&ide.env)
        .conns
        .iter()
        .map(|c| (c.name.clone(), kinds::of(&c.kind).icon))
        .collect();
    let label = now.clone().unwrap_or_else(|| "No database".into());
    let b = ui
        .button(RichText::new(format!("{label} ▾")).color(p.text))
        .on_hover_text("The database this file runs on");
    let mut chosen = None;
    let mut connect = false;
    menu_of(&b, |ui| {
        for (n, icon) in &all {
            if menu_item(ui, icon, n, "", true).clicked() {
                chosen = Some(n.clone());
                ui.close();
            }
        }
        if menu_item(ui, "add", "Connect to Database…", "", true).clicked() {
            connect = true;
            ui.close();
        }
    });
    if let Some(n) = chosen {
        state::attach(ide, path, &n);
    }
    if connect {
        connect::open(ide, None);
    }
    let Some(name) = now else { return };
    let (manual, tx, sql) = {
        let d = state::db(&ide.env);
        let l = d.live.get(&name);
        let sql = d.conn(&name).is_some_and(|c| c.sql() && c.kind != "redis");
        (l.is_some_and(|l| l.manual), l.is_some_and(|l| l.tx), sql && l.is_some())
    };
    if !sql {
        return;
    }
    let word = if manual { "Tx: Manual" } else { "Tx: Auto" };
    let tip = if manual {
        "Statements wait for Commit. Click to commit each statement by itself."
    } else {
        "Each statement is committed by itself. Click to commit by hand."
    };
    if ui
        .button(RichText::new(word).color(if tx { p.yellow } else { p.dim }))
        .on_hover_text(tip)
        .clicked()
    {
        state::set_manual(ide, &name, !manual);
    }
    if manual {
        ui.add_enabled_ui(tx, |ui| {
            if icon_button(ui, "commit", "Commit", false).clicked() {
                state::end_tx(ide, &name, true);
            }
            if icon_button(ui, "undo", "Roll back", false).clicked() {
                state::end_tx(ide, &name, false);
            }
        });
    }
}

impl Plugin for Database {
    fn id(&self) -> &'static str {
        "database"
    }
    fn name(&self) -> &'static str {
        "Database"
    }
    fn description(&self) -> &'static str {
        "PostgreSQL, MySQL, SQLite, SQL Server, Oracle, MongoDB and Redis: the explorer, consoles, table data and its editing, \
         transactions, DDL, export and import."
    }
    fn logo(&self) -> Option<&'static [u8]> {
        Some(include_bytes!("../logo.svg"))
    }
    fn category(&self) -> &'static str {
        "Database Tools"
    }

    fn register(&self, x: &mut Extensions) {
        for k in kinds::ALL {
            icons::add(k.icon, k.light, k.dark);
        }
        for (name, svg) in window::ICONS {
            icons::add(name, svg, svg);
        }
        x.core.languages.extend(languages::all().into_iter().map(Into::into));
        x.core.languages.extend(files::all().into_iter().map(Into::into));
        x.completers.push(sql::complete);
        x.editor_hooks.push(EditorHook {
            keys: dot_opens_list,
            overlay: |_, _, _, _, _| {},
        });
        x.windows.push(Box::<window::Databases>::default());
        x.ticks.push(explorer_first);
        x.core.templates.extend(projects::templates());
        x.windows.push(Box::<result::Results>::default());
        x.corners.push(Corner {
            shows: query_path,
            width: corner_width,
            ui: corner,
        });
        x.actions.push(
            Action::new("run-query", "Run This Statement", "Run", "Ctrl+Enter", state::run_here)
                .icon("play")
                .editor()
                .when(is_query),
        );
        x.actions.push(
            Action::new(
                "run-queries",
                "Run All Statements of the File",
                "Run",
                "Ctrl+Alt+Enter",
                state::run_all,
            )
            .editor()
            .when(is_query),
        );
        x.actions.push(
            Action::new("explain-plan", "Explain Plan", "Run", "", state::explain)
                .icon("structure")
                .when(is_query),
        );
        x.actions.push(
            Action::new("new-connection", "Connect to Database…", "Database", "", |i| {
                connect::open(i, None)
            })
            .icon("database"),
        );
        x.actions
            .push(Action::new("new-query", "Open Console", "Database", "", state::new_query).icon("terminal"));
        x.actions.push(
            Action::new("new-console", "New Console", "Database", "", |ide| {
                let name = state::db(&ide.env).active.clone();
                match name {
                    Some(n) => state::new_console(ide, &n),
                    None => connect::open(ide, None),
                }
            })
            .icon("file"),
        );
        x.actions.push(
            Action::new("query-history", "Query History…", "Database", "Ctrl+Alt+E", |ide| {
                let name = ide
                    .active_path()
                    .and_then(|p| state::conn_of(ide, &p))
                    .or_else(|| state::db(&ide.env).active.clone());
                if let Some(n) = name {
                    dialogs::history(ide, &n);
                }
            })
            .icon("clock"),
        );
        x.actions.push(
            Action::new("db-commit", "Commit", "Database", "", |ide| {
                if let Some(n) = live_conn(ide) {
                    state::end_tx(ide, &n, true);
                }
            })
            .icon("commit")
            .when(|ide| live_conn(ide).is_some_and(|n| state::db(&ide.env).live.get(&n).is_some_and(|l| l.tx))),
        );
        x.actions.push(
            Action::new("db-rollback", "Roll Back", "Database", "", |ide| {
                if let Some(n) = live_conn(ide) {
                    state::end_tx(ide, &n, false);
                }
            })
            .icon("undo")
            .when(|ide| live_conn(ide).is_some_and(|n| state::db(&ide.env).live.get(&n).is_some_and(|l| l.tx))),
        );
        x.actions.push(
            Action::new("db-refresh", "Read the Schema Again", "Database", "", |ide| {
                let name = state::db(&ide.env).active.clone();
                if let Some(n) = name {
                    state::refresh(ide, &n);
                }
            })
            .icon("refresh"),
        );
    }
}

/// As in DataGrip, a project opened here for the first time shows the
/// Database Explorer. After that the project's own layout decides, so a
/// closed explorer stays closed.
fn explorer_first(ide: &mut Ide) {
    thread_local! {
        static SEEN: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
    }
    let Some(root) = ide.project.as_ref().map(|p| p.root.clone()) else {
        return;
    };
    if SEEN.with(|s| s.borrow().as_ref() == Some(&root)) {
        return;
    }
    SEEN.with(|s| *s.borrow_mut() = Some(root.clone()));
    projects::bring(ide, &root);
    let file = ide.env.config.join("database-projects.json");
    let mut known: Vec<std::path::PathBuf> = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    if known.contains(&root) {
        return;
    }
    known.push(root);
    if let Ok(text) = serde_json::to_string_pretty(&known) {
        let _ = std::fs::write(&file, text);
    }
    ide.show_window("database");
}

/// As in DataGrip, a dot after a schema, a table or an alias opens the list of
/// what is in it. The dot is seen as it is pressed and the list asked for in
/// the next frame, when the dot is in the text.
fn dot_opens_list(ui: &mut Ui, ed: &mut daedalus_ui::editor::Editor, ide: &mut Ide) {
    if !ed.language.as_ref().is_some_and(|l| l.id == "sql") {
        return;
    }
    let id = daedalus_ui::egui::Id::unique(("database dot", ed.path.clone()));
    let waiting = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    if waiting {
        ui.data_mut(|d| d.remove::<bool>(id));
        let head = ed.carets.primary().head;
        let after_dot = head > 0 && ed.buffer.rope().get_char(head - 1) == Some('.');
        if after_dot && ed.completing.is_none() {
            daedalus_ui::code::complete(ide, ed, Some('.'));
        }
    }
    let dot = ui.input(|i| {
        i.events
            .iter()
            .any(|e| matches!(e, daedalus_ui::egui::Event::Text(t) if t.ends_with('.')))
    });
    if dot {
        ui.data_mut(|d| d.insert_temp(id, true));
        ui.ctx().request_repaint();
    }
}
