# What is new in Daedalus DB

## 1.0.1 (2026-12-27)

- The whole source in one repository: `core/` holds the Daedalus core (Platform 1.0.6, branch
  `fast-v1`, 3d327ca) and Daedalus Web's bundle script, so one clone builds the IDE, with nothing beside it.

## 1.0.0 (2026-12-26)

On Daedalus Platform 1.0.6. The first Daedalus DB: an IDE for databases, like DataGrip.
It grew out of the Database plugin of Daedalus Web.

- **Database Explorer**: schemas, tables, views, routines and sequences; columns with key
  and foreign-key marks, indexes, foreign keys and triggers; a find field. It opens the
  first time a project is opened.
- **Table data** in the Result window: pages, WHERE and ORDER BY, the row count, ordering by
  a click on a column name.
- **Editing data**: cells, NULL, DEFAULT, new and deleted rows, Preview SQL, Submit and
  Revert. Changes are saved in one transaction with bound values, and only when each one
  touches exactly one row.
- **Query consoles** per data source, the data source and the transaction mode in the
  editor's corner, Run This Statement (Ctrl+Enter) and Run All (Ctrl+Alt+Enter).
- **Manual transactions** with Commit and Rollback; any statement opens one, a select too.
- **Stop** cancels the statement on the server.
- **Explain Plan**, **Show DDL**, **Export** (CSV, TSV, JSON, SQL, Markdown), **Import CSV**,
  **New Table**, **Truncate** and **Drop**, **Query History** (Ctrl+Alt+E).
- **Completion** of schemas, tables, views, routines and columns; a dot opens the list.
- The Result window grows for table data.
- **New projects**: SQLite, PostgreSQL and MySQL Database, whose data source (`database.json`)
  appears in the Database Explorer when the project opens.
- CSV, JSON, YAML and Markdown files have colours.
