//! The Result window: a tab for each console's last statement and for each table whose
//! data is open. Table data comes a page at a time, with a filter and an order the
//! server applies, and is edited in place: changes wait, tinted, until they are
//! submitted in one transaction or reverted.

use std::collections::HashMap;

use daedalus_ui::egui::{
    Align2, CursorIcon, Id, Key, Label, Panel, Rect, RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, pos2, vec2,
};
use daedalus_ui::ext::{Side, ToolWindow};
use daedalus_ui::ide::Ide;
use daedalus_ui::widgets::{empty, field, header_tab, icon_button, menu_item, menu_line, text};
use daedalus_ui::{icons, theme};
use serde_json::{Map, Value};

use crate::dialogs;
use crate::kinds;
use crate::state::{self, Table, Val, db};

const ROW: f32 = 25.0;
const NUMBERS: f32 = 52.0;

/// A row as shown: one that was read, or one that is added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Old(usize),
    New(usize),
}

struct Editing {
    row: Row,
    col: usize,
    text: String,
    first: bool,
}

#[derive(Default)]
struct View {
    turn: u64,
    /// The rows that were read, in the order they are shown.
    order: Vec<usize>,
    /// Sorted here (console results); table data is sorted by the server.
    sort: Option<(usize, bool)>,
    widths: Vec<f32>,
    cell: Option<(Row, usize)>,
    editing: Option<Editing>,
    filter: String,
    order_by: String,
    preview: bool,
}

#[derive(Default)]
pub struct Results {
    views: HashMap<u64, View>,
}

fn csv(t: &Table) -> String {
    let field = |s: &str| {
        if s.contains([',', '"', '\n', '\r']) {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s.to_string()
        }
    };
    let mut out = t.columns.iter().map(|c| field(c)).collect::<Vec<_>>().join(",");
    for r in &t.rows {
        out.push('\n');
        let cells = r.iter().map(|c| field(c.as_deref().unwrap_or_default()));
        out.push_str(&cells.collect::<Vec<_>>().join(","));
    }
    out.push('\n');
    out
}

fn json(t: &Table) -> String {
    let row = |r: &Vec<Option<String>>| {
        let cells = t.columns.iter().zip(r);
        let map: Map<String, Value> = cells.map(|(c, v)| (c.clone(), v.clone().into())).collect();
        Value::Object(map)
    };
    let all: Vec<Value> = t.rows.iter().map(row).collect();
    serde_json::to_string_pretty(&all).unwrap_or_default()
}

/// Numbers by their size, everything else as text, nothing last.
fn order(t: &Table, column: usize, down: bool) -> Vec<usize> {
    let mut all: Vec<usize> = (0..t.rows.len()).collect();
    let cell = |i: usize| t.rows[i].get(column).and_then(Option::as_deref);
    let numbers = all
        .iter()
        .filter_map(|i| cell(*i))
        .all(|c| c.parse::<f64>().is_ok_and(f64::is_finite));
    all.sort_by(|a, b| {
        let o = match (cell(*a), cell(*b)) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, _) => return std::cmp::Ordering::Greater,
            (_, None) => return std::cmp::Ordering::Less,
            (Some(a), Some(b)) if numbers => {
                let n = |s: &str| s.parse::<f64>().unwrap_or_default();
                n(a).total_cmp(&n(b))
            }
            (Some(a), Some(b)) => a.cmp(b),
        };
        if down { o.reverse() } else { o }
    });
    all
}

/// One line, so a cell does not grow.
fn short(s: &str) -> String {
    let s: String = s.chars().take(200).collect();
    s.replace(['\n', '\r', '\t'], " ")
}

/// The ORDER BY a click on a column's name asks for: up, then down, then none.
fn next_order(kind: &str, now: &str, column: &str) -> String {
    let q = kinds::quoted(kind, column);
    let (up, down) = if kind == "mongodb" {
        let name = serde_json::json!(column);
        (format!("{{ {name}: 1 }}"), format!("{{ {name}: -1 }}"))
    } else {
        (q.clone(), format!("{q} desc"))
    };
    if now == up {
        down
    } else if now == down {
        String::new()
    } else {
        up
    }
}

/// Which way a column is ordered by the server, if it is.
fn ordered(kind: &str, now: &str, column: &str) -> Option<bool> {
    let (up, down) = (
        next_order(kind, "", column),
        next_order(kind, &next_order(kind, "", column), column),
    );
    if now == up {
        Some(false)
    } else if now == down {
        Some(true)
    } else {
        None
    }
}

/// What a tab tells after its name.
fn about(t: &Table) -> String {
    let n = t.rows.len();
    if t.busy || !t.error.is_empty() {
        return String::new();
    }
    if t.columns.is_empty() {
        return format!("{} ms", t.ms);
    }
    if let Some(s) = &t.source {
        let (from, to) = (s.offset + usize::from(n > 0), s.offset + n);
        let of = s
            .total
            .map_or(if t.more { " of more".into() } else { String::new() }, |c| {
                format!(" of {c}")
            });
        return format!("rows {from}–{to}{of}, {} ms", t.ms);
    }
    if t.more {
        format!("the first {n} rows, {} ms", t.ms)
    } else {
        format!("{n} row{}, {} ms", if n == 1 { "" } else { "s" }, t.ms)
    }
}

/// What to do after the lists are let go.
enum Do {
    Show(usize),
    Close(u64),
    CloseOthers(u64),
    Pin(u64),
    Stop(u64),
    Reload(u64),
    Page(u64, isize),
    Filter(u64, String, String),
    AddRow(u64),
    DeleteRow(u64, Row),
    Order(u64, String),
    Submit(u64),
    Revert(u64),
    Count(u64),
    Export(u64),
    Import(u64),
    Commit(String, bool),
}

impl Results {
    fn renew(&mut self, ui: &Ui, t: &Table) {
        let v = self.views.entry(t.id).or_default();
        if v.turn == t.turn && v.order.len() == t.rows.len() && !v.widths.is_empty() {
            return;
        }
        let (filter, order_by, preview) = (
            std::mem::take(&mut v.filter),
            std::mem::take(&mut v.order_by),
            v.preview,
        );
        let fresh = v.turn == 0;
        *v = View {
            turn: t.turn,
            order: (0..t.rows.len()).collect(),
            filter,
            order_by,
            preview,
            ..View::default()
        };
        if let Some(s) = &t.source
            && (fresh || !t.busy)
        {
            v.filter.clone_from(&s.filter);
            v.order_by.clone_from(&s.order);
        }
        let font = theme::mono(12.5);
        let w = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        v.widths = t
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let cells = t.rows.iter().take(200).filter_map(|r| r.get(i)?.as_deref());
                let n = cells.map(|s| s.chars().take(60).count()).max().unwrap_or(4);
                #[allow(clippy::cast_precision_loss)]
                let n = n.max(c.chars().count() + 3).clamp(5, 46) as f32;
                n * w + 20.0
            })
            .collect();
    }
}

/// The toolbar of a table's data: pages, reading again, rows added and deleted,
/// submitting, and the filter and order.
fn data_bar(ui: &mut Ui, t: &Table, v: &mut View, editable: bool, act: &mut Option<Do>) {
    let p = theme::p();
    let Some(s) = &t.source else { return };
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        ui.spacing_mut().item_spacing.x = 2.0;
        if icon_button(ui, "chevron-left", "Previous page", false).clicked() && s.offset > 0 {
            *act = Some(Do::Page(t.id, -1));
        }
        if icon_button(ui, "chevron-right", "Next page", false).clicked() && t.more {
            *act = Some(Do::Page(t.id, 1));
        }
        if icon_button(ui, "refresh", "Read the rows again", false).clicked() {
            *act = Some(Do::Reload(t.id));
        }
        if t.kind != "redis" && icon_button(ui, "list", "Count all rows", false).clicked() {
            *act = Some(Do::Count(t.id));
        }
        if editable {
            ui.add_space(8.0);
            if icon_button(ui, "add", "Add a row", false).clicked() {
                v.editing = None;
                *act = Some(Do::AddRow(t.id));
            }
            let picked = v.cell.map(|c| c.0);
            if icon_button(ui, "minus", "Delete the selected row", false).clicked()
                && let Some(r) = picked
            {
                *act = Some(Do::DeleteRow(t.id, r));
            }
            let changed = !t.edits.is_empty();
            ui.add_space(8.0);
            ui.add_enabled_ui(changed, |ui| {
                if icon_button(ui, "check", "Submit the changes (in one transaction)", false).clicked() {
                    *act = Some(Do::Submit(t.id));
                }
                if icon_button(ui, "undo", "Revert the changes", false).clicked() {
                    *act = Some(Do::Revert(t.id));
                }
                if icon_button(ui, "code-review", "Show the statements the changes make", v.preview).clicked() {
                    v.preview = !v.preview;
                }
            });
            if changed {
                let n = t.edits.count();
                let s = if n == 1 { "" } else { "s" };
                ui.add_space(6.0);
                ui.label(RichText::new(format!("{n} row{s} changed")).color(p.blue));
            }
        } else if t.kind != "redis" && s.item_kind == "table" && s.key.is_empty() {
            ui.add_space(8.0);
            ui.label(RichText::new("No primary key: read only").color(p.dim))
                .on_hover_text("Rows are changed here only in tables with a primary key or a unique key of columns that are never null.");
        }
        ui.with_layout(daedalus_ui::egui::Layout::right_to_left(daedalus_ui::egui::Align::Center), |ui| {
            ui.add_space(6.0);
            if t.kind != "redis" && editable && icon_button(ui, "insert", "Import rows from a CSV file…", false).clicked() {
                *act = Some(Do::Import(t.id));
            }
            if icon_button(ui, "save", "Export all rows to a file…", false).clicked() {
                *act = Some(Do::Export(t.id));
            }
        });
    });
    if t.kind == "redis" {
        return;
    }
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        let (word, hint) = if t.kind == "mongodb" {
            ("Filter", "{ age: { $gt: 30 } }")
        } else {
            ("WHERE", "age > 30 and name like 'A%'")
        };
        let half = ((ui.available_width() - 150.0) / 2.0).max(120.0);
        ui.label(RichText::new(word).font(theme::mono(12.0)).color(p.dim));
        let a = field(ui, Id::unique(("data filter", t.id)), &mut v.filter, hint, half);
        let (word, hint) = if t.kind == "mongodb" {
            ("Sort", "{ name: 1 }")
        } else {
            ("ORDER BY", "name desc")
        };
        ui.add_space(8.0);
        ui.label(RichText::new(word).font(theme::mono(12.0)).color(p.dim));
        let b = field(ui, Id::unique(("data order", t.id)), &mut v.order_by, hint, half);
        let enter = ui.input(|i| i.key_pressed(Key::Enter));
        if (a.lost_focus() || b.lost_focus()) && enter && (v.filter != s.filter || v.order_by != s.order) {
            *act = Some(Do::Filter(t.id, v.filter.clone(), v.order_by.clone()));
        }
    });
}

fn row_word(r: Row) -> String {
    match r {
        Row::Old(i) => format!("old {i}"),
        Row::New(i) => format!("new {i}"),
    }
}

fn word_row(s: &str) -> Option<Row> {
    let (k, n) = s.split_once(' ')?;
    let n = n.parse().ok()?;
    Some(if k == "old" { Row::Old(n) } else { Row::New(n) })
}

/// What a cell holds now.
fn shown(t: &Table, r: Row, c: usize) -> (Option<String>, bool) {
    match r {
        Row::Old(i) => (t.value(i, c).map(str::to_string), t.edits.cells.contains_key(&(i, c))),
        Row::New(i) => match t.edits.added.get(i).and_then(|row| row.get(c)) {
            Some(Val::Text(s)) => (Some(s.clone()), true),
            Some(Val::Null) => (None, true),
            _ => (Some("<default>".into()), false),
        },
    }
}

/// A change of a cell, given back to the tab after the frame.
enum Edit {
    Set(Row, usize, Option<String>),
    Default(usize, usize),
    Revert(Row, usize),
    Delete(Row),
    Undelete(usize),
}

fn grid(ui: &mut Ui, t: &Table, v: &mut View, editable: bool, act: &mut Option<Do>, edit: &mut Vec<Edit>) {
    let p = theme::p();
    // Rows of whole pixels, so they scroll without shaking.
    let pitch = daedalus_ui::widgets::whole(ui, ROW);
    let rows: Vec<Row> = v
        .order
        .iter()
        .map(|i| Row::Old(*i))
        .chain((0..t.edits.added.len()).map(Row::New))
        .collect();
    #[allow(clippy::cast_precision_loss)]
    let height = (rows.len() + 1) as f32 * pitch;
    let width = NUMBERS + v.widths.iter().sum::<f32>();
    let mut sort = None;
    let binary = |c: usize| {
        t.source
            .as_ref()
            .and_then(|s| s.column(t.columns.get(c)?))
            .is_some_and(state::Column::binary)
    };
    ScrollArea::both().auto_shrink(false).show_viewport(ui, |ui, view| {
        let size = vec2(width.max(view.width()), height.max(view.height()));
        let (all, resp) = ui.allocate_exact_size(size, Sense::click());
        let clip = ui.clip_rect();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let first = (view.top() / pitch).max(0.0) as usize;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let last = (first + (view.height() / pitch) as usize + 2).min(rows.len());
        let head = Rect::from_min_size(pos2(clip.left(), all.top() + view.top()), vec2(clip.width(), pitch));
        let mouse = resp.interact_pointer_pos().or_else(|| resp.hover_pos());
        let on_head = mouse.is_some_and(|m| head.contains(m));
        let mut menu_at: Option<(Row, usize)> = None;
        let mut editor_rect = None;
        for (i, row) in rows.iter().enumerate().take(last).skip(first) {
            #[allow(clippy::cast_precision_loss)]
            let y = all.top() + (i + 1) as f32 * pitch;
            let line = Rect::from_min_size(pos2(clip.left(), y), vec2(clip.width(), pitch));
            let deleted = matches!(row, Row::Old(r) if t.edits.deleted.contains(r));
            let ground = match row {
                Row::New(_) => Some(p.added_ground),
                _ if deleted => Some(p.removed_ground),
                _ if i % 2 == 1 => Some(p.caret_line),
                _ => None,
            };
            if let Some(g) = ground {
                ui.painter().rect_filled(line, 0.0, g);
            }
            let number = pos2(all.left() + NUMBERS - 12.0, y + pitch / 2.0);
            let label = match row {
                Row::Old(_) => (i + 1 + t.source.as_ref().map_or(0, |s| s.offset)).to_string(),
                Row::New(_) => "+".into(),
            };
            ui.painter()
                .text(number, Align2::RIGHT_CENTER, label, theme::mono(11.5), p.line_number);
            let mut x = all.left() + NUMBERS;
            for (c, w) in v.widths.iter().enumerate() {
                let r = Rect::from_min_size(pos2(x, y), vec2(*w, pitch));
                x += w;
                if r.right() < clip.left() || r.left() > clip.right() {
                    continue;
                }
                let here = mouse.is_some_and(|m| r.contains(m)) && !on_head;
                if here && (resp.clicked() || resp.secondary_clicked()) {
                    v.cell = Some((*row, c));
                }
                if here && resp.secondary_clicked() {
                    menu_at = Some((*row, c));
                }
                let can = editable && !deleted && !binary(c);
                if here && resp.double_clicked() && can {
                    let (now, _) = shown(t, *row, c);
                    let now = if matches!(row, Row::New(_)) && now.as_deref() == Some("<default>") {
                        None
                    } else {
                        now
                    };
                    v.editing = Some(Editing {
                        row: *row,
                        col: c,
                        text: now.unwrap_or_default(),
                        first: true,
                    });
                }
                let (value, changed) = shown(t, *row, c);
                if changed {
                    ui.painter().rect_filled(r.shrink(1.0), 2.0, p.changed_ground);
                }
                if v.cell == Some((*row, c)) {
                    ui.painter().rect_stroke(
                        r.shrink(1.0),
                        2.0,
                        Stroke::new(1.5, p.focus),
                        daedalus_ui::egui::StrokeKind::Inside,
                    );
                }
                if v.editing.as_ref().is_some_and(|e| e.row == *row && e.col == c) {
                    editor_rect = Some(r);
                    continue;
                }
                let dflt = matches!(row, Row::New(_)) && !changed;
                let (s, color) = match &value {
                    None => ("null".to_string(), p.faint),
                    Some(_) if dflt => ("<default>".into(), p.faint),
                    Some(s) => (short(s), p.text),
                };
                let at = pos2(r.left() + 10.0, r.center().y);
                let used = text(
                    ui.painter(),
                    at,
                    Align2::LEFT_CENTER,
                    &s,
                    theme::mono(12.5),
                    color,
                    w - 16.0,
                );
                if deleted {
                    ui.painter()
                        .hline(used.x_range(), r.center().y, Stroke::new(1.0, p.red));
                }
            }
        }
        // The cell being edited: a field in its place.
        if let (Some(r), Some(e)) = (editor_rect, v.editing.as_mut()) {
            let id = Id::unique(("cell editor", t.id));
            let out = ui.put(
                r.shrink(1.0),
                TextEdit::singleline(&mut e.text)
                    .id(id)
                    .font(theme::mono(12.5))
                    .margin(vec2(9.0, 4.0)),
            );
            if e.first {
                out.request_focus();
                e.first = false;
            }
            let (enter, escape) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
            if escape {
                v.editing = None;
            } else if (out.lost_focus() && !escape) || enter {
                if let Some(e) = v.editing.take() {
                    let old = match e.row {
                        Row::Old(i) => t.rows.get(i).and_then(|row| row.get(e.col)).cloned().flatten(),
                        Row::New(_) => None,
                    };
                    let same = matches!(e.row, Row::Old(_)) && old.as_deref() == Some(e.text.as_str());
                    if same {
                        edit.push(Edit::Revert(e.row, e.col));
                    } else {
                        edit.push(Edit::Set(e.row, e.col, Some(e.text)));
                    }
                }
            }
        }
        if let Some((row, c)) = menu_at {
            ui.data_mut(|d| d.insert_temp(Id::unique(("cell menu", t.id)), (row_word(row), c)));
        }
        let menu: Option<(String, usize)> = ui.data(|d| d.get_temp(Id::unique(("cell menu", t.id))));
        resp.context_menu(|ui| {
            let Some((row, c)) = menu.as_ref().and_then(|(w, c)| Some((word_row(w)?, *c))) else {
                return;
            };
            let (value, _) = shown(t, row, c);
            let deleted = matches!(row, Row::Old(r) if t.edits.deleted.contains(&r));
            if menu_item(ui, "copy", "Copy Value", "", value.is_some()).clicked() {
                ui.copy_text(value.clone().unwrap_or_default());
                ui.close();
            }
            if let Some(name) = t.columns.get(c)
                && menu_item(ui, "copy", "Copy Column Name", "", true).clicked()
            {
                ui.copy_text(name.clone());
                ui.close();
            }
            if !editable {
                return;
            }
            menu_line(ui);
            let can = !deleted && !binary(c);
            if menu_item(ui, "rename", "Edit Value", "", can).clicked() {
                v.editing = Some(Editing {
                    row,
                    col: c,
                    text: value.clone().unwrap_or_default(),
                    first: true,
                });
                ui.close();
            }
            if menu_item(ui, "minus", "Set NULL", "", can).clicked() {
                edit.push(Edit::Set(row, c, None));
                ui.close();
            }
            if let Row::New(i) = row
                && menu_item(ui, "undo", "Set DEFAULT", "", true).clicked()
            {
                edit.push(Edit::Default(i, c));
                ui.close();
            }
            if matches!(row, Row::Old(r) if t.edits.cells.contains_key(&(r, c)))
                && menu_item(ui, "undo", "Revert Value", "", true).clicked()
            {
                edit.push(Edit::Revert(row, c));
                ui.close();
            }
            menu_line(ui);
            match row {
                Row::Old(r) if deleted => {
                    if menu_item(ui, "undo", "Keep This Row", "", true).clicked() {
                        edit.push(Edit::Undelete(r));
                        ui.close();
                    }
                }
                _ => {
                    if menu_item(ui, "delete", "Delete Row", "", true).clicked() {
                        edit.push(Edit::Delete(row));
                        ui.close();
                    }
                }
            }
            if menu_item(ui, "add", "Add Row", "", true).clicked() {
                *act = Some(Do::AddRow(t.id));
                ui.close();
            }
        });
        // The names stay when the rows move.
        let q = ui.painter();
        q.rect_filled(head, 0.0, p.panel);
        q.hline(head.x_range(), head.bottom(), (1.0, p.line));
        let mut x = all.left() + NUMBERS;
        let key = t.source.as_ref().map(|s| s.key.clone()).unwrap_or_default();
        for (c, w) in v.widths.iter().enumerate() {
            let r = Rect::from_min_size(pos2(x, head.top()), vec2(*w, pitch));
            x += w;
            q.vline(r.left(), (all.top() + view.top())..=clip.bottom(), (1.0, p.line));
            let name = &t.columns[c];
            let arrow = match &t.source {
                Some(s) => ordered(&t.kind, &s.order, name),
                None => v.sort.filter(|s| s.0 == c).map(|s| s.1),
            };
            let mut left = r.left() + 10.0;
            if key.contains(name) {
                icons::mono(q, "lock", pos2(left + 5.0, r.center().y), 11.0, p.yellow);
                left += 15.0;
            }
            let at = pos2(left, r.center().y);
            text(
                q,
                at,
                Align2::LEFT_CENTER,
                name,
                theme::semibold(12.5),
                p.text,
                r.right() - left - 22.0,
            );
            if let Some(down) = arrow {
                let icon = if down { "chevron-down" } else { "chevron-up" };
                icons::mono(q, icon, pos2(r.right() - 12.0, r.center().y), 12.0, p.dim);
            }
            if on_head && resp.clicked() && mouse.is_some_and(|m| r.contains(m)) {
                sort = Some(c);
            }
        }
        if resp.hover_pos().is_some_and(|m| head.contains(m)) {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
    });
    if let Some(c) = sort {
        match &t.source {
            Some(s) if t.kind != "redis" => {
                let o = next_order(&t.kind, &s.order, &t.columns[c]);
                v.order_by.clone_from(&o);
                *act = Some(Do::Order(t.id, o));
            }
            _ => {
                let down = v.sort.is_some_and(|s| s.0 == c && !s.1);
                v.sort = Some((c, down));
                v.order = order(t, c, down);
            }
        }
    }
}

/// The value panel at the right, for a long or many-lined value.
fn value_panel(ui: &mut Ui, t: &Table, v: &View) {
    let Some((row, c)) = v.cell else { return };
    let Some(name) = t.columns.get(c) else { return };
    let (value, _) = shown(t, row, c);
    let pretty = value.as_deref().map(|v| match serde_json::from_str::<Value>(v) {
        Ok(j) if j.is_object() || j.is_array() => serde_json::to_string_pretty(&j).unwrap_or_default(),
        _ => v.to_string(),
    });
    let full = pretty.unwrap_or_else(|| "null".into());
    if !(full.contains('\n') || full.chars().count() > 40) {
        return;
    }
    Panel::right("result value").default_size(320.0).show(ui, |ui| {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(name).font(theme::semibold(12.5)));
            if icon_button(ui, "copy", "Copy this value", false).clicked() {
                ui.copy_text(full.clone());
            }
        });
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let shown: String = full.chars().take(50_000).collect();
            ui.add(
                Label::new(RichText::new(shown).font(theme::mono(12.5)))
                    .wrap()
                    .selectable(true),
            );
        });
    });
}

impl ToolWindow for Results {
    fn id(&self) -> &'static str {
        "result"
    }
    fn title(&self) -> &'static str {
        "Result"
    }
    fn icon(&self) -> &'static str {
        "layout"
    }
    fn side(&self) -> Side {
        Side::Bottom
    }

    fn header(&mut self, ui: &mut Ui, ide: &mut Ide) {
        let mut act = None;
        {
            let d = db(&ide.env);
            let Some(t) = d.tabs.get(d.current) else { return };
            let live = d.live.get(&t.from);
            if live.is_some_and(|l| l.manual) {
                let tx = live.is_some_and(|l| l.tx);
                ui.add_enabled_ui(tx, |ui| {
                    if icon_button(ui, "undo", "Roll back the transaction", false).clicked() {
                        act = Some(Do::Commit(t.from.clone(), false));
                    }
                    if icon_button(ui, "commit", "Commit the transaction", false).clicked() {
                        act = Some(Do::Commit(t.from.clone(), true));
                    }
                });
            }
            if t.busy {
                if icon_button(ui, "stop", "Stop the statement", false).clicked() {
                    act = Some(Do::Stop(t.id));
                }
            } else if !t.columns.is_empty() && t.source.is_none() {
                if icon_button(ui, "list", "Copy all as CSV", false).clicked() {
                    ui.copy_text(csv(t));
                }
                if icon_button(ui, "copy", "Copy all as JSON", false).clicked() {
                    ui.copy_text(json(t));
                }
                if icon_button(ui, "save", "Export all rows to a file…", false).clicked() {
                    act = Some(Do::Export(t.id));
                }
            }
        }
        self.act(ide, act);
    }

    fn tabs(&mut self, ui: &mut Ui, ide: &mut Ide) {
        let mut act = None;
        {
            let d = db(&ide.env);
            let p = theme::p();
            ui.spacing_mut().item_spacing.x = 0.0;
            for (i, t) in d.tabs.iter().enumerate() {
                let mut title = t.title.clone();
                if !t.edits.is_empty() {
                    title.push_str(" *");
                }
                if t.pinned {
                    title = format!("📌 {title}");
                }
                let on = i == d.current;
                let r = header_tab(ui, &title, on).on_hover_text(format!("{} · {}", t.from, about(t)));
                if r.clicked() {
                    act = Some(Do::Show(i));
                }
                if r.middle_clicked() {
                    act = Some(Do::Close(t.id));
                }
                r.context_menu(|ui| {
                    let pin = if t.pinned { "Unpin Tab" } else { "Pin Tab" };
                    if menu_item(ui, "pin", pin, "", true).clicked() {
                        act = Some(Do::Pin(t.id));
                        ui.close();
                    }
                    if menu_item(ui, "close", "Close", "", true).clicked() {
                        act = Some(Do::Close(t.id));
                        ui.close();
                    }
                    if menu_item(ui, "close", "Close Others", "", d.tabs.len() > 1).clicked() {
                        act = Some(Do::CloseOthers(t.id));
                        ui.close();
                    }
                });
            }
            if let Some(t) = d.tabs.get(d.current) {
                ui.add_space(10.0);
                ui.label(RichText::new(about(t)).color(p.dim));
                if d.live.get(&t.from).is_some_and(|l| l.manual) {
                    let tx = d.live.get(&t.from).is_some_and(|l| l.tx);
                    ui.add_space(10.0);
                    let (words, color) = if tx {
                        ("Transaction open", p.yellow)
                    } else {
                        ("Manual commit", p.dim)
                    };
                    ui.label(RichText::new(words).color(color));
                }
            }
        }
        self.act(ide, act);
    }

    fn ui(&mut self, ui: &mut Ui, ide: &mut Ide) {
        let p = theme::p();
        ui.painter().rect_filled(ui.available_rect_before_wrap(), 0.0, p.editor);
        let mut act = None;
        let mut edits = Vec::new();
        let id;
        {
            let d = db(&ide.env);
            let Some(t) = d.tabs.get(d.current) else {
                drop(d);
                return empty(
                    ui,
                    "No result yet",
                    "Press Ctrl+Enter in a console, or double-click a table in the Database window.",
                );
            };
            id = t.id;
            let read_only = d.conn(&t.from).is_none_or(|c| c.read_only);
            let editable = t.editable(read_only);
            self.renew(ui, t);
            let v = self.views.get_mut(&t.id).expect("renew made it");
            if t.source.is_some() {
                ui.add_space(4.0);
                data_bar(ui, t, v, editable, &mut act);
                ui.add_space(2.0);
            }
            if t.busy {
                drop(d);
                return empty(ui, "Running…", "");
            }
            if !t.error.is_empty() {
                ui.add_space(12.0);
                ui.horizontal_top(|ui| {
                    ui.add_space(14.0);
                    let words = RichText::new(&t.error).font(theme::mono(12.5)).color(p.red);
                    ui.add(Label::new(words).wrap().selectable(true));
                });
            } else if t.columns.is_empty() {
                let note = if t.note.is_empty() { "Done" } else { &t.note };
                empty(ui, note, &short(&t.statement));
            } else {
                if v.preview && !t.edits.is_empty() {
                    // A band of its own above the rows, so the two never overlap.
                    let lines = t.edits.count().clamp(1, 5);
                    #[allow(clippy::cast_precision_loss)]
                    let h = lines as f32 * 17.0 + 12.0;
                    let w = ui.available_width();
                    ui.allocate_ui(vec2(w, h), |ui| {
                        ui.painter().rect_filled(ui.max_rect(), 0.0, p.panel);
                        ScrollArea::vertical()
                            .id_salt("change statements")
                            .max_height(h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.add_space(14.0);
                                    let words = RichText::new(state::preview(t).trim_end()).font(theme::mono(12.5));
                                    ui.add(Label::new(words).selectable(true));
                                });
                            });
                    });
                }
                value_panel(ui, t, v);
                grid(ui, t, v, editable, &mut act, &mut edits);
            }
        }
        if !edits.is_empty() {
            let mut d = db(&ide.env);
            if let Some(t) = d.tab_mut(id) {
                for e in edits {
                    apply(t, e);
                }
            }
        }
        self.act(ide, act);
    }
}

fn apply(t: &mut Table, e: Edit) {
    match e {
        Edit::Set(Row::Old(r), c, v) => {
            t.edits.cells.insert((r, c), v);
        }
        Edit::Set(Row::New(r), c, v) => {
            if let Some(cell) = t.edits.added.get_mut(r).and_then(|row| row.get_mut(c)) {
                *cell = v.map_or(Val::Null, Val::Text);
            }
        }
        Edit::Default(r, c) => {
            if let Some(cell) = t.edits.added.get_mut(r).and_then(|row| row.get_mut(c)) {
                *cell = Val::Default;
            }
        }
        Edit::Revert(Row::Old(r), c) => {
            t.edits.cells.remove(&(r, c));
        }
        Edit::Revert(Row::New(r), c) => {
            if let Some(cell) = t.edits.added.get_mut(r).and_then(|row| row.get_mut(c)) {
                *cell = Val::Default;
            }
        }
        Edit::Delete(Row::Old(r)) => {
            t.edits.deleted.insert(r);
            t.edits.cells.retain(|k, _| k.0 != r);
        }
        Edit::Delete(Row::New(r)) => {
            if r < t.edits.added.len() {
                t.edits.added.remove(r);
            }
        }
        Edit::Undelete(r) => {
            t.edits.deleted.remove(&r);
        }
    }
}

impl Results {
    fn act(&mut self, ide: &mut Ide, act: Option<Do>) {
        let Some(act) = act else { return };
        match act {
            Do::Show(i) => db(&ide.env).current = i,
            Do::Close(id) => close(ide, &[id]),
            Do::CloseOthers(id) => {
                let others: Vec<u64> = db(&ide.env).tabs.iter().map(|t| t.id).filter(|t| *t != id).collect();
                close(ide, &others);
            }
            Do::Pin(id) => {
                if let Some(t) = db(&ide.env).tab_mut(id) {
                    t.pinned = !t.pinned;
                }
            }
            Do::Stop(id) => state::stop(ide, id),
            Do::Reload(id) => state::reload(ide, id),
            Do::Page(id, by) => state::change(ide, id, |s| {
                s.offset = if by < 0 {
                    s.offset.saturating_sub(s.page)
                } else {
                    s.offset + s.page
                };
            }),
            Do::AddRow(id) => {
                let mut d = db(&ide.env);
                if let Some(t) = d.tab_mut(id) {
                    let n = t.columns.len();
                    t.edits.added.push(vec![Val::Default; n]);
                }
            }
            Do::DeleteRow(id, r) => {
                let mut d = db(&ide.env);
                if let Some(t) = d.tab_mut(id) {
                    apply(t, Edit::Delete(r));
                }
                if let Some(v) = self.views.get_mut(&id) {
                    v.cell = None;
                }
            }
            Do::Filter(id, f, o) => state::change(ide, id, |s| {
                s.filter = f;
                s.order = o;
                s.offset = 0;
            }),
            Do::Order(id, o) => state::change(ide, id, |s| {
                s.order = o;
                s.offset = 0;
            }),
            Do::Submit(id) => state::submit(ide, id),
            Do::Revert(id) => {
                if let Some(t) = db(&ide.env).tab_mut(id) {
                    t.edits = state::Edits::default();
                }
            }
            Do::Count(id) => state::count(ide, id),
            Do::Export(id) => dialogs::export_tab(ide, id),
            Do::Import(id) => dialogs::import_tab(ide, id),
            Do::Commit(name, yes) => state::end_tx(ide, &name, yes),
        }
    }
}

/// Closes tabs; changes that are not submitted are asked about first.
fn close(ide: &mut Ide, ids: &[u64]) {
    let edited = {
        let d = db(&ide.env);
        ids.iter().any(|id| d.tab(*id).is_some_and(|t| !t.edits.is_empty()))
    };
    let ids = ids.to_vec();
    let go = move |ide: &mut Ide| {
        let mut d = db(&ide.env);
        let current = d.tabs.get(d.current).map(|t| t.id);
        d.tabs.retain(|t| !ids.contains(&t.id));
        d.current = current
            .and_then(|c| d.tabs.iter().position(|t| t.id == c))
            .unwrap_or(d.tabs.len().saturating_sub(1));
    };
    if edited {
        ide.dialogs.push(Box::new(daedalus_ui::dialogs::Confirm {
            title: "Close without submitting?".into(),
            text: "Some rows were changed and not submitted. Closing forgets the changes.".into(),
            button: "Close".into(),
            danger: true,
            then: Box::new(go),
        }));
    } else {
        go(ide);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Table {
        let c = |s: &str| Some(s.to_string());
        Table {
            columns: vec!["n".into(), "a,b".into()],
            rows: vec![vec![c("10"), c("x\"y")], vec![None, c("å")], vec![c("9"), None]],
            ..Table::default()
        }
    }

    #[test]
    fn rows_are_sorted_and_copied() {
        let t = sample();
        assert_eq!(order(&t, 0, false), [2, 0, 1], "numbers by size, nothing last");
        assert_eq!(order(&t, 0, true), [0, 2, 1]);
        assert_eq!(csv(&t), "n,\"a,b\"\n10,\"x\"\"y\"\n,å\n9,\n");
        let v: Value = serde_json::from_str(&json(&t)).expect("is JSON");
        assert_eq!(v[1]["n"], Value::Null);
        assert_eq!(v[0]["a,b"], "x\"y");
    }

    #[test]
    fn a_click_on_a_name_orders_up_down_then_not() {
        assert_eq!(next_order("postgresql", "", "Name"), "\"Name\"");
        assert_eq!(next_order("postgresql", "\"Name\"", "Name"), "\"Name\" desc");
        assert_eq!(next_order("postgresql", "\"Name\" desc", "Name"), "");
        assert_eq!(ordered("mysql", "age desc", "age"), Some(true));
        assert_eq!(ordered("mysql", "name", "age"), None);
        assert_eq!(next_order("mongodb", "", "age"), "{ \"age\": 1 }");
    }

    #[test]
    fn edits_are_kept_and_undone() {
        let mut t = sample();
        apply(&mut t, Edit::Set(Row::Old(0), 1, Some("z".into())));
        apply(&mut t, Edit::Delete(Row::Old(1)));
        t.edits.added.push(vec![Val::Default; 2]);
        apply(&mut t, Edit::Set(Row::New(0), 0, None));
        assert_eq!(shown(&t, Row::Old(0), 1), (Some("z".into()), true));
        assert_eq!(shown(&t, Row::New(0), 0), (None, true));
        assert_eq!(shown(&t, Row::New(0), 1).0.as_deref(), Some("<default>"));
        apply(&mut t, Edit::Revert(Row::Old(0), 1));
        apply(&mut t, Edit::Undelete(1));
        apply(&mut t, Edit::Delete(Row::New(0)));
        assert!(t.edits.is_empty());
        assert_eq!(word_row(&row_word(Row::New(3))), Some(Row::New(3)));
    }
}
