# Daedalus DB 1.0.0

An IDE for databases, like DataGrip, on the Daedalus Platform. Free and open source, under the [MIT licence](LICENSE).

It connects to SQLite, PostgreSQL, MySQL/MariaDB, SQL Server, Oracle, MongoDB and Redis, and has:

- a Database Explorer with schemas, tables, views, routines, sequences, columns, indexes, foreign keys and triggers;
- table data in pages, with WHERE and ORDER BY, edited in place and saved in one transaction;
- query consoles, manual transactions with Commit and Rollback, Stop, Explain Plan and query history;
- DDL, export (CSV, TSV, JSON, SQL, Markdown), CSV import and a New Table dialog.

What was tested and what was not is in [docs/scope.md](docs/scope.md); what changed is in [docs/changes.md](docs/changes.md).

## Building

From this folder: `scripts/cargo-safe build -p daedalus-db`. It needs the Daedalus Platform next to it, in `../DaedalusPlatform`.

The database drivers and Node.js come from `../DaedalusWeb/scripts/bundle`. Then `scripts/bundle` puts the helper (`tools/db.mjs`) beside them, in `../.build/lib/dbtools`. To run from source, set `DAEDALUS_BUNDLED` to that `lib` folder.

## How it works

The IDE is Rust (egui). It talks to the databases through a small Node.js helper, one process per connection, with one JSON line per request. The helper uses the usual drivers: pg, mysql2, mssql, oracledb, mongodb, redis and Node's own SQLite.
