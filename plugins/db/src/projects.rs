//! New database projects, and the data sources a project brings with it.
//!
//! A project lists its data sources in `database.json`, as DataGrip keeps them
//! in `.idea/dataSources.xml`. When it opens, the ones the IDE does not know
//! yet are added to the Database Explorer, and the files each one names run on
//! it. A SQLite file is taken from the project's folder and made when missing.

use std::path::Path;

use daedalus_ui::ide::Ide;
use daedalus_ui::platform::ext::{ProjectInfo, Template};
use serde_json::{Value, json};

use crate::state;

/// The file of a project that lists its data sources.
pub const SOURCES: &str = "database.json";

pub fn templates() -> Vec<Template> {
    vec![
        Template {
            id: "db-sqlite",
            name: "SQLite Database",
            description: "A database in one file: schema, seed data and queries, ready in the Database Explorer.",
            icon: "sqlite",
            files: sqlite,
            open: "schema.sql",
        },
        Template {
            id: "db-postgresql",
            name: "PostgreSQL Database",
            description: "Schema, seed data and queries for PostgreSQL, with a compose.yaml to start a server.",
            icon: "postgresql",
            files: postgresql,
            open: "schema.sql",
        },
        Template {
            id: "db-mysql",
            name: "MySQL Database",
            description: "Schema, seed data and queries for MySQL, with a compose.yaml to start a server.",
            icon: "mysql",
            files: mysql,
            open: "schema.sql",
        },
    ]
}

/// A name SQL takes without quotes: small letters, digits and `_`.
pub fn ident(name: &str) -> String {
    let mut s: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    while s.contains("__") {
        s = s.replace("__", "_");
    }
    s = s.trim_matches('_').to_string();
    if s.is_empty() {
        s = "shop".into();
    }
    if s.starts_with(|c: char| c.is_ascii_digit()) {
        s = format!("db_{s}");
    }
    s
}

const FILES: [&str; 3] = ["schema.sql", "seed.sql", "queries.sql"];

fn sources(source: Value) -> String {
    let mut s = source;
    s["files"] = json!(FILES);
    serde_json::to_string_pretty(&json!([s])).unwrap_or_default() + "\n"
}

fn readme(i: &ProjectInfo, kind: &str, start: &str) -> String {
    let about = if i.description.trim().is_empty() {
        String::new()
    } else {
        format!("{}\n\n", i.description.trim())
    };
    format!(
        "# {title}\n\n{about}A {kind} database made with Daedalus DB.\n\n{start}\
         ## Files\n\n\
         - `schema.sql`: the tables, keys, an index and a view. Run it with Ctrl+Alt+Enter.\n\
         - `seed.sql`: a few rows to work with.\n\
         - `queries.sql`: questions to ask the data; Ctrl+Enter runs the one at the caret.\n\
         - `database.json`: the data source. Daedalus DB adds it to the Database Explorer when the project opens.\n",
        title = i.title
    )
}

fn sqlite(i: &ProjectInfo) -> Vec<(String, String)> {
    let name = ident(&i.name);
    let start = format!(
        "## Start\n\nThe database is the file `{name}.db`, made when the project first opens. \
         Open `schema.sql` and run it all (Ctrl+Alt+Enter), then `seed.sql`. \
         The tables appear under **{name}** in the Database Explorer.\n\n"
    );
    vec![
        (
            SOURCES.into(),
            sources(json!({"name": name, "kind": "sqlite", "file": format!("{name}.db")})),
        ),
        ("schema.sql".into(), SQLITE_SCHEMA.into()),
        ("seed.sql".into(), seed()),
        ("queries.sql".into(), QUERIES.into()),
        ("README.md".into(), readme(i, "SQLite", &start)),
        (".gitignore".into(), "*.db\n*.db-journal\n*.db-wal\n*.db-shm\n".into()),
    ]
}

fn postgresql(i: &ProjectInfo) -> Vec<(String, String)> {
    let name = ident(&i.name);
    let start = format!(
        "## Start\n\n`docker compose up -d` starts PostgreSQL 18 with the database `{name}` \
         (user `postgres`, password `postgres`). Any other server will do: change `database.json`, \
         or the data source's Properties in the Database Explorer.\n\n\
         Connect to **{name}** in the Database Explorer (the password is asked once), \
         open `schema.sql` and run it all (Ctrl+Alt+Enter), then `seed.sql`.\n\n"
    );
    let compose = format!(
        "# A PostgreSQL server for this project: docker compose up -d\n\
         services:\n  db:\n    image: postgres:18\n    environment:\n      POSTGRES_DB: {name}\n      \
         POSTGRES_PASSWORD: postgres\n    ports:\n      - \"5432:5432\"\n    volumes:\n      - data:/var/lib/postgresql\n\
         volumes:\n  data:\n"
    );
    vec![
        (
            SOURCES.into(),
            sources(json!({
                "name": name, "kind": "postgresql", "host": "localhost", "port": 5432,
                "database": name, "user": "postgres"
            })),
        ),
        ("schema.sql".into(), PG_SCHEMA.into()),
        ("seed.sql".into(), seed()),
        ("queries.sql".into(), QUERIES.into()),
        ("compose.yaml".into(), compose),
        ("README.md".into(), readme(i, "PostgreSQL", &start)),
    ]
}

fn mysql(i: &ProjectInfo) -> Vec<(String, String)> {
    let name = ident(&i.name);
    let start = format!(
        "## Start\n\n`docker compose up -d` starts MySQL 8.4 with the database `{name}` \
         (user `root`, password `mysql`). Any other server will do: change `database.json`, \
         or the data source's Properties in the Database Explorer.\n\n\
         Connect to **{name}** in the Database Explorer (the password is asked once), \
         open `schema.sql` and run it all (Ctrl+Alt+Enter), then `seed.sql`.\n\n"
    );
    let compose = format!(
        "# A MySQL server for this project: docker compose up -d\n\
         services:\n  db:\n    image: mysql:8.4\n    environment:\n      MYSQL_DATABASE: {name}\n      \
         MYSQL_ROOT_PASSWORD: mysql\n    ports:\n      - \"3306:3306\"\n    volumes:\n      - data:/var/lib/mysql\n\
         volumes:\n  data:\n"
    );
    vec![
        (
            SOURCES.into(),
            sources(json!({
                "name": name, "kind": "mysql", "host": "127.0.0.1", "port": 3306,
                "database": name, "user": "root"
            })),
        ),
        ("schema.sql".into(), MYSQL_SCHEMA.into()),
        ("seed.sql".into(), seed()),
        ("queries.sql".into(), QUERIES.into()),
        ("compose.yaml".into(), compose),
        ("README.md".into(), readme(i, "MySQL", &start)),
    ]
}

const SQLITE_SCHEMA: &str = "-- The tables of a small shop. Run it all with Ctrl+Alt+Enter.
pragma foreign_keys = on;

create table customers
(
    id      integer primary key,
    name    text not null,
    email   text not null unique,
    city    text,
    joined  text not null default current_date
);

create table products
(
    id      integer primary key,
    name    text not null,
    price   numeric(10, 2) not null check (price >= 0),
    stock   integer not null default 0
);

create table orders
(
    id          integer primary key,
    customer_id integer not null references customers (id),
    placed_at   text not null default current_timestamp
);

create table order_items
(
    order_id   integer not null references orders (id) on delete cascade,
    product_id integer not null references products (id),
    quantity   integer not null check (quantity > 0),
    price      numeric(10, 2) not null,
    primary key (order_id, product_id)
);

create index orders_by_customer on orders (customer_id);

create view order_totals as
select o.id, c.name as customer, o.placed_at, sum(i.quantity * i.price) as total
from orders o
         join customers c on c.id = o.customer_id
         join order_items i on i.order_id = o.id
group by o.id, c.name, o.placed_at;
";

const PG_SCHEMA: &str = "-- The tables of a small shop. Run it all with Ctrl+Alt+Enter.
create table customers
(
    id     bigint generated always as identity primary key,
    name   text        not null,
    email  text        not null unique,
    city   text,
    joined date        not null default current_date
);

create table products
(
    id    bigint generated always as identity primary key,
    name  text           not null,
    price numeric(10, 2) not null check (price >= 0),
    stock integer        not null default 0
);

create table orders
(
    id          bigint generated always as identity primary key,
    customer_id bigint      not null references customers (id),
    placed_at   timestamptz not null default now()
);

create table order_items
(
    order_id   bigint         not null references orders (id) on delete cascade,
    product_id bigint         not null references products (id),
    quantity   integer        not null check (quantity > 0),
    price      numeric(10, 2) not null,
    primary key (order_id, product_id)
);

create index orders_by_customer on orders (customer_id);

create view order_totals as
select o.id, c.name as customer, o.placed_at, sum(i.quantity * i.price) as total
from orders o
         join customers c on c.id = o.customer_id
         join order_items i on i.order_id = o.id
group by o.id, c.name, o.placed_at;
";

const MYSQL_SCHEMA: &str = "-- The tables of a small shop. Run it all with Ctrl+Alt+Enter.
create table customers
(
    id     bigint auto_increment primary key,
    name   varchar(200) not null,
    email  varchar(200) not null unique,
    city   varchar(100),
    joined date         not null default (current_date)
);

create table products
(
    id    bigint auto_increment primary key,
    name  varchar(200)   not null,
    price decimal(10, 2) not null check (price >= 0),
    stock int            not null default 0
);

create table orders
(
    id          bigint auto_increment primary key,
    customer_id bigint   not null,
    placed_at   datetime not null default current_timestamp,
    foreign key (customer_id) references customers (id)
);

create table order_items
(
    order_id   bigint         not null,
    product_id bigint         not null,
    quantity   int            not null check (quantity > 0),
    price      decimal(10, 2) not null,
    primary key (order_id, product_id),
    foreign key (order_id) references orders (id) on delete cascade,
    foreign key (product_id) references products (id)
);

create index orders_by_customer on orders (customer_id);

create view order_totals as
select o.id, c.name as customer, o.placed_at, sum(i.quantity * i.price) as total
from orders o
         join customers c on c.id = o.customer_id
         join order_items i on i.order_id = o.id
group by o.id, c.name, o.placed_at;
";

/// The same rows for every database: plain inserts, with the keys they make
/// counted from 1.
fn seed() -> String {
    "-- A few rows to work with. Run it all with Ctrl+Alt+Enter, after schema.sql.
insert into customers (name, email, city)
values ('Ada Byron', 'ada@example.com', 'London'),
       ('Grace Hopper', 'grace@example.com', 'New York'),
       ('Alan Turing', 'alan@example.com', 'Manchester'),
       ('Hedy Lamarr', 'hedy@example.com', 'Vienna');

insert into products (name, price, stock)
values ('Notebook', 4.50, 120),
       ('Fountain pen', 24.00, 15),
       ('Ink, blue', 6.75, 40),
       ('Desk lamp', 39.90, 8),
       ('Paper clips', 1.20, 500);

insert into orders (customer_id)
values (1), (2), (2), (3);

insert into order_items (order_id, product_id, quantity, price)
values (1, 1, 3, 4.50),
       (1, 2, 1, 24.00),
       (2, 4, 1, 39.90),
       (3, 3, 2, 6.75),
       (3, 5, 10, 1.20),
       (4, 1, 5, 4.50);
"
    .into()
}

const QUERIES: &str = "-- Ctrl+Enter runs the statement at the caret.

-- What each order came to.
select * from order_totals order by total desc;

-- The best customers.
select c.name, count(distinct o.id) as orders, sum(i.quantity * i.price) as spent
from customers c
         join orders o on o.customer_id = c.id
         join order_items i on i.order_id = o.id
group by c.name
order by spent desc;

-- Products that run low.
select name, stock from products where stock < 20 order by stock;

-- Customers who have not ordered yet.
select c.name, c.email
from customers c
where not exists (select 1 from orders o where o.customer_id = c.id);
";

/// Adds the data sources a project lists, and lets its files run on them.
pub fn bring(ide: &mut Ide, root: &Path) {
    let Ok(text) = std::fs::read_to_string(root.join(SOURCES)) else {
        return;
    };
    let list: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            return ide.note(
                daedalus_ui::ide::Tone::Error,
                "database.json was not read",
                &e.to_string(),
            );
        }
    };
    for mut v in list.as_array().cloned().unwrap_or_default() {
        if v["kind"] == "sqlite" {
            let file = v["file"].as_str().unwrap_or_default().to_string();
            if !file.is_empty() {
                let path = root.join(&file);
                // An empty file is an empty SQLite database.
                if !path.exists() {
                    if let Some(dir) = path.parent() {
                        std::fs::create_dir_all(dir).ok();
                    }
                    std::fs::write(&path, b"").ok();
                }
                v["file"] = json!(path.to_string_lossy());
            }
        }
        let Some(conn) = state::Conn::read(&v) else {
            continue;
        };
        let name = conn.name.clone();
        let known = state::db(&ide.env).conn(&name).is_some();
        // A data source of the same name the user already has is theirs: it stays as it is.
        if !known {
            state::keep(ide, None, conn, None);
        }
        for f in v["files"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            state::attach(ide, &root.join(f), &name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_fit_sql() {
        assert_eq!(ident("My Shop"), "my_shop");
        assert_eq!(ident("2024 sales"), "db_2024_sales");
        assert_eq!(ident("--"), "shop");
    }

    #[test]
    fn each_template_lists_its_source_and_files() {
        let i = ProjectInfo::new("My Shop", "", "");
        for t in templates() {
            let files = (t.files)(&i);
            let names: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
            for f in FILES {
                assert!(names.contains(&f), "{} has no {f}", t.id);
            }
            let (_, text) = files.iter().find(|(p, _)| p == SOURCES).expect("database.json");
            let v: Value = serde_json::from_str(text).expect("JSON");
            assert_eq!(v[0]["name"], "my_shop");
            assert!(state::Conn::read(&v[0]).is_some(), "{} source reads", t.id);
        }
    }
}
