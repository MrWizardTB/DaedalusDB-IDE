# Daedalus DB 1.0.0

An IDE for databases, like DataGrip, on the Daedalus Platform. Free and open source, under the [MIT licence](LICENSE).

It connects to SQLite, PostgreSQL, MySQL/MariaDB, SQL Server, Oracle, MongoDB and Redis, and has:

- a Database Explorer with schemas, tables, views, routines, sequences, columns, indexes, foreign keys and triggers;
- table data in pages, with WHERE and ORDER BY, edited in place and saved in one transaction;
- query consoles, manual transactions with Commit and Rollback, Stop, Explain Plan and query history;
- DDL, export (CSV, TSV, JSON, SQL, Markdown), CSV import and a New Table dialog.

What was tested and what was not is in [docs/scope.md](docs/scope.md); what changed is in [docs/changes.md](docs/changes.md).

## New projects

New Project offers a **SQLite**, a **PostgreSQL** and a **MySQL Database**: a shop's schema
with keys, an index and a view, seed data and example queries, written for that database. Each
project lists its data source in `database.json`; when the project opens, Daedalus DB adds it
to the Database Explorer, and the project's SQL files run on it when you run them. The PostgreSQL and MySQL
projects also have a `compose.yaml` that starts a server with Docker.

## Build

    core/web/scripts/bundle                     # Node.js and the database drivers: once
    scripts/bundle                              # the helper, beside them
    DAEDALUS_BUNDLED=$PWD/../.build/lib scripts/cargo-safe run -p daedalus-db -- FOLDER

This repository holds all the IDE's source code: `core/` contains the Daedalus core and Daedalus
Web's bundle script, so one clone builds the whole IDE.

    git clone https://github.com/MrWizardTB/DaedalusDB-IDE.git DaedalusDB
    cd DaedalusDB

Build from inside this folder: `.cargo/config.toml` puts the build in `../.build`, which the
editions share. Tests: `scripts/cargo-safe test -p daedalus-plugin-db`.

| Folder | |
|---|---|
| `app` | `main.rs`: the name, the logo and the list of plugins |
| `plugins/db` | The Database Explorer, results and data editing, consoles, dialogs, completion, new projects |
| `tools` | `db.mjs`, the helper that talks to the databases |
| `core/crates` | The Daedalus core: text, platform, UI and AI. Copied from [Daedalus Platform](https://github.com/MrWizardTB/DaedalusPlatform), branch `fast-v1`, commit 3d327ca |
| `core/assets` | The core's icons, fonts, themes and brand |
| `core/web` | Daedalus Web's bundle script with the pins and tools it reads (v1.0.6) |
| `brand` | Logo and tiles (from the Daedalus Studio brand) |

## How it works

The IDE is Rust (egui). It talks to the databases through a small Node.js helper, one process per connection, with one JSON line per request. The helper uses the usual drivers: pg, mysql2, mssql, oracledb, mongodb, redis and Node's own SQLite.
