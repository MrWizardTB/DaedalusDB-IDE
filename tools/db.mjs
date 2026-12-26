// db.mjs: one connection to one database, spoken to over stdin and stdout, one JSON
// message for each line. Daedalus DB's own helper, grown from Daedalus Web's.
//   {id, op: "open", kind, host, port, database, user, password, tls, anyCertificate, readOnly, file}
//   {id, op: "tree"}                          schemas, their tables with columns, keys, indexes,
//                                             foreign keys and triggers, views, routines, sequences
//   {id, op: "ddl", schema, name, kind}       the statement that makes it
//   {id, op: "run", text, limit}              rows (at most limit) or what changed
//   {id, op: "apply", changes}                edits of table data, in one transaction
//   {id, op: "mode", manual}                  manual or automatic commit
//   {id, op: "commit"}  {id, op: "rollback"}
//   {id, op: "export", text, format, file, table}   all rows of a statement into a file
//   {id, op: "import", file, schema, table, header, columns}   CSV rows into a table
//   {op: "cancel"}                            stops what runs now; answered with id "cancel"
// The answer has the same id, and "error" when it did not work. Answers to run, apply,
// commit and rollback say with "tx" whether a transaction is open.
import { createInterface } from "node:readline";
import { readFileSync, createWriteStream } from "node:fs";

// A read that still writes, or locks rows: it needs the transaction.
const WRITES_IN_READ = /\b(into|for\s+update|for\s+share|for\s+no\s+key\s+update|nextval|setval|insert|update|delete|merge)\b/i;
const WRITES = /\b(insert|update|delete|merge|drop|create|alter|truncate|grant|revoke|into|call|exec|execute|set|begin|declare)\b/i;
const READ_ONLY = "This connection is read-only. It only runs statements that read.";

// For servers without a session that cannot write.
function refuseWrites(text) {
  // In one go from left to right: a comment sign in a string is no comment.
  const plain = text.replace(/'(?:[^']|'')*'|"[^"]*"|\[[^\]]*\]|--.*|\/\*[\s\S]*?\*\//g, (m) => (/^['"[]/.test(m) ? "x" : " "));
  if (!/^\s*(select|with|explain|show|describe)\b/i.test(plain) || WRITES.test(plain)) throw new Error(READ_ONLY);
}

// Binary values longer than this are shown cut, and can never be written back.
const SHOWN_BYTES = 64;

function cell(v) {
  if (v === null || v === undefined) return null;
  if (typeof v === "string") return v;
  if (v instanceof Date) return v.toISOString();
  if (v instanceof Uint8Array) return `0x${Buffer.from(v.subarray(0, SHOWN_BYTES)).toString("hex")}${v.length > SHOWN_BYTES ? "…" : ""}`;
  if (typeof v === "object") return JSON.stringify(v, (_, x) => (typeof x === "bigint" ? String(x) : x));
  return String(v);
}

// Whole values, for files: binary as hex without a cut.
function whole(v) {
  if (v instanceof Uint8Array) return `0x${Buffer.from(v).toString("hex")}`;
  return cell(v);
}

const table = (columns, rows, limit) => ({
  columns,
  rows: rows.slice(0, limit).map((r) => r.map(cell)),
  more: rows.length > limit,
});
const changed = (n, text) => ({
  columns: [],
  rows: [],
  note: n >= 0 && /\b(insert|update|delete|merge|replace|copy)\b/i.test(text) ? `${n} row${n === 1 ? "" : "s"} changed` : "Done",
});

// A yes from any database: true, 't' (PostgreSQL's text), 1, '1', 'YES', 'k'.
const yes = (v) => v != null && ![false, 0, "0", "f", "false", "NO", "N", ""].includes(v);

// The pieces of a schema, read with one query each, become the tree:
//   columns:  [schema, table, kind, column, type, key?, notNull?, default]
//             kind: t table, v view, m materialized view, f foreign table
//   indexes:  [schema, table, name, unique?, primary?, columns (comma-separated)]
//   foreign:  [schema, table, name, columns, refSchema, refTable, refColumns]
//   triggers: [schema, table, name]
//   routines: [schema, name, kind (function or procedure), arguments]
//   sequences:[schema, name]
function tree({ columns = [], indexes = [], foreign = [], triggers = [], routines = [], sequences = [] }) {
  const groups = new Map();
  const group = (s) => {
    if (!groups.has(s)) groups.set(s, new Map());
    return groups.get(s);
  };
  const KINDS = { v: "view", m: "materialized view", f: "foreign table" };
  for (const [schema, name, kind, column, type, key, notNull, dflt] of columns) {
    const items = group(schema);
    if (!items.has(name)) items.set(name, { name, kind: KINDS[kind] ?? "table", columns: [], indexes: [], keys: [], triggers: [] });
    if (column) {
      items.get(name).columns.push({
        name: column, type: String(type).toLowerCase(), key: yes(key), notNull: yes(notNull), default: dflt == null ? null : String(dflt),
      });
    }
  }
  const at = (schema, name) => groups.get(schema)?.get(name);
  const list = (s) => (s == null ? [] : String(s).split(",").filter(Boolean));
  for (const [schema, t, name, unique, primary, cols] of indexes) {
    at(schema, t)?.indexes.push({ name, unique: yes(unique), primary: yes(primary), columns: list(cols) });
  }
  for (const [schema, t, name, cols, rs, rt, rc] of foreign) {
    at(schema, t)?.keys.push({ name, columns: list(cols), refSchema: rs, refTable: rt, refColumns: list(rc) });
  }
  for (const [schema, t, name] of triggers) at(schema, t)?.triggers.push(name);
  const extra = (schema, item) => group(schema).set(`\u0000${item.kind}\u0000${item.name}\u0000${item.arguments ?? ""}`, item);
  for (const [schema, name, kind, args] of routines) {
    extra(schema, { name, kind: kind === "procedure" ? "procedure" : "function", arguments: args ?? "", columns: [] });
  }
  for (const [schema, name] of sequences) extra(schema, { name, kind: "sequence", columns: [] });
  return { groups: [...groups].map(([name, items]) => ({ name, items: [...items.values()] })) };
}

// How each database writes names and places for values.
const quote = {
  sqlserver: (n) => `[${String(n).replace(/]/g, "]]")}]`,
  mysql: (n) => `\`${String(n).replace(/`/g, "``")}\``,
  other: (n) => `"${String(n).replace(/"/g, '""')}"`,
};
const q = (kind, n) => (quote[kind] ?? quote.other)(n);
const place = { postgresql: (i) => `$${i}`, sqlserver: (i) => `@p${i}`, oracle: (i) => `:${i}` };
const ph = (kind, i) => (place[kind] ?? (() => "?"))(i);
const full = (kind, schema, name) => (kind === "sqlite" && (!schema || schema === "main") ? q(kind, name) : `${q(kind, schema)}.${q(kind, name)}`);

// One edit as a statement with places for its values.
function statement(kind, c) {
  const t = full(kind, c.schema, c.table);
  const values = [];
  const add = (v) => {
    values.push(v);
    return ph(kind, values.length);
  };
  const where = (key) =>
    Object.entries(key)
      .map(([k, v]) => (v === null ? `${q(kind, k)} is null` : `${q(kind, k)} = ${add(v)}`))
      .join(" and ");
  if (c.op === "update") {
    const set = Object.entries(c.set).map(([k, v]) => `${q(kind, k)} = ${add(v)}`).join(", ");
    return { text: `update ${t} set ${set} where ${where(c.key)}`, values, one: true };
  }
  if (c.op === "delete") return { text: `delete from ${t} where ${where(c.key)}`, values, one: true };
  const cols = Object.keys(c.values);
  if (!cols.length) {
    const none = kind === "mysql" ? "() values ()" : "default values";
    return { text: `insert into ${t} ${none}`, values, one: false };
  }
  const v = cols.map((k) => add(c.values[k]));
  return { text: `insert into ${t} (${cols.map((k) => q(kind, k)).join(", ")}) values (${v.join(", ")})`, values, one: false };
}

const open = {
  async postgresql(o) {
    const { default: pg } = await import("pg");
    const raw = { getTypeParser: () => (v) => v };
    const settings = {
      host: o.host, port: o.port || 5432, database: o.database || o.user, user: o.user, password: o.password,
      ssl: o.tls ? { rejectUnauthorized: !o.anyCertificate } : false,
      connectionTimeoutMillis: 15000, application_name: "Daedalus DB", types: raw,
      options: o.readOnly ? "-c default_transaction_read_only=on" : undefined,
    };
    const c = new pg.Client(settings);
    c.on("error", gone);
    await c.connect();
    // I idle, T in a transaction, E in a failed one.
    let status = "I";
    c.connection.on("readyForQuery", (m) => (status = m.status));
    // The second connection reads the schema and stops queries, even while the first
    // waits in a failed transaction.
    let side;
    const meta = async () => {
      if (!side) {
        side = new pg.Client({ ...settings, application_name: "Daedalus DB (schema)" });
        side.on("error", () => (side = undefined));
        await side.connect();
      }
      return (text, values) => side.query({ text, values, rowMode: "array" }).then((r) => r.rows);
    };
    const ask = (text, values) => c.query({ text, values, rowMode: "array" });
    const SYSTEM = "n.nspname not in ('pg_catalog','information_schema') and n.nspname not like 'pg\\_%'";
    return {
      version: (await ask("show server_version")).rows[0][0],
      async tree() {
        const m = await meta();
        return tree({
          columns: await m(`
            select n.nspname, c.relname, case c.relkind when 'v' then 'v' when 'm' then 'm' when 'f' then 'f' else 't' end,
                   a.attname, format_type(a.atttypid, a.atttypmod),
                   (select 'k' from pg_index i where i.indrelid = c.oid and i.indisprimary and a.attnum = any(i.indkey)),
                   a.attnotnull, pg_get_expr(d.adbin, d.adrelid)
            from pg_class c join pg_namespace n on n.oid = c.relnamespace
            left join pg_attribute a on a.attrelid = c.oid and a.attnum > 0 and not a.attisdropped
            left join pg_attrdef d on d.adrelid = c.oid and d.adnum = a.attnum
            where c.relkind in ('r','v','m','p','f') and not c.relispartition and ${SYSTEM}
            order by n.nspname = 'public' desc, 1, 2, a.attnum`),
          indexes: await m(`
            select n.nspname, t.relname, i.relname, x.indisunique, x.indisprimary,
                   array_to_string(array(select coalesce(a.attname, '(' || pg_get_indexdef(x.indexrelid, k.o::int, true) || ')')
                     from unnest(x.indkey) with ordinality k(n, o) left join pg_attribute a on a.attrelid = t.oid and a.attnum = k.n
                     order by k.o), ',')
            from pg_index x join pg_class i on i.oid = x.indexrelid join pg_class t on t.oid = x.indrelid
            join pg_namespace n on n.oid = t.relnamespace where ${SYSTEM} order by 1, 2, x.indisprimary desc, 3`),
          foreign: await m(`
            select n.nspname, t.relname, k.conname,
                   array_to_string(array(select a.attname from unnest(k.conkey) with ordinality c(n, o)
                     join pg_attribute a on a.attrelid = k.conrelid and a.attnum = c.n order by c.o), ','),
                   rn.nspname, r.relname,
                   array_to_string(array(select a.attname from unnest(k.confkey) with ordinality c(n, o)
                     join pg_attribute a on a.attrelid = k.confrelid and a.attnum = c.n order by c.o), ',')
            from pg_constraint k join pg_class t on t.oid = k.conrelid join pg_namespace n on n.oid = t.relnamespace
            join pg_class r on r.oid = k.confrelid join pg_namespace rn on rn.oid = r.relnamespace
            where k.contype = 'f' and ${SYSTEM} order by 1, 2, 3`),
          triggers: await m(`
            select n.nspname, t.relname, g.tgname from pg_trigger g join pg_class t on t.oid = g.tgrelid
            join pg_namespace n on n.oid = t.relnamespace where not g.tgisinternal and ${SYSTEM} order by 1, 2, 3`),
          routines: await m(`
            select n.nspname, p.proname, case p.prokind when 'p' then 'procedure' else 'function' end,
                   pg_get_function_identity_arguments(p.oid)
            from pg_proc p join pg_namespace n on n.oid = p.pronamespace
            where ${SYSTEM} and p.prokind in ('f','p')
              and not exists (select 1 from pg_depend d where d.objid = p.oid and d.deptype = 'e') order by 1, 2`),
          sequences: await m(`
            select n.nspname, c.relname from pg_class c join pg_namespace n on n.oid = c.relnamespace
            where c.relkind = 'S' and ${SYSTEM} order by 1, 2`),
        });
      },
      async ddl(schema, name, kind, args) {
        const m = await meta();
        const one = async (text, values) => (await m(text, values))[0]?.[0];
        const rel = `${q("postgresql", schema)}.${q("postgresql", name)}`;
        if (kind === "function" || kind === "procedure") {
          const oid = await one(`select p.oid from pg_proc p join pg_namespace n on n.oid = p.pronamespace
            where n.nspname = $1 and p.proname = $2 and pg_get_function_identity_arguments(p.oid) = $3`, [schema, name, args ?? ""]);
          if (oid == null) throw new Error(`There is no ${kind} ${schema}.${name}(${args ?? ""}).`);
          return `${await one("select pg_get_functiondef($1::oid)", [oid])};`;
        }
        if (kind === "trigger") {
          return `${await one(`select pg_get_triggerdef(g.oid, true) from pg_trigger g join pg_class t on t.oid = g.tgrelid
            join pg_namespace n on n.oid = t.relnamespace where n.nspname = $1 and g.tgname = $2`, [schema, name])};`;
        }
        if (kind === "sequence") {
          const [s = null] = await m("select data_type, start_value, increment_by, min_value, max_value, cache_size, cycle from pg_sequences where schemaname = $1 and sequencename = $2", [schema, name]);
          if (!s) throw new Error(`There is no sequence ${schema}.${name}.`);
          return `create sequence ${rel} as ${s[0]}\n    start ${s[1]} increment ${s[2]} minvalue ${s[3]} maxvalue ${s[4]} cache ${s[5]}${yes(s[6]) ? " cycle" : ""};`;
        }
        const oid = await one("select c.oid from pg_class c join pg_namespace n on n.oid = c.relnamespace where n.nspname = $1 and c.relname = $2", [schema, name]);
        if (oid == null) throw new Error(`There is no ${schema}.${name}.`);
        const relkind = await one("select relkind from pg_class where oid = $1::oid", [oid]);
        if (relkind === "v" || relkind === "m") {
          const what = relkind === "m" ? "materialized view" : "or replace view";
          return `create ${what} ${rel} as\n${(await one("select pg_get_viewdef($1::oid, true)", [oid])).trimEnd()}`;
        }
        const cols = await m(`select a.attname, format_type(a.atttypid, a.atttypmod), a.attnotnull, pg_get_expr(d.adbin, d.adrelid), a.attidentity, a.attgenerated
          from pg_attribute a left join pg_attrdef d on d.adrelid = a.attrelid and d.adnum = a.attnum
          where a.attrelid = $1::oid and a.attnum > 0 and not a.attisdropped order by a.attnum`, [oid]);
        const lines = cols.map(([n, t, nn, d, ident, gen]) => {
          let s = `    ${q("postgresql", n)} ${t}`;
          nn = yes(nn);
          if (ident) s += ` generated ${ident === "a" ? "always" : "by default"} as identity`;
          else if (gen === "s") s += ` generated always as (${d}) stored`;
          else if (d != null) s += ` default ${d}`;
          return nn ? `${s} not null` : s;
        });
        for (const [n, def] of await m("select conname, pg_get_constraintdef(oid, true) from pg_constraint where conrelid = $1::oid and contype in ('p','u','f','c','x') order by contype = 'p' desc, contype, conname", [oid])) {
          lines.push(`    constraint ${q("postgresql", n)} ${def}`);
        }
        let out = `create table ${rel}\n(\n${lines.join(",\n")}\n);\n`;
        for (const [def] of await m("select pg_get_indexdef(x.indexrelid) from pg_index x where x.indrelid = $1::oid and not exists (select 1 from pg_constraint k where k.conindid = x.indexrelid) order by 1", [oid])) {
          out += `\n${def};`;
        }
        for (const [def] of await m("select pg_get_triggerdef(oid, true) from pg_trigger where tgrelid = $1::oid and not tgisinternal order by tgname", [oid])) out += `\n${def};`;
        const comment = await one("select obj_description($1::oid, 'pg_class')", [oid]);
        if (comment) out += `\n\ncomment on table ${rel} is '${comment.replace(/'/g, "''")}';`;
        return out.trimEnd();
      },
      async run(text, limit) {
        // Only as many rows as are shown leave the server.
        const qy = new pg.Query({ text, rowMode: "array", rows: limit + 1, types: raw });
        // The driver would go on to read all rows, and after an error with a
        // limit it would wait for ever: the server wants one "sync" each time.
        let synced = false;
        const sync = (connection) => {
          if (!synced) connection.sync();
          synced = true;
        };
        qy.handlePortalSuspended = sync;
        const [complete, failed] = [qy.handleCommandComplete, qy.handleError];
        qy.handleCommandComplete = function (...a) {
          synced = true;
          complete.apply(this, a);
        };
        qy.handleError = function (e, connection) {
          sync(connection);
          failed.call(this, e, connection);
        };
        const r = await new Promise((yes, no) => {
          qy.callback = (e, r) => (e ? no(e) : yes(r));
          c.query(qy);
        });
        return r.fields.length ? table(r.fields.map((f) => f.name), r.rows, limit) : changed(r.rowCount, text);
      },
      async all(text) {
        const r = await c.query({ text, rowMode: "array", types: raw });
        return { columns: r.fields.map((f) => f.name), rows: r.rows };
      },
      exec: async (text, values) => (await ask(text, values)).rowCount,
      begin: () => ask("begin"),
      commit: () => ask("commit"),
      rollback: () => ask("rollback"),
      savepoint: (n) => ask(`savepoint ${n}`),
      release: (n) => ask(`release savepoint ${n}`),
      undo: (n) => ask(`rollback to savepoint ${n}`),
      inTx: () => status !== "I",
      failedTx: () => status === "E",
      async cancel() {
        const m = await meta();
        await m("select pg_cancel_backend($1)", [c.processID]);
      },
    };
  },

  async mysql(o) {
    const { default: mysql } = await import("mysql2/promise");
    const settings = {
      host: o.host, port: o.port || 3306, database: o.database || undefined, user: o.user, password: o.password,
      ssl: o.tls ? { rejectUnauthorized: !o.anyCertificate } : undefined,
      // On this computer nobody sits in between.
      allowPublicKeyRetrieval: /^(localhost|127\.|::1)/.test(o.host),
      connectTimeout: 15000, rowsAsArray: true, dateStrings: true, supportBigNumbers: true, bigNumberStrings: true,
    };
    const c = await mysql.createConnection(settings);
    c.on("error", gone);
    if (o.readOnly) await c.query("set session transaction read only");
    const [[[version]]] = await c.query("select version()");
    let side;
    const meta = async () => {
      if (!side) {
        side = await mysql.createConnection(settings);
        side.on("error", () => (side = undefined));
      }
      return async (text, values) => (await side.query(text, values))[0];
    };
    let manual = false;
    let open = false;
    const SYSTEM = "not in ('mysql','sys','performance_schema','information_schema')";
    return {
      version,
      async tree() {
        const m = await meta();
        const here = "(select database())";
        return tree({
          columns: await m(`
            select c.table_schema, c.table_name, if(t.table_type like '%VIEW', 'v', 't'), c.column_name, c.column_type,
                   if(c.column_key = 'PRI', 'k', null), c.is_nullable = 'NO', c.column_default
            from information_schema.columns c join information_schema.tables t using (table_schema, table_name)
            where c.table_schema ${SYSTEM} order by c.table_schema = ${here} desc, 1, 2, c.ordinal_position`),
          indexes: await m(`
            select table_schema, table_name, index_name, max(non_unique) = 0, index_name = 'PRIMARY',
                   group_concat(coalesce(column_name, concat('(', expression, ')')) order by seq_in_index separator ',')
            from information_schema.statistics where table_schema ${SYSTEM}
            group by table_schema, table_name, index_name order by 1, 2, index_name = 'PRIMARY' desc, 3`),
          foreign: await m(`
            select table_schema, table_name, constraint_name, group_concat(column_name order by ordinal_position separator ','),
                   referenced_table_schema, referenced_table_name,
                   group_concat(referenced_column_name order by ordinal_position separator ',')
            from information_schema.key_column_usage where referenced_table_name is not null and table_schema ${SYSTEM}
            group by table_schema, table_name, constraint_name, referenced_table_schema, referenced_table_name order by 1, 2, 3`),
          triggers: await m(`select trigger_schema, event_object_table, trigger_name from information_schema.triggers
            where trigger_schema ${SYSTEM} order by 1, 2, 3`),
          routines: await m(`select routine_schema, routine_name, lower(routine_type), '' from information_schema.routines
            where routine_schema ${SYSTEM} order by 1, 2`),
        });
      },
      async ddl(schema, name, kind) {
        const m = await meta();
        const what = { function: "function", procedure: "procedure", trigger: "trigger", view: "view" }[kind] ?? "table";
        const [row] = await m(`show create ${what} ${q("mysql", schema)}.${q("mysql", name)}`);
        // The statement is the second column for tables and views, the third for the others.
        const text = what === "table" || what === "view" ? row[1] : row[2];
        return `${text};`;
      },
      async run(text, limit) {
        await c.query(`set session sql_select_limit = ${limit + 1}`);
        const [rows, fields] = await c.query(text);
        if (manual && !/^\s*(commit|rollback)\b/i.test(text)) open = true;
        if (/^\s*(commit|rollback)\b/i.test(text)) open = false;
        if (/^\s*(begin|start\s+transaction)\b/i.test(text)) open = true;
        return fields ? table(fields.map((f) => f.name), rows, limit) : changed(Array.isArray(rows) ? 0 : rows.affectedRows, text);
      },
      async all(text) {
        await c.query("set session sql_select_limit = default");
        const [rows, fields] = await c.query(text);
        return { columns: (fields ?? []).map((f) => f.name), rows: fields ? rows : [] };
      },
      exec: async (text, values) => (await c.query(text, values))[0].affectedRows,
      begin: async () => {
        await c.query("start transaction");
        open = true;
      },
      commit: async () => {
        await c.query("commit");
        open = false;
      },
      rollback: async () => {
        await c.query("rollback");
        open = false;
      },
      savepoint: (n) => c.query(`savepoint ${n}`),
      release: (n) => c.query(`release savepoint ${n}`),
      undo: (n) => c.query(`rollback to savepoint ${n}`),
      async setManual(on) {
        manual = on;
        await c.query(`set autocommit = ${on ? 0 : 1}`);
        if (!on) open = false;
      },
      inTx: () => open,
      async cancel() {
        const m = await meta();
        await m(`kill query ${Number(c.threadId)}`);
      },
    };
  },

  async sqlite(o) {
    const { DatabaseSync } = await import("node:sqlite");
    const { existsSync } = await import("node:fs");
    if (!existsSync(o.file)) throw new Error(`There is no file ${o.file}`);
    const d = new DatabaseSync(o.file, { readOnly: Boolean(o.readOnly), timeout: 5000 });
    const all = (text, ...a) => {
      const s = d.prepare(text);
      s.setReturnArrays(true);
      return s.all(...a);
    };
    const exec = (text) => d.exec(text);
    return {
      version: all("select sqlite_version()")[0][0],
      tree() {
        const tables = "m.type in ('table','view') and m.name not like 'sqlite\\_%' escape '\\'";
        return tree({
          columns: all(`
            select 'main', m.name, case m.type when 'view' then 'v' else 't' end, c.name, c.type, c.pk, c."notnull", c.dflt_value
            from sqlite_master m, pragma_table_info(m.name) c where ${tables} order by m.name, c.cid`),
          indexes: all(`
            select 'main', m.name, i.name, i."unique", i.origin = 'pk',
                   (select group_concat(coalesce(x.name, '(expression)'), ',') from pragma_index_info(i.name) x)
            from sqlite_master m, pragma_index_list(m.name) i where m.type = 'table' and m.name not like 'sqlite\\_%' escape '\\'
            order by m.name, i.origin = 'pk' desc, i.name`),
          foreign: all(`
            select 'main', m.name, 'fk_' || m.name || '_' || f.id, group_concat(f."from", ','), 'main', f."table", group_concat(f."to", ',')
            from sqlite_master m, pragma_foreign_key_list(m.name) f where m.type = 'table'
            group by m.name, f.id order by m.name, f.id`),
          triggers: all("select 'main', tbl_name, name from sqlite_master where type = 'trigger' order by 2, 3"),
        });
      },
      ddl(schema, name, kind) {
        const own = all("select sql from sqlite_master where name = ?", name)[0]?.[0];
        if (!own) throw new Error(`There is no ${name}.`);
        let out = `${own};`;
        if (kind === "table") {
          for (const [s] of all("select sql from sqlite_master where tbl_name = ? and type in ('index','trigger') and sql is not null order by type, name", name)) out += `\n\n${s};`;
        }
        return out;
      },
      run(text, limit) {
        const s = d.prepare(text);
        s.setReturnArrays(true);
        s.setReadBigInts(true);
        const columns = s.columns().map((c) => c.name);
        if (!columns.length) return changed(Number(s.run().changes), text);
        const rows = [];
        for (const r of s.iterate()) if (rows.push(r) > limit) break;
        return table(columns, rows, limit);
      },
      all(text) {
        const s = d.prepare(text);
        s.setReturnArrays(true);
        s.setReadBigInts(true);
        const columns = s.columns().map((c) => c.name);
        return { columns, rows: columns.length ? s.all() : (s.run(), []) };
      },
      exec: (text, values) => Number(d.prepare(text).run(...values).changes),
      begin: () => exec("begin"),
      commit: () => exec("commit"),
      rollback: () => exec("rollback"),
      savepoint: (n) => exec(`savepoint ${n}`),
      release: (n) => exec(`release ${n}`),
      undo: (n) => exec(`rollback to ${n}`),
      inTx: () => d.isTransaction,
    };
  },

  async sqlserver(o) {
    const { default: sql } = await import("mssql");
    const c = await new sql.ConnectionPool({
      server: o.host, port: o.port || 1433, database: o.database || undefined, user: o.user, password: o.password,
      options: { encrypt: Boolean(o.tls), trustServerCertificate: Boolean(o.anyCertificate), readOnlyIntent: Boolean(o.readOnly), appName: "Daedalus DB" },
      connectionTimeout: 30000, requestTimeout: 0, arrayRowMode: true, pool: { min: 1, max: 2 },
    }).connect();
    c.on("error", gone);
    // A transaction holds one connection of the pool for itself.
    let tx;
    let current;
    const request = () => {
      current = tx ? new sql.Request(tx) : c.request();
      return current;
    };
    const ask = async (text) => (await c.request().query(text)).recordset ?? [];
    return {
      version: (await ask("select cast(serverproperty('ProductVersion') as varchar(40))"))[0][0],
      async tree() {
        return tree({
          columns: await ask(`
            select s.name, o.name, case o.type when 'V' then 'v' else 't' end, c.name,
                   t.name + case when t.name in ('varchar','nvarchar','char','nchar','varbinary','binary')
                     then '(' + case when c.max_length = -1 then 'max' else cast(case when t.name like 'n%' then c.max_length / 2 else c.max_length end as varchar(10)) end + ')'
                     when t.name in ('decimal','numeric') then '(' + cast(c.precision as varchar(5)) + ',' + cast(c.scale as varchar(5)) + ')' else '' end,
                   (select max('k') from sys.index_columns ic join sys.indexes i on i.object_id = ic.object_id and i.index_id = ic.index_id
                    where i.is_primary_key = 1 and ic.object_id = o.object_id and ic.column_id = c.column_id),
                   case when c.is_nullable = 0 then 1 end, object_definition(c.default_object_id)
            from sys.objects o join sys.schemas s on s.schema_id = o.schema_id join sys.columns c on c.object_id = o.object_id
            join sys.types t on t.user_type_id = c.user_type_id where o.type in ('U','V') and o.is_ms_shipped = 0
            order by s.name, o.name, c.column_id`),
          indexes: await ask(`
            select s.name, o.name, i.name, case when i.is_unique = 1 then 1 end, case when i.is_primary_key = 1 then 1 end,
                   stuff((select ',' + c.name from sys.index_columns ic join sys.columns c on c.object_id = ic.object_id and c.column_id = ic.column_id
                          where ic.object_id = i.object_id and ic.index_id = i.index_id and ic.is_included_column = 0
                          order by ic.key_ordinal for xml path('')), 1, 1, '')
            from sys.indexes i join sys.objects o on o.object_id = i.object_id join sys.schemas s on s.schema_id = o.schema_id
            where o.type = 'U' and o.is_ms_shipped = 0 and i.name is not null order by 1, 2, i.is_primary_key desc, 3`),
          foreign: await ask(`
            select s.name, t.name, f.name,
                   stuff((select ',' + c.name from sys.foreign_key_columns k join sys.columns c on c.object_id = k.parent_object_id and c.column_id = k.parent_column_id
                          where k.constraint_object_id = f.object_id order by k.constraint_column_id for xml path('')), 1, 1, ''),
                   rs.name, r.name,
                   stuff((select ',' + c.name from sys.foreign_key_columns k join sys.columns c on c.object_id = k.referenced_object_id and c.column_id = k.referenced_column_id
                          where k.constraint_object_id = f.object_id order by k.constraint_column_id for xml path('')), 1, 1, '')
            from sys.foreign_keys f join sys.tables t on t.object_id = f.parent_object_id join sys.schemas s on s.schema_id = t.schema_id
            join sys.tables r on r.object_id = f.referenced_object_id join sys.schemas rs on rs.schema_id = r.schema_id order by 1, 2, 3`),
          triggers: await ask(`select s.name, o.name, g.name from sys.triggers g join sys.objects o on o.object_id = g.parent_id
            join sys.schemas s on s.schema_id = o.schema_id order by 1, 2, 3`),
          routines: await ask(`select s.name, o.name, case when o.type = 'P' then 'procedure' else 'function' end, ''
            from sys.objects o join sys.schemas s on s.schema_id = o.schema_id where o.type in ('P','FN','IF','TF') and o.is_ms_shipped = 0 order by 1, 2`),
          sequences: await ask("select s.name, q.name from sys.sequences q join sys.schemas s on s.schema_id = q.schema_id order by 1, 2"),
        });
      },
      async ddl(schema, name, kind) {
        const id = `${q("sqlserver", schema)}.${q("sqlserver", name)}`;
        if (kind !== "table") {
          const r = c.request();
          r.input("n", id);
          const [[text]] = (await r.query("select object_definition(object_id(@n))")).recordset;
          if (!text) throw new Error(`The statement of ${name} is not readable.`);
          return text.trim();
        }
        const r = c.request();
        r.input("n", id);
        const cols = (await r.query(`select c.name, type_name(c.user_type_id), c.max_length, c.precision, c.scale, c.is_nullable, c.is_identity, object_definition(c.default_object_id)
          from sys.columns c where c.object_id = object_id(@n) order by c.column_id`)).recordset;
        const lines = cols.map(([n, t, len, p, s, nullable, ident, d]) => {
          let type = t;
          if (/char|binary/.test(t)) type += `(${len === -1 ? "max" : /^n/.test(t) ? len / 2 : len})`;
          if (/decimal|numeric/.test(t)) type += `(${p},${s})`;
          return `    ${q("sqlserver", n)} ${type}${ident ? " identity" : ""}${d ? ` default ${d}` : ""}${nullable ? "" : " not null"}`;
        });
        const k = c.request();
        k.input("n", id);
        const pk = (await k.query(`select i.name, c.name from sys.indexes i join sys.index_columns ic on ic.object_id = i.object_id and ic.index_id = i.index_id
          join sys.columns c on c.object_id = ic.object_id and c.column_id = ic.column_id where i.object_id = object_id(@n) and i.is_primary_key = 1 order by ic.key_ordinal`)).recordset;
        if (pk.length) lines.push(`    constraint ${q("sqlserver", pk[0][0])} primary key (${pk.map((x) => q("sqlserver", x[1])).join(", ")})`);
        return `create table ${id}\n(\n${lines.join(",\n")}\n);`;
      },
      run(text, limit) {
        if (o.readOnly) refuseWrites(text);
        return new Promise((yes, no) => {
          const r = request();
          r.stream = true;
          let columns;
          const rows = [];
          r.on("recordset", (f) => (columns ??= (Array.isArray(f) ? f : Object.values(f)).map((x) => x.name)));
          r.on("row", (x) => {
            if (rows.length <= limit && rows.push(x) > limit) r.cancel();
          });
          r.on("error", (e) => (rows.length > limit ? null : no(e)));
          r.on("done", (e) => yes(columns ? table(columns, rows, limit) : changed(e.rowsAffected?.[0], text)));
          r.query(text);
        });
      },
      async all(text) {
        if (o.readOnly) refuseWrites(text);
        const r = await request().query(text);
        const cols = r.recordset?.columns ? Object.values(r.recordset.columns).sort((a, b) => a.index - b.index).map((x) => x.name) : [];
        return { columns: cols, rows: r.recordset ?? [] };
      },
      async exec(text, values) {
        const r = request();
        values.forEach((v, i) => r.input(`p${i + 1}`, v));
        return (await r.query(text)).rowsAffected?.[0] ?? 0;
      },
      async begin() {
        tx = new sql.Transaction(c);
        await tx.begin();
      },
      async commit() {
        await tx?.commit();
        tx = undefined;
      },
      async rollback() {
        await tx?.rollback();
        tx = undefined;
      },
      savepoint: (n) => request().query(`save transaction ${n}`),
      release: async () => {},
      undo: (n) => request().query(`rollback transaction ${n}`),
      inTx: () => Boolean(tx),
      cancel: async () => current?.cancel(),
    };
  },

  async oracle(o) {
    const { default: ora } = await import("oracledb");
    ora.fetchAsString = [ora.DATE, ora.NUMBER, ora.CLOB];
    const c = await ora.getConnection({
      user: o.user, password: o.password,
      connectString: `${o.tls ? "tcps" : "tcp"}://${o.host}:${o.port || 1521}/${o.database || "FREEPDB1"}`,
      ...(o.anyCertificate ? { sslServerDNMatch: false } : {}),
    });
    let manual = false;
    let open = false;
    const ask = async (text, values = []) => (await c.execute(text, values)).rows ?? [];
    return {
      version: c.oracleServerVersionString,
      async tree() {
        return tree({
          columns: await ask(`
            select user, c.table_name, (select 'v' from user_views v where v.view_name = c.table_name), c.column_name,
                   lower(c.data_type) || case when c.data_type in ('VARCHAR2','NVARCHAR2','CHAR','RAW') then '(' || c.char_length || ')' end,
                   (select max('k') from user_cons_columns k join user_constraints u on u.constraint_name = k.constraint_name
                    where u.constraint_type = 'P' and k.table_name = c.table_name and k.column_name = c.column_name),
                   case when c.nullable = 'N' then 1 end, null
            from user_tab_columns c where c.table_name not like 'BIN$%' order by c.table_name, c.column_id`),
          indexes: await ask(`
            select user, i.table_name, i.index_name, case when i.uniqueness = 'UNIQUE' then 1 end,
                   (select max(1) from user_constraints u where u.index_name = i.index_name and u.constraint_type = 'P'),
                   (select listagg(column_name, ',') within group (order by column_position) from user_ind_columns x where x.index_name = i.index_name)
            from user_indexes i where i.table_name not like 'BIN$%' order by 2, 3`),
          foreign: await ask(`
            select user, u.table_name, u.constraint_name,
                   (select listagg(column_name, ',') within group (order by position) from user_cons_columns k where k.constraint_name = u.constraint_name),
                   r.owner, r.table_name,
                   (select listagg(column_name, ',') within group (order by position) from user_cons_columns k where k.constraint_name = r.constraint_name)
            from user_constraints u join all_constraints r on r.owner = u.r_owner and r.constraint_name = u.r_constraint_name
            where u.constraint_type = 'R' order by 2, 3`),
          triggers: await ask("select user, table_name, trigger_name from user_triggers where table_name is not null order by 2, 3"),
          routines: await ask("select user, object_name, lower(object_type), '' from user_objects where object_type in ('FUNCTION','PROCEDURE') order by 2"),
          sequences: await ask("select user, sequence_name from user_sequences order by 2"),
        });
      },
      async ddl(schema, name, kind) {
        const type = { "materialized view": "MATERIALIZED_VIEW" }[kind] ?? kind.toUpperCase();
        const r = await c.execute("select dbms_metadata.get_ddl(:1, :2, :3) from dual", [type, name, schema], { fetchInfo: { "DBMS_METADATA.GET_DDL(:1,:2,:3)": { type: ora.STRING } } });
        return String(r.rows[0][0]).trim();
      },
      async run(text, limit) {
        if (o.readOnly) refuseWrites(text);
        const r = await c.execute(text, [], { maxRows: limit + 1, autoCommit: !manual });
        if (manual && r.rowsAffected) open = true;
        return r.metaData ? table(r.metaData.map((m) => m.name), r.rows, limit) : changed(r.rowsAffected, text);
      },
      async all(text) {
        if (o.readOnly) refuseWrites(text);
        const r = await c.execute(text, [], { autoCommit: !manual });
        return { columns: (r.metaData ?? []).map((m) => m.name), rows: r.rows ?? [] };
      },
      exec: async (text, values) => (await c.execute(text, values, { autoCommit: false })).rowsAffected ?? 0,
      begin: async () => {
        open = true;
      },
      commit: async () => {
        await c.commit();
        open = false;
      },
      rollback: async () => {
        await c.rollback();
        open = false;
      },
      savepoint: (n) => c.execute(`savepoint ${n}`),
      release: async () => {},
      undo: (n) => c.execute(`rollback to savepoint ${n}`),
      setManual: async (on) => {
        manual = on;
      },
      inTx: () => open,
      cancel: () => c.break(),
    };
  },

  async mongodb(o) {
    const { MongoClient, ObjectId, Long, Decimal128 } = await import("mongodb");
    const vm = await import("node:vm");
    const auth = o.user ? `${encodeURIComponent(o.user)}:${encodeURIComponent(o.password ?? "")}@` : "";
    // Cloud addresses have no port and are looked up by name.
    const url = o.srv ? `mongodb+srv://${auth}${o.host}/` : `mongodb://${auth}${o.host}:${o.port || 27017}/`;
    const c = new MongoClient(url, {
      serverSelectionTimeoutMS: 15000, appName: "Daedalus DB", promoteLongs: false,
      ...(o.tls ? { tls: true, tlsAllowInvalidCertificates: Boolean(o.anyCertificate) } : {}),
    });
    await c.connect();
    const db = c.db(o.database || "test");
    const READS = ["find", "findOne", "aggregate", "countDocuments", "estimatedDocumentCount", "distinct", "indexes", "listIndexes"];
    const collection = (name) =>
      new Proxy(db.collection(name), {
        get(t, k) {
          const v = t[k];
          if (typeof v !== "function") return v;
          return (...a) => {
            const writes = !READS.includes(k) || (k === "aggregate" && /"\$(out|merge)"/.test(JSON.stringify(a)));
            if (o.readOnly && writes) throw new Error("This connection is read-only. It only runs commands that read.");
            // As in the shell, the second argument of find is what to show.
            if (/^find(One)?$/.test(k) && a[1] && !a[1].projection) a[1] = { projection: a[1] };
            return v.apply(t, a);
          };
        },
      });
    const shell = new Proxy({}, {
      get: (_, k) => {
        if (k === "getCollection") return collection;
        if (k === "getCollectionNames") return async () => (await db.listCollections().toArray()).map((x) => ({ name: x.name }));
        if (k === "runCommand" || k === "command") {
          if (o.readOnly) throw new Error("This connection is read-only. It only runs commands that read.");
          return (x) => db.command(x);
        }
        return typeof k === "string" ? collection(k) : undefined;
      },
    });
    const context = vm.createContext({
      db: shell, ObjectId: (x) => new ObjectId(x), ISODate: (x) => (x ? new Date(x) : new Date()),
      NumberLong: (x) => Long.fromString(String(x)), NumberDecimal: (x) => Decimal128.fromString(String(x)),
    });
    const docs = async (text, limit) => {
      let r = await vm.runInContext(text, context, { timeout: 10000 });
      if (typeof r?.toArray === "function") {
        const list = [];
        for await (const d of r) if (list.push(d) > limit) break;
        await r.close();
        r = list;
      }
      if (Array.isArray(r) && r.some((d) => typeof d !== "object" || d === null)) r = r.map((value) => ({ value }));
      const list = Array.isArray(r) ? r : [r !== null && typeof r === "object" ? r : { result: r }];
      const columns = [...new Set(list.slice(0, limit).flatMap((d) => Object.keys(d)))];
      const one = (v) => (v?._bsontype ? v.toString() : v);
      return { columns, rows: list.map((d) => columns.map((k) => one(d[k]))) };
    };
    return {
      version: (await db.admin().serverInfo().catch(() => ({ version: "" }))).version,
      async tree() {
        const items = [];
        for (const x of (await db.listCollections().toArray()).slice(0, 500)) {
          // Without a schema, a few documents tell which fields there are.
          const fields = new Map();
          if (items.length < 100) {
            for (const d of await db.collection(x.name).find().limit(5).toArray()) {
              for (const [k, v] of Object.entries(d)) if (!fields.has(k)) fields.set(k, v === null ? "null" : (v?._bsontype ?? (Array.isArray(v) ? "array" : v instanceof Date ? "date" : typeof v)));
            }
          }
          const columns = [...fields].map(([name, type]) => ({ name, type, key: name === "_id" }));
          const indexes = items.length < 100 ? (await db.collection(x.name).indexes().catch(() => [])).map((i) => ({ name: i.name, unique: Boolean(i.unique) || i.name === "_id_", primary: i.name === "_id_", columns: Object.keys(i.key) })) : [];
          items.push({ name: x.name, kind: x.type === "view" ? "view" : "collection", columns, indexes, keys: [], triggers: [] });
        }
        items.sort((a, b) => a.name.localeCompare(b.name));
        return { groups: [{ name: db.databaseName, items }] };
      },
      async run(text, limit) {
        const r = await docs(text, limit);
        return table(r.columns, r.rows, limit);
      },
      all: (text) => docs(text, Infinity),
    };
  },

  async redis(o) {
    const { createClient } = await import("redis");
    const c = createClient({
      username: o.user || undefined, password: o.password || undefined, database: Number(o.database || 0),
      socket: { host: o.host, port: o.port || 6379, connectTimeout: 15000, reconnectStrategy: false, ...(o.tls ? { tls: true, rejectUnauthorized: !o.anyCertificate } : {}) },
    });
    let ready = false;
    c.on("error", (e) => ready && gone(e));
    await c.connect();
    ready = true;
    const info = await c.sendCommand(["INFO", "server"]);
    const run = async (text, limit) => {
      const words = [...text.matchAll(/"((?:[^"\\]|\\.)*)"|'([^']*)'|(\S+)/g)].map((m) =>
        m[1] !== undefined ? m[1].replace(/\\(.)/g, (_, x) => ({ n: "\n", t: "\t" })[x] ?? x) : (m[2] ?? m[3]));
      if (/^(subscribe|psubscribe|ssubscribe|monitor)$/i.test(words[0])) throw new Error("This command never ends, so it cannot run here.");
      if (o.readOnly) {
        const [about] = await c.sendCommand(["COMMAND", "INFO", words[0]]);
        const flags = about ? about[2].map(String) : [];
        if (!flags.includes("readonly") && !/^(ping|info|dbsize|type|ttl)$/i.test(words[0])) throw new Error("This connection is read-only. It only runs commands that read.");
      }
      const r = await c.sendCommand(words);
      if (Array.isArray(r)) {
        const pairs = /^(hgetall|config)$/i.test(words[0]);
        const rows = pairs ? Array.from({ length: r.length / 2 }, (_, i) => [r[2 * i], r[2 * i + 1]]) : r.map((v, i) => [String(i + 1), v]);
        return table(pairs ? ["field", "value"] : ["#", "value"], rows, limit);
      }
      if (r !== null && typeof r === "object") return table(["field", "value"], Object.entries(r), limit);
      return table(["value"], [[r]], limit);
    };
    return {
      version: /redis_version:(\S+)/.exec(info)?.[1] ?? "",
      async tree() {
        const keys = [];
        let at = "0";
        do {
          const [next, found] = await c.sendCommand(["SCAN", at, "COUNT", "500"]);
          keys.push(...found);
          at = next;
        } while (at !== "0" && keys.length < 1000);
        const list = [...new Set(keys)].sort().slice(0, 1000);
        const types = await Promise.all(list.map((k) => c.sendCommand(["TYPE", k])));
        const items = list.map((name, i) => ({ name, kind: "key", type: types[i], columns: [] }));
        return { groups: [{ name: `Database ${o.database || 0}`, items }], more: at !== "0" };
      },
      run,
      all: async (text) => run(text, 100000),
    };
  },
};

// Edits of table data, all or none. Each update and delete must touch exactly one row,
// or nothing is kept: a key that was not unique after all changes nothing.
async function apply(db, kind, changes, readOnly) {
  if (readOnly) throw new Error(READ_ONLY);
  if (!db.exec) throw new Error("Data of this database cannot be edited here.");
  if (db.failedTx?.()) throw new Error("The open transaction failed. Roll it back first.");
  const inside = db.inTx();
  // In an open (manual) transaction the edits join it, behind a savepoint.
  if (inside) await db.savepoint("daedalus_edit");
  else await db.begin();
  let done = 0;
  try {
    for (const c of changes) {
      const s = statement(kind, c);
      const n = await db.exec(s.text, s.values);
      if (s.one && n !== 1) {
        const what = c.op === "delete" ? "delete" : "change";
        throw new Error(n === 0 ? `The row to ${what} is not there any more: someone changed or deleted it. Nothing was saved.` : `${n} rows matched one row's key, so nothing was saved.`);
      }
      done += 1;
    }
    if (inside) await db.release("daedalus_edit");
    else await db.commit();
  } catch (e) {
    try {
      if (inside) await db.undo("daedalus_edit");
      else await db.rollback();
    } catch {
      // The connection may be gone; the first error says more.
    }
    throw e;
  }
  return { done };
}

// Values in a file. CSV and TSV as RFC 4180 says; JSON as an array of objects; SQL as
// insert statements; Markdown as a table.
function write(format, file, columns, rows, kind, name) {
  const out = createWriteStream(file);
  const field = (s, sep) => (s == null ? "" : /["\n\r]/.test(s) || s.includes(sep) ? `"${s.replace(/"/g, '""')}"` : s);
  if (format === "csv" || format === "tsv") {
    const sep = format === "csv" ? "," : "\t";
    out.write(`${columns.map((c) => field(c, sep)).join(sep)}\n`);
    for (const r of rows) out.write(`${r.map((v) => field(whole(v), sep)).join(sep)}\n`);
  } else if (format === "json") {
    out.write("[\n");
    rows.forEach((r, i) => {
      const o = Object.fromEntries(columns.map((c, j) => [c, whole(r[j])]));
      out.write(`  ${JSON.stringify(o)}${i + 1 < rows.length ? "," : ""}\n`);
    });
    out.write("]\n");
  } else if (format === "sql") {
    const t = name ? q(kind, name) : "my_table";
    const cols = columns.map((c) => q(kind, c)).join(", ");
    const lit = (v) => {
      const s = whole(v);
      if (s == null) return "null";
      if (typeof v === "number" || typeof v === "bigint") return s;
      if (v instanceof Uint8Array) return kind === "postgresql" ? `'\\x${s.slice(2)}'` : kind === "sqlite" ? `X'${s.slice(2)}'` : s;
      return `'${s.replace(/'/g, "''")}'`;
    };
    for (const r of rows) out.write(`insert into ${t} (${cols}) values (${r.map(lit).join(", ")});\n`);
  } else if (format === "markdown") {
    const md = (s) => (s == null ? "" : s.replace(/\|/g, "\\|").replace(/\r?\n/g, " "));
    out.write(`| ${columns.map(md).join(" | ")} |\n|${columns.map(() => " --- ").join("|")}|\n`);
    for (const r of rows) out.write(`| ${r.map((v) => md(whole(v))).join(" | ")} |\n`);
  } else throw new Error(`There is no format ${format}.`);
  return new Promise((yes, no) => {
    out.on("error", no);
    out.end(() => yes());
  });
}

// RFC 4180: fields in quotes may hold the separator, quotes (doubled) and line breaks.
export function parseCsv(text, sep) {
  const rows = [];
  let row = [];
  let f = "";
  let quoted = false;
  let i = 0;
  if (text.charCodeAt(0) === 0xfeff) i = 1;
  for (; i < text.length; i++) {
    const ch = text[i];
    if (quoted) {
      if (ch === '"' && text[i + 1] === '"') {
        f += '"';
        i++;
      } else if (ch === '"') quoted = false;
      else f += ch;
    } else if (ch === '"' && f === "") quoted = true;
    else if (ch === sep) {
      row.push(f);
      f = "";
    } else if (ch === "\n" || ch === "\r") {
      if (ch === "\r" && text[i + 1] === "\n") i++;
      row.push(f);
      rows.push(row);
      row = [];
      f = "";
    } else f += ch;
  }
  if (f !== "" || row.length) {
    row.push(f);
    rows.push(row);
  }
  return rows.filter((r) => !(r.length === 1 && r[0] === ""));
}

async function importCsv(db, kind, m, readOnly) {
  const text = readFileSync(m.file, "utf8");
  const sep = m.file.endsWith(".tsv") || (!text.split("\n")[0].includes(",") && text.includes("\t")) ? "\t" : ",";
  const rows = parseCsv(text, sep);
  const head = m.header === false ? null : rows.shift();
  const columns = m.columns?.length ? m.columns : head;
  if (!columns?.length) throw new Error("The file has no header line, and no columns were given.");
  const changes = rows.map((r, n) => {
    if (r.length !== columns.length) throw new Error(`Line ${n + (head ? 2 : 1)} has ${r.length} fields, not ${columns.length}.`);
    // An empty field is null, as most tools write it.
    return { op: "insert", schema: m.schema, table: m.table, values: Object.fromEntries(columns.map((c, i) => [c, r[i] === "" ? null : r[i]])) };
  });
  const r = await apply(db, kind, changes, readOnly);
  return { done: r.done, note: `${r.done} row${r.done === 1 ? "" : "s"} imported into ${m.table}` };
}

function gone(e) {
  console.error(`The connection was lost: ${e?.message ?? e}`);
  process.exit(1);
}

function why(e) {
  if (/caching_sha2|public key/i.test(e?.message)) return "The server wants an encrypted connection for this user. Turn on “Encrypt the connection” and try again.";
  const inner = e?.errors?.[0]?.message ?? e?.cause?.message;
  const parts = [e?.message || inner || e?.code || String(e), e?.detail, e?.hint];
  return parts.filter(Boolean).join("\n");
}

let db;
let o;
let manual = false;

async function handle(m) {
  if (m.op === "open") {
    o = m;
    db = await open[m.kind](m);
    return { version: String(db.version ?? "") };
  }
  if (!db) throw new Error("There is no connection.");
  const tx = () => ({ tx: Boolean(db.inTx?.()) });
  switch (m.op) {
    case "tree":
      return db.tree();
    case "ddl":
      if (!db.ddl) throw new Error("This database has no statements that make its objects.");
      return { text: await db.ddl(m.schema, m.name, m.kind, m.arguments) };
    case "run": {
      // A transaction opens with the first statement that may write, not with a plain read.
      const bare = m.text.replace(/^(\s*(--[^\n]*(\n|$)|\/\*[\s\S]*?\*\/))*/, "");
      const reads = !bare.trim() || /^\s*(select|show|explain|values|table|with)\b/i.test(bare) && !WRITES_IN_READ.test(bare);
      if (manual && db.begin && !db.inTx() && !db.setManual && !reads && !/^\s*(begin|start\s+transaction|commit|rollback|end)\b/i.test(bare)) {
        await db.begin();
      }
      return { ...(await db.run(m.text, m.limit || 500)), ...tx() };
    }
    case "apply":
      return { ...(await apply(db, o.kind, m.changes, o.readOnly)), ...tx() };
    case "mode":
      if (!db.begin) throw new Error("This database has no transactions.");
      manual = Boolean(m.manual);
      await db.setManual?.(manual);
      return tx();
    case "commit":
      if (db.inTx?.()) await db.commit();
      return tx();
    case "rollback":
      if (db.inTx?.()) await db.rollback();
      return tx();
    case "export": {
      const r = await db.all(m.text);
      await write(m.format, m.file, r.columns, r.rows, o.kind, m.table);
      return { done: r.rows.length, note: `${r.rows.length} row${r.rows.length === 1 ? "" : "s"} written to ${m.file}`, ...tx() };
    }
    case "import":
      return { ...(await importCsv(db, o.kind, m, o.readOnly)), ...tx() };
    default:
      throw new Error(`There is no ${m.op}.`);
  }
}

const say = (id, start, answer) => process.stdout.write(`${JSON.stringify({ id, ms: Math.round(performance.now() - start), ...answer })}\n`);

// One after the other, in the order they came; the schema is read beside them where a
// second connection does it, and a stop is heard at once.
let chain = Promise.resolve();
let side = Promise.resolve();
const lines = createInterface({ input: process.stdin });
lines.on("line", (line) => {
  if (!line.trim()) return;
  const m = JSON.parse(line);
  const start = performance.now();
  if (m.op === "cancel") {
    (db?.cancel ? Promise.resolve(db.cancel()) : Promise.reject(new Error("cannot")))
      .then(() => say("cancel", start, {}), (e) => say("cancel", start, { error: why(e) }));
    return;
  }
  const beside = (m.op === "tree" || m.op === "ddl") && (o?.kind === "postgresql" || o?.kind === "mysql");
  const job = async () => {
    let answer;
    try {
      answer = await handle(m);
    } catch (e) {
      answer = { error: why(e) };
      if (db?.inTx) answer.tx = Boolean(db.inTx());
    }
    say(m.id, start, answer);
  };
  if (beside) side = side.then(job);
  else chain = chain.then(job);
});
lines.on("close", () => chain.then(() => side).then(() => process.exit(0)));
