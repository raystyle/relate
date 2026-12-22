//! The `structured` folder codec end to end (ADR-0837, ADR-0863): every
//! example folder under `extensions/relate-storage-codec-structured/examples/`
//! opened as a store, queried and written with the very statements its
//! `run.sh` runs (its `statements.txt`), the files diffed line by line; then the edits a mapping
//! cannot write back refused at commit, and the mappings and files the
//! codec cannot read refused at open.

#![cfg(feature = "extensions")]

use std::path::Path;

use serde_json::{json, Value};

use crate::support;
use support::codecs::{
    changed_lines, example, example_text, installed_xdg, read, relate, run_ok, wal_bytes, write,
    STATEMENTS,
};

/// The statements an example's `statements.txt` holds, in order, each with
/// its flags: a blank line ends a statement, its leading `--` lines are
/// its flags. `run.sh` runs the same file.
fn script(name: &str) -> Vec<(Vec<String>, String)> {
    example_text(name, STATEMENTS)
        .split("\n\n")
        .map(str::trim)
        .filter(|block| !block.is_empty())
        .map(|block| {
            let mut lines = block.lines().peekable();
            let mut flags = Vec::new();
            while let Some(line) = lines.next_if(|line| line.starts_with("--")) {
                flags.extend(line.split_whitespace().map(str::to_string));
            }
            (flags, lines.collect::<Vec<_>>().join("\n"))
        })
        .collect()
}

/// Run an example's statements against a fresh copy: its queries' rows,
/// and the store after its one write.
fn run_example(name: &str) -> (tempfile::TempDir, Vec<Value>) {
    let xdg = installed_xdg();
    let store = example(name);
    let statements = script(name);
    let (write, queries) = statements.split_last().expect("a script writes");
    let run = |(flags, statement): &(Vec<String>, String)| {
        let args: Vec<&str> = flags
            .iter()
            .map(String::as_str)
            .chain([statement.as_str()])
            .collect();
        run_ok(xdg, store.path(), &args)
    };
    let rows = queries.iter().map(run).collect();
    run(write);
    (store, rows)
}

/// Asserts `path` changed from the example's committed copy by exactly
/// the lines `gone` turned into `added`.
#[track_caller]
fn assert_diff(name: &str, store: &Path, path: &str, gone: &[&str], added: &[&str]) {
    let (old, new) = (example_text(name, path), read(store, path));
    assert_eq!(
        changed_lines(&old, &new),
        (gone.to_vec(), added.to_vec()),
        "{path}"
    );
}

fn assert_untouched(name: &str, store: &Path, paths: &[&str]) {
    for path in paths {
        assert_eq!(read(store, path), example_text(name, path), "{path}");
    }
}

#[test]
fn csv_people_joins_three_files_and_writes_cells_and_rows_minimally() {
    let (store, rows) = run_example("csv-people");
    let db = store.path();
    assert_eq!(
        rows[0],
        json!([
            {"p.name": "Ada Lovelace", "p.email": "ada@acme.test", "company": "Acme Corp", "c.city": "Berlin"},
            {"p.name": "Alan Turing", "p.email": "alan@globex.test", "company": "Globex", "c.city": "Stockholm"},
            {"p.name": "Grace Hopper", "p.email": "grace@acme.test", "company": "Acme Corp", "c.city": "Berlin"},
            {"p.name": "Linus Torvalds", "p.email": "linus@initech.test", "company": "Initech", "c.city": "Austin"},
            {"p.name": "Margaret Hamilton", "p.email": null, "company": null, "c.city": null}
        ])
    );
    assert_eq!(
        rows[1],
        json!([
            {"a.name": "Grace Hopper", "b.name": "Margaret Hamilton", "k.since": "2018-06-30"},
            {"a.name": "Ada Lovelace", "b.name": "Alan Turing", "k.since": "2019-04-01"},
            {"a.name": "Alan Turing", "b.name": "Linus Torvalds", "k.since": "2020-01-20"},
            {"a.name": "Ada Lovelace", "b.name": "Grace Hopper", "k.since": "2021-09-15"}
        ])
    );
    assert_diff(
        "csv-people",
        db,
        "people.csv",
        &["3,Grace Hopper,grace@acme.test,acme"],
        &["3,Grace Hopper,grace@globex.test,globex"],
    );
    assert_diff("csv-people", db, "knows.csv", &[], &["5,3,2026-12-11"]);
    assert_untouched("csv-people", db, &["companies.csv", "ontology.yaml"]);

    let xdg = installed_xdg();
    run_ok(
        xdg,
        db,
        &["MATCH (c:Company {id: 'initech'}) DETACH DELETE c \
           CREATE (:Person {id: 6, name: 'Barbara Liskov'})"],
    );
    assert_diff(
        "csv-people",
        db,
        "companies.csv",
        &["initech,Initech,Austin"],
        &[],
    );
    assert_diff(
        "csv-people",
        db,
        "people.csv",
        &[
            "3,Grace Hopper,grace@acme.test,acme",
            "4,Linus Torvalds,linus@initech.test,initech",
            "5,Margaret Hamilton,,",
        ],
        &[
            "3,Grace Hopper,grace@globex.test,globex",
            "4,Linus Torvalds,linus@initech.test,",
            "5,Margaret Hamilton,,",
            "6,Barbara Liskov,,",
        ],
    );
    assert_eq!(
        run_ok(
            xdg,
            db,
            &[
                "MATCH (c:Company)<-[:WORKS_AT]-(p:Person) WITH c, p ORDER BY p.id \
               RETURN c.id AS company, collect(p.id) AS people ORDER BY company"
            ]
        ),
        json!([
            {"company": "acme", "people": [1]},
            {"company": "globex", "people": [2, 3]}
        ])
    );
}

/// A write the CSV files cannot hold is refused at commit with the codec's
/// own reason: nothing reaches the WAL or a file, and the graph reopens as
/// it was.
#[test]
fn a_write_the_csv_files_cannot_express_is_refused_at_commit() {
    let xdg = installed_xdg();
    let store = example("csv-people");
    let db = store.path();
    let graph = "MATCH (p:Person) OPTIONAL MATCH (p)-[r]->(o) WITH p, r, o ORDER BY type(r), o.id \
                 RETURN p.id AS id, labels(p) AS labels, p.email AS email, \
                 collect([type(r), o.id]) AS out ORDER BY id";
    let before = run_ok(xdg, db, &[graph]);
    let wal = wal_bytes(db);

    for (statement, reason) in [
        (
            "MATCH (p:Person {id: 1}) SET p:Admin",
            "'people.csv#1' cannot change its labels",
        ),
        (
            "MATCH (p:Person {id: 1}) SET p.nickname = 'ada'",
            "'people.csv#1': property 'nickname' is not mapped",
        ),
        (
            "MATCH (p:Person {id: 1}), (c:Company {id: 'initech'}) CREATE (p)-[:MANAGES]->(c)",
            "-[:MANAGES]->('companies.csv#initech'): no RELATIONSHIP mapping writes it",
        ),
        (
            "MATCH (p:Person {id: 1}), (c:Company {id: 'initech'}) CREATE (p)-[:WORKS_AT]->(c)",
            "'people.csv#1': its row holds one :WORKS_AT relationship, and the graph gives it \
             several",
        ),
        (
            "MATCH (p:Person {id: 1}) SET p.id = 2",
            "the edited files do not read back as the graph",
        ),
        (
            "MATCH (p:Person {id: 2}) SET p.email = 'turing@globex.test' \
             WITH p MATCH (q:Person {id: 3}) SET q.badge = 7",
            "'people.csv#3': property 'badge' is not mapped",
        ),
    ] {
        let (status, stdout, stderr) = relate(xdg, db, &[statement]);
        assert_eq!(status.code(), Some(6), "{statement}: {stdout}{stderr}");
        let out = format!("{stdout}{stderr}");
        assert!(
            out.contains("folder codec 'structured': unsupported") && out.contains(reason),
            "{statement}: {out}"
        );
        assert_eq!(wal_bytes(db), wal, "{statement}: nothing reached the WAL");
        assert_untouched(
            "csv-people",
            db,
            &["people.csv", "companies.csv", "knows.csv", "ontology.yaml"],
        );
    }
    assert_eq!(run_ok(xdg, db, &[graph]), before, "the graph is unchanged");
}

/// A new join-table row has a file to go in only when its table reads one
/// literal file or the row names one: `KNOWS` rows split over
/// `knows/*.csv` refuse a new relationship at commit, while the one
/// `knows.csv` takes it.
#[test]
fn a_new_relationship_in_a_wildcard_join_table_is_refused_at_commit() {
    let xdg = installed_xdg();
    let knows = "MATCH (a:Person {id: 5}), (b:Person {id: 3}) \
                 CREATE (a)-[:KNOWS {since: date('2026-12-11')}]->(b)";
    let store = example("csv-people");
    let db = store.path();
    let ontology = read(db, "ontology.yaml")
        .replace(
            "    knows.csv:\n      source: local\n",
            "    knows:\n      source: local\n      custom: {relate: {files: \"knows/*.csv\"}}\n",
        )
        .replace("table: knows.csv", "table: knows");
    write(db, "ontology.yaml", &ontology);
    std::fs::remove_file(db.join("knows.csv")).unwrap();
    let header = "person_id,friend_id,since\n";
    write(
        db,
        "knows/early.csv",
        &format!("{header}1,2,2019-04-01\n3,5,2018-06-30\n"),
    );
    write(
        db,
        "knows/late.csv",
        &format!("{header}1,3,2021-09-15\n2,4,2020-01-20\n"),
    );
    let files = ["people.csv", "knows/early.csv", "knows/late.csv"];
    let held: Vec<String> = files.iter().map(|path| read(db, path)).collect();
    let graph = "MATCH (a:Person)-[k:KNOWS]->(b:Person) \
                 RETURN a.id AS a, b.id AS b, k.since AS since ORDER BY a, b";
    let before = run_ok(xdg, db, &[graph]);
    assert_eq!(before.as_array().map(Vec::len), Some(4));
    let wal = wal_bytes(db);

    let (status, stdout, stderr) = relate(xdg, db, &[knows]);
    assert_eq!(status.code(), Some(6), "{stdout}{stderr}");
    let out = format!("{stdout}{stderr}");
    assert!(
        out.contains("folder codec 'structured': unsupported")
            && out.contains(
                "a :KNOWS relationship has no file to go in: table 'knows' reads its files by a \
                 wildcard glob"
            ),
        "{out}"
    );
    assert_eq!(wal_bytes(db), wal, "nothing reached the WAL");
    for (path, text) in files.iter().zip(&held) {
        assert_eq!(&read(db, path), text, "{path}");
    }
    assert_eq!(run_ok(xdg, db, &[graph]), before, "the graph is unchanged");

    let store = example("csv-people");
    let db = store.path();
    run_ok(xdg, db, &[knows]);
    assert_diff("csv-people", db, "knows.csv", &[], &["5,3,2026-12-11"]);
}

#[test]
fn csv_shop_joins_its_files_and_writes_cells_and_rows_minimally() {
    let (store, rows) = run_example("csv-shop");
    let db = store.path();
    assert_eq!(
        rows[0],
        json!([
            {"c.name": "Ada Lovelace", "o.id": "0012", "o.placed_on": "2026-03-01", "o.total": 12.5},
            {"c.name": "Hopper, Grace", "o.id": "0013", "o.placed_on": "2026-03-04", "o.total": 4.75},
            {"c.name": "Ada Lovelace", "o.id": "0014", "o.placed_on": "2026-03-09", "o.total": 30.0}
        ])
    );
    assert_eq!(rows[1].as_array().unwrap().len(), 5);
    assert_diff(
        "csv-shop",
        db,
        "products.csv",
        &["p-2,Ink (blue),3"],
        &["p-2,Ink (blue),3.25"],
    );
    assert_diff("csv-shop", db, "order_items.csv", &[], &["0013,p-2,2"]);
    assert_untouched(
        "csv-shop",
        db,
        &["customers.csv", "orders.csv", "ontology.yaml"],
    );

    let xdg = installed_xdg();
    run_ok(
        xdg,
        db,
        &[
            "MATCH (:Customer)-[r:PLACED]->(o:Order {id: '0013'}), (ada:Customer {id: 1}) \
           DELETE r CREATE (ada)-[:PLACED]->(o)",
        ],
    );
    assert_diff(
        "csv-shop",
        db,
        "orders.csv",
        &["0013,2,2026-03-04,4.75"],
        &["0013,1,2026-03-04,4.75"],
    );
    run_ok(
        xdg,
        db,
        &["MATCH (c:Customer {id: 3}) DETACH DELETE c \
           WITH count(*) AS gone \
           MATCH (:Order {id: '0014'})-[i:CONTAINS]->(:Product {sku: 'p-2'}) DELETE i \
           CREATE (:Customer {id: 4, name: 'Edsger Dijkstra', email: 'ewd@example.com'})"],
    );
    assert_diff(
        "csv-shop",
        db,
        "customers.csv",
        &["3,Alan Turing,"],
        &["4,Edsger Dijkstra,ewd@example.com"],
    );
    assert_diff(
        "csv-shop",
        db,
        "order_items.csv",
        &["0014,p-2,1"],
        &["0013,p-2,2"],
    );
    assert_eq!(
        run_ok(
            xdg,
            db,
            &[
                "MATCH (c:Customer)-[:PLACED]->(o:Order) WITH c, o ORDER BY o.id \
               RETURN c.id AS c, collect(o.id) AS orders ORDER BY c"
            ]
        ),
        json!([{"c": 1, "orders": ["0012", "0013", "0014"]}])
    );
}

#[test]
fn dotenv_and_codeowners_lines_are_rows_and_edits_touch_one_line() {
    let (store, rows) = run_example("dotenv-codeowners");
    let db = store.path();
    assert_eq!(
        rows[0],
        json!([
            {"s.name": "DATABASE_URL", "s.value": "postgres://localhost:5432/app?sslmode=disable"},
            {"s.name": "FEATURE_SEARCH", "s.value": "on"},
            {"s.name": "LOG_LEVEL", "s.value": "info"}
        ])
    );
    assert_eq!(
        rows[1],
        json!([{"r.pattern": "/docs/", "r.owners": "@acme/docs @acme/devrel"}])
    );
    assert_diff(
        "dotenv-codeowners",
        db,
        ".env",
        &["LOG_LEVEL=info"],
        &["LOG_LEVEL=debug"],
    );
    assert_diff(
        "dotenv-codeowners",
        db,
        "CODEOWNERS",
        &[],
        &["/examples/ @acme/devrel"],
    );

    run_ok(
        installed_xdg(),
        db,
        &["MATCH (s:Setting {name: 'FEATURE_SEARCH'}) DELETE s"],
    );
    assert_eq!(
        read(db, ".env"),
        example_text("dotenv-codeowners", ".env")
            .replace("LOG_LEVEL=info", "LOG_LEVEL=debug")
            .replace("FEATURE_SEARCH=on\n", ""),
        "comments and blank lines stay"
    );
}

#[test]
fn package_json_workspaces_map_child_tables_and_stay_json() {
    let (store, rows) = run_example("package-json");
    let db = store.path();
    assert_eq!(
        rows[0],
        json!([
            {"p.name": "@acme/api", "p.version": "0.9.1", "dependencies": ["express@^4.19.2"]},
            {"p.name": "@acme/web", "p.version": "1.2.0",
                "dependencies": ["@acme/api@workspace:*", "react@^18.3.1", "react-dom@^18.3.1"]},
            {"p.name": "acme", "p.version": "0.0.0", "dependencies": []}
        ])
    );
    assert_eq!(
        rows[1],
        json!([
            {"p.path": "package.json", "s.command": "npm run build --workspaces"},
            {"p.path": "packages/web/package.json", "s.command": "vite build"}
        ])
    );
    let web = "packages/web/package.json";
    let text = read(db, web);
    assert_eq!(
        text,
        example_text("package-json", web)
            .replace("\"1.2.0\"", "\"1.3.0\"")
            .replace(
                "\"react-dom\": \"^18.3.1\"\n",
                "\"react-dom\": \"^18.3.1\",\n    \"zod\": \"^3.23.8\"\n"
            )
    );
    serde_json::from_str::<Value>(&text).unwrap_or_else(|e| panic!("{e}: {text}"));
    assert_untouched(
        "package-json",
        db,
        &["package.json", "packages/api/package.json"],
    );

    run_ok(
        installed_xdg(),
        db,
        &[
            "MATCH (:Package {name: '@acme/api'})-[:RUNS]->(s:Script {name: 'start'}) \
           SET s.command = 'node --watch server.js'",
        ],
    );
    assert_diff(
        "package-json",
        db,
        "packages/api/package.json",
        &["    \"start\": \"node server.js\""],
        &["    \"start\": \"node --watch server.js\""],
    );
}

#[test]
fn docker_compose_services_ports_and_dependencies_edit_yaml_in_place() {
    let (store, rows) = run_example("docker-compose");
    let db = store.path();
    assert_eq!(
        rows[0],
        json!([
            {"s.name": "api", "s.image": "ghcr.io/acme/api:1.4.0", "ports": ["9000:9000"]},
            {"s.name": "db", "s.image": "postgres:16", "ports": ["5432:5432"]},
            {"s.name": "web", "s.image": "nginx:1.27", "ports": ["8080:80", "8443:443"]}
        ])
    );
    assert_eq!(
        rows[1],
        json!([{"chain": ["web", "api"]}, {"chain": ["web", "api", "db"]}])
    );
    let written = example_text("docker-compose", "docker-compose.yml")
        .replace("api:1.4.0", "api:1.5.0")
        .replace(
            "      - \"9000:9000\"\n",
            "      - \"9000:9000\"\n      - 9090:9090\n",
        )
        .replace("      - db\n", "      - db\n      - cache\n")
        + "  cache: {image: redis:7}\n";
    assert_eq!(read(db, "docker-compose.yml"), written);

    run_ok(
        installed_xdg(),
        db,
        &["MATCH (web:Service {name: 'web'})-[r:DEPENDS_ON]->(:Service {name: 'api'}) DELETE r"],
    );
    assert_eq!(
        changed_lines(&written, &read(db, "docker-compose.yml")),
        (vec!["    depends_on: [api]"], vec!["    depends_on: []"])
    );
}

#[test]
fn ontology_spec_documents_read_as_data_and_take_edits() {
    let (store, rows) = run_example("ontology-spec");
    let db = store.path();
    assert_eq!(
        rows[0],
        json!([
            {"m.id": "lending", "n.label": "Loan", "properties": ["due: DATE"]},
            {"m.id": "lending", "n.label": "Member", "properties": ["email: STRING"]},
            {"m.id": "library", "n.label": "Author", "properties": ["name: STRING"]},
            {"m.id": "library", "n.label": "Book", "properties": ["published: DATE", "title: STRING"]}
        ])
    );
    assert_eq!(
        rows[1],
        json!([
            {"pattern": "Author-[:WROTE]->Book"},
            {"pattern": "Member-[:BORROWED]->Loan"}
        ])
    );
    assert_eq!(
        read(db, "models/library.yaml"),
        example_text("ontology-spec", "models/library.yaml")
            .replace(
                "      published: {type: DATE}\n",
                "      published: {type: DATE}\n      isbn: {type: STRING}\n"
            )
            .replace("type: WROTE", "type: AUTHORED")
    );
    assert_untouched("ontology-spec", db, &["models/lending.yaml"]);

    run_ok(
        installed_xdg(),
        db,
        &[
            "MATCH (r:RelType {id: 'borrowed'})-[t:TO]->(), (m:NodeType {id: 'member'}) \
           DELETE t CREATE (r)-[:TO]->(m)",
        ],
    );
    assert_diff(
        "ontology-spec",
        db,
        "models/lending.yaml",
        &["    to: {node: loan}"],
        &["    to: {node: member}"],
    );
}

#[test]
fn a_relate_yaml_ontology_locator_names_the_mapping_and_the_flag_names_the_codec() {
    let xdg = installed_xdg();
    let store = example("dotenv-codeowners");
    let db = store.path();
    let mapping = read(db, "ontology.yaml");
    std::fs::remove_file(db.join("ontology.yaml")).unwrap();
    write(db, "schema/mapping.yaml", &mapping);
    // A `relate.yaml` that names no codec: the flag picks it.
    write(
        db,
        "relate.yaml",
        "version: 1\nfolder:\n  ontology: schema/mapping.yaml\n",
    );

    run_ok(
        xdg,
        db,
        &[
            "--snapshot-format",
            "structured",
            "MATCH (s:Setting {name: 'LOG_LEVEL'}) SET s.value = 'warn'",
        ],
    );
    assert_diff(
        "dotenv-codeowners",
        db,
        ".env",
        &["LOG_LEVEL=info"],
        &["LOG_LEVEL=warn"],
    );
    assert_eq!(read(db, "schema/mapping.yaml"), mapping);
    assert_eq!(
        run_ok(
            xdg,
            db,
            &["MATCH (n) RETURN labels(n)[0] AS label, count(*) AS n ORDER BY label"]
        ),
        json!([{"label": "OwnerRule", "n": 3}, {"label": "Setting", "n": 3}])
    );
}

/// The refused open's output, which holds every needle.
fn refused_open(db: &Path, needles: &[&str]) -> String {
    let (status, stdout, stderr) = relate(installed_xdg(), db, &["MATCH (n) RETURN count(n) AS n"]);
    assert_eq!(status.code(), Some(1), "{stdout}{stderr}");
    let out = format!("{stdout}{stderr}");
    assert!(
        out.contains("folder codec 'structured': malformed"),
        "{out}"
    );
    for needle in needles {
        assert!(out.contains(needle), "{needle}: {out}");
    }
    out
}

#[test]
fn a_cell_its_declared_type_cannot_read_refuses_the_open_naming_where() {
    let store = example("csv-shop");
    let db = store.path();
    let orders = read(db, "orders.csv").replace("0013,2,2026-03-04,", "0013,2,March 4th,");
    write(db, "orders.csv", &orders);
    let out = refused_open(db, &["orders.csv:3", "'placed_on'", "DATE"]);
    assert!(!out.contains("March 4th"), "the cell text stays out: {out}");
    assert_eq!(read(db, "orders.csv"), orders);
}

#[test]
fn a_custom_structured_mapping_is_refused_with_a_pointer_to_the_spec_mappings() {
    let store = example("docker-compose");
    let db = store.path();
    write(
        db,
        "ontology.yaml",
        r#"schema: https://neo4j.com/docs/ontology-graph-spec/2.0.0/schema.json
version: "1"
id: old
nodes:
  service:
    labels: {identifier: Service}
    properties: {name: {type: STRING}}
    extensions:
      custom:
        structured: {files: "**/docker-compose.yml", each: "$.services.*", props: {name: $key}}
"#,
    );
    refused_open(
        db,
        &[
            "extensions.custom.structured is no longer read",
            "extensions.data_source_tables and extensions.data_source_mappings",
        ],
    );
}
