//! The databases there are, and how each is spoken to.

pub struct Kind {
    /// As the helper knows it.
    pub id: &'static str,
    pub name: &'static str,
    pub icon: &'static str,
    pub light: &'static [u8],
    pub dark: &'static [u8],
    pub port: u16,
    pub user: &'static str,
    /// The ending of its query files.
    pub ending: &'static str,
    /// The words before "://" in an address.
    pub schemes: &'static [&'static str],
}

macro_rules! kind {
    ($id:literal, $name:literal, $port:literal, $user:literal, $ending:literal, $schemes:expr) => {
        Kind {
            id: $id,
            name: $name,
            icon: $id,
            light: include_bytes!(concat!("../assets/icons/", $id, ".svg")),
            dark: include_bytes!(concat!("../assets/icons/", $id, "_dark.svg")),
            port: $port,
            user: $user,
            ending: $ending,
            schemes: $schemes,
        }
    };
}

pub const ALL: &[Kind] = &[
    kind!(
        "postgresql",
        "PostgreSQL",
        5432,
        "postgres",
        "sql",
        &["postgres", "postgresql"]
    ),
    kind!("mysql", "MySQL", 3306, "root", "sql", &["mysql", "mariadb"]),
    kind!("sqlite", "SQLite", 0, "", "sql", &["sqlite", "file"]),
    kind!("mongodb", "MongoDB", 27017, "", "mongodb", &["mongodb", "mongodb+srv"]),
    kind!("redis", "Redis", 6379, "", "redis", &["redis", "rediss"]),
    kind!("oracle", "Oracle", 1521, "system", "sql", &["oracle"]),
    kind!("sqlserver", "Azure SQL", 1433, "", "sql", &["sqlserver", "mssql"]),
];

pub fn of(id: &str) -> &'static Kind {
    ALL.iter().find(|k| k.id == id).unwrap_or(&ALL[0])
}

/// A name as it has to be written in a statement.
pub fn quoted(kind: &str, name: &str) -> String {
    let plain = |upper: bool| {
        let ok = |c: char| {
            c == '_'
                || if upper {
                    c.is_ascii_uppercase()
                } else {
                    c.is_ascii_lowercase()
                }
        };
        name.starts_with(ok) && name.chars().all(|c| ok(c) || c.is_ascii_digit())
    };
    let word = crate::languages::WORDS.contains(&name.to_lowercase().as_str());
    match kind {
        "sqlserver" => format!("[{}]", name.replace(']', "]]")),
        "mysql" if plain(false) && !word => name.into(),
        "mysql" => format!("`{}`", name.replace('`', "``")),
        _ if plain(kind == "oracle") && !word => name.into(),
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

/// The statement that shows what is in a table, collection or key.
pub fn show_rows(kind: &str, group: &str, name: &str, sort: &str) -> String {
    match kind {
        "mongodb" => format!("db.getCollection({}).find()", serde_json::json!(name)),
        "redis" => {
            let key = serde_json::json!(name);
            match sort {
                "hash" => format!("HGETALL {key}"),
                "list" => format!("LRANGE {key} 0 499"),
                "set" => format!("SMEMBERS {key}"),
                "zset" => format!("ZRANGE {key} 0 499 WITHSCORES"),
                "stream" => format!("XRANGE {key} - + COUNT 500"),
                _ => format!("GET {key}"),
            }
        }
        "sqlite" => format!("select * from {}", quoted(kind, name)),
        _ => format!("select * from {}.{}", quoted(kind, group), quoted(kind, name)),
    }
}

/// A table's name with its schema, as statements write it. SQLite's own schema is left out.
pub fn full_name(kind: &str, schema: &str, name: &str) -> String {
    if kind == "sqlite" && (schema.is_empty() || schema == "main") {
        quoted(kind, name)
    } else {
        format!("{}.{}", quoted(kind, schema), quoted(kind, name))
    }
}

/// Rows in the order of their key, so pages do not overlap.
pub fn first_order(kind: &str, item: &crate::state::Item) -> String {
    if matches!(kind, "mongodb" | "redis") || item.kind != "table" {
        return String::new();
    }
    let key = item.row_key();
    key.iter().map(|k| quoted(kind, k)).collect::<Vec<_>>().join(", ")
}

/// The statement for one page of a table's rows, one row more than shown, so the helper
/// knows there are more.
pub fn page(kind: &str, s: &crate::state::Source) -> String {
    let (filter, order) = (s.filter.trim(), s.order.trim());
    let n = s.page + 1;
    match kind {
        "redis" => show_rows(kind, &s.schema, &s.table, &s.holds),
        "mongodb" => {
            let name = serde_json::json!(s.table);
            let filter = if filter.is_empty() { "{}" } else { filter };
            let sort = if order.is_empty() {
                String::new()
            } else {
                format!(".sort({order})")
            };
            format!(
                "db.getCollection({name}).find({filter}){sort}.skip({}).limit({n})",
                s.offset
            )
        }
        _ => {
            let mut q = format!("select * from {}", full_name(kind, &s.schema, &s.table));
            if !filter.is_empty() {
                q.push_str(&format!(" where {filter}"));
            }
            match kind {
                "sqlserver" => {
                    let order = if order.is_empty() { "(select null)" } else { order };
                    q.push_str(&format!(
                        " order by {order} offset {} rows fetch next {n} rows only",
                        s.offset
                    ));
                }
                "oracle" => {
                    if !order.is_empty() {
                        q.push_str(&format!(" order by {order}"));
                    }
                    q.push_str(&format!(" offset {} rows fetch next {n} rows only", s.offset));
                }
                _ => {
                    if !order.is_empty() {
                        q.push_str(&format!(" order by {order}"));
                    }
                    q.push_str(&format!(" limit {n} offset {}", s.offset));
                }
            }
            q
        }
    }
}

/// The statement for all of a table's rows, with its filter and order: for exporting.
pub fn everything(kind: &str, s: &crate::state::Source) -> String {
    let (filter, order) = (s.filter.trim(), s.order.trim());
    match kind {
        "redis" => show_rows(kind, &s.schema, &s.table, &s.holds),
        "mongodb" => {
            let filter = if filter.is_empty() { "{}" } else { filter };
            let sort = if order.is_empty() {
                String::new()
            } else {
                format!(".sort({order})")
            };
            format!("db.getCollection({}).find({filter}){sort}", serde_json::json!(s.table))
        }
        _ => {
            let mut q = format!("select * from {}", full_name(kind, &s.schema, &s.table));
            if !filter.is_empty() {
                q.push_str(&format!(" where {filter}"));
            }
            if !order.is_empty() {
                q.push_str(&format!(" order by {order}"));
            }
            q
        }
    }
}

/// A statement that only reads, so it may run again (to export all its rows).
pub fn only_reads(kind: &str, statement: &str) -> bool {
    let low = statement.to_lowercase();
    match kind {
        "mongodb" => {
            (low.contains(".find(") || low.contains(".aggregate(") || low.contains(".countdocuments("))
                && !low.contains("$out")
                && !low.contains("$merge")
        }
        "redis" => {
            let first = low.split_whitespace().next().unwrap_or_default();
            matches!(
                first,
                "get"
                    | "mget"
                    | "hgetall"
                    | "hget"
                    | "hmget"
                    | "lrange"
                    | "smembers"
                    | "zrange"
                    | "xrange"
                    | "keys"
                    | "scan"
                    | "type"
                    | "ttl"
                    | "info"
                    | "dbsize"
            )
        }
        _ => {
            let verb = crate::sql::verb(statement);
            let writes = ["insert", "update", "delete", "merge", "into"]
                .iter()
                .any(|w| low.split(|c: char| !c.is_alphanumeric() && c != '_').any(|x| x == *w));
            matches!(
                verb.as_str(),
                "select" | "with" | "show" | "explain" | "values" | "table" | "pragma" | "describe"
            ) && !writes
        }
    }
}

/// The statement that counts a table's rows, with its filter.
pub fn count(kind: &str, s: &crate::state::Source) -> Option<String> {
    let filter = s.filter.trim();
    match kind {
        "redis" => None,
        "mongodb" => {
            let filter = if filter.is_empty() { "{}" } else { filter };
            Some(format!(
                "db.getCollection({}).countDocuments({filter})",
                serde_json::json!(s.table)
            ))
        }
        _ => {
            let mut q = format!("select count(*) from {}", full_name(kind, &s.schema, &s.table));
            if !filter.is_empty() {
                q.push_str(&format!(" where {filter}"));
            }
            Some(q)
        }
    }
}

/// The statement that shows how a statement is run, where the database has one.
pub fn explain(kind: &str, statement: &str) -> Option<String> {
    let s = statement.trim().trim_end_matches(';');
    match kind {
        "postgresql" | "mysql" => Some(format!("explain {s}")),
        "sqlite" => Some(format!("explain query plan {s}")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_quoted_when_they_must_be() {
        assert_eq!(quoted("postgresql", "users"), "users");
        assert_eq!(quoted("postgresql", "Users"), "\"Users\"");
        assert_eq!(quoted("postgresql", "order"), "\"order\"");
        assert_eq!(quoted("oracle", "USERS"), "USERS");
        assert_eq!(quoted("mysql", "a`b"), "`a``b`");
        assert_eq!(quoted("sqlserver", "a]b"), "[a]]b]");
        assert_eq!(show_rows("redis", "", "a b", "hash"), "HGETALL \"a b\"");
    }

    #[test]
    fn pages_are_asked_for_in_each_dialect() {
        let s = crate::state::Source {
            schema: "shop".into(),
            table: "users".into(),
            filter: "age > 3".into(),
            order: "id".into(),
            offset: 200,
            page: 100,
            ..crate::state::Source::default()
        };
        assert_eq!(
            page("postgresql", &s),
            "select * from shop.users where age > 3 order by id limit 101 offset 200"
        );
        assert_eq!(
            page("sqlserver", &s),
            "select * from [shop].[users] where age > 3 order by id offset 200 rows fetch next 101 rows only"
        );
        let main = crate::state::Source {
            schema: "main".into(),
            ..s.clone()
        };
        assert_eq!(
            page("sqlite", &main),
            "select * from users where age > 3 order by id limit 101 offset 200"
        );
        assert_eq!(
            count("mysql", &s).as_deref(),
            Some("select count(*) from shop.users where age > 3")
        );
        let m = crate::state::Source {
            filter: String::new(),
            order: "{ age: -1 }".into(),
            ..s
        };
        assert_eq!(
            page("mongodb", &m),
            "db.getCollection(\"users\").find({}).sort({ age: -1 }).skip(200).limit(101)"
        );
        assert_eq!(
            explain("sqlite", "select 1;").as_deref(),
            Some("explain query plan select 1")
        );
        assert_eq!(explain("oracle", "select 1"), None);
        assert!(only_reads("postgresql", "-- all\nselect * from a"));
        assert!(!only_reads(
            "postgresql",
            "with x as (delete from a returning *) select * from x"
        ));
        assert!(!only_reads("mysql", "select * into outfile '/tmp/a' from a"));
        assert!(only_reads("mongodb", "db.a.find({})"));
        assert!(!only_reads("redis", "DEL a"));
    }
}
