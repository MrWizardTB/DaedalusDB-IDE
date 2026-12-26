# What Daedalus DB supports

Daedalus DB is an IDE for databases, like DataGrip, on Daedalus Platform 1.0.6.

"Tested" means tried with the real thing for 1.0.0, on Linux x64, with Node.js 24.22.1 and these servers: SQLite 3.53.4 (Node's own), PostgreSQL 18.7 and MySQL 8.4.10, each run locally. Pictures of the running IDE were taken on 2026-12-26.

| | How | Tested |
|---|---|---|
| Data sources | SQLite, PostgreSQL, MySQL/MariaDB, SQL Server, Oracle, MongoDB, Redis; a password is asked when needed and kept in memory only | SQLite, PostgreSQL and MySQL in the IDE. MariaDB, SQL Server, Oracle, MongoDB and Redis **not tried** (their drivers are bundled; the code paths are written, not run) |
| Database Explorer | connection, schema, then tables, views, routines and sequences; a table opens to columns (key and foreign-key marks, type, not null, default), indexes, foreign keys and triggers; a find field; it opens the first time a project is opened | all three: tree, columns, indexes, foreign keys, triggers (SQLite, MySQL), routines and sequences (PostgreSQL). Double-click on a foreign key opens the other table: written, not tried |
| Table data | Open Data: pages of 100 rows, previous/next, the row count, WHERE and ORDER BY fields, a click on a column name orders by it on the server | SQLite: opened, filtered with `id < 4`, ordered by id. Paging and the count on PostgreSQL in the helper's tests |
| Editing data | double-click edits a cell; Set NULL, Set DEFAULT, add and delete rows, revert; changes are tinted until Submit; Preview SQL shows the statements; only tables with a primary key are editable | SQLite in the IDE: a cell changed, a row deleted, a row added, previewed, submitted, read back. A NOT NULL failure was shown and nothing was saved. PostgreSQL and MySQL through the helper |
| How changes are saved | values are bound, never pasted into SQL; all changes go in one transaction (or a savepoint inside an open one); each update and delete must touch exactly one row, or all of it is rolled back; a read-only connection refuses | yes, all three, in the helper's tests |
| Query consoles | a console per data source (`console.sql`, more with New Console); Ctrl+Enter runs the statement at the caret, Ctrl+Alt+Enter all of them; the corner over the editor picks the data source; any `.sql` file can be attached to one | PostgreSQL and SQLite in the IDE |
| Transactions | Tx: Auto or Manual from the corner or the explorer; in Manual the first statement that may write opens a transaction; Commit and Rollback in the corner and the Result header; "Transaction open" shown in the explorer, the corner and the results; a failed transaction is told apart | PostgreSQL in the IDE: an update seen in the same session, rolled back, checked from another session. MySQL in the helper's tests |
| Stop | Stop cancels the running statement on the server (pg_cancel_backend, KILL QUERY, request.cancel, break) | PostgreSQL in the IDE (`pg_sleep(20)` cancelled); MySQL in the helper's tests |
| Explain Plan | EXPLAIN (PostgreSQL, MySQL), EXPLAIN QUERY PLAN (SQLite) of the statement at the caret | PostgreSQL in the IDE |
| DDL | Show DDL of tables, views, functions, procedures, sequences and triggers, opened as an SQL file | a PostgreSQL function in the IDE; tables, views and sequences of PostgreSQL and MySQL, triggers of MySQL, in the helper's tests |
| Export | CSV, TSV, JSON, SQL inserts, Markdown, from a table or a result | a SQLite table to CSV in the IDE (120 rows); JSON and Markdown from PostgreSQL in the helper's tests |
| Import | a CSV file into a table, with or without a header line, in one transaction; empty fields become null; unknown columns are refused before anything is written | 120 rows into an empty SQLite table in the IDE; a duplicate key rolled everything back in the helper's tests |
| New Table | name, columns with type, default, not null and primary key; the statement is shown before it runs | SQLite in the IDE |
| Truncate, Drop | from the explorer, after a confirmation | written, not tried in the IDE |
| Query history | each data source keeps its last 500 statements (`data/history`); Ctrl+Alt+E finds and puts one back into the console | SQLite in the IDE |
| SQL help | colours, completion of keywords, tables and columns from the explorer | completion not tried again since the fork from Daedalus Web |
| Files | CSV (columns in turns of colour), JSON, YAML, Markdown | unit tests |
| Database diagrams, schema compare, data compare, refactoring, an SQL formatter, introspection of other schemas than the default for MySQL, SSH tunnels, SSL settings | | not in 1.0.0 |
| Packages (deb, AppImage, …) | | not in 1.0.0 |
| Windows, macOS | | **no**: Linux only |
