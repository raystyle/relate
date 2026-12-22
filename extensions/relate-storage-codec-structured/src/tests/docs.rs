//! The JSON and YAML views: a `rows` path selects each row, column paths
//! (default `@.<name>`) and the `$key(n)`, `$index(n)` and `$file`
//! bindings read its cells.

use super::fixtures::{compose_and_npm, files, COMPOSE, DB, PACKAGE, PKG, WEB};
use super::*;

#[test]
fn document_rows_decode_with_their_bindings() {
    let graph = decode(&files(), &compose_and_npm());
    assert_eq!(
        node(&graph, WEB),
        &props(&[
            ("name", str("web")),
            ("image", str("nginx:1.25")),
            ("file", str("docker-compose.yml")),
        ])
    );
    assert_eq!(
        node(&graph, "docker-compose.yml#$.services['web'].ports[1]"),
        &props(&[
            ("service", str("web")),
            ("position", CypherValue::Int(1)),
            ("mapping", str("443:443")),
        ])
    );
    assert_eq!(
        node(&graph, PKG),
        &props(&[
            ("path", str("web/package.json")),
            ("name", str("web")),
            ("version", str("1.0.0")),
            ("keywords", CypherValue::List(vec![str("a"), str("b")])),
        ])
    );
    assert_eq!(
        node(&graph, "web/package.json#$.dependencies['left-pad']"),
        &props(&[("name", str("left-pad")), ("range", str("1.3.0"))])
    );
    assert!(!graph.nodes.iter().any(|n| n.key.starts_with("README")));
    assert_eq!(
        rels(&graph),
        [
            rel("DEPENDS_ON", WEB, DB),
            rel(
                "EXPOSES",
                WEB,
                "docker-compose.yml#$.services['web'].ports[0]"
            ),
            rel(
                "EXPOSES",
                WEB,
                "docker-compose.yml#$.services['web'].ports[1]"
            ),
            rel(
                "REQUIRES",
                PKG,
                "web/package.json#$.dependencies['left-pad']"
            ),
            rel("REQUIRES", PKG, "web/package.json#$.dependencies['react']"),
        ]
    );
}

#[test]
fn a_reordered_document_keeps_its_node_keys() {
    let reordered = COMPOSE.replace("  db:\n    image: postgres\n", "");
    let reordered = reordered.replace("services:\n", "services:\n  db:\n    image: postgres\n");
    let before = decode(&files(), &compose_and_npm());
    let after = decode(
        &[
            file("docker-compose.yml", &reordered),
            file("web/package.json", PACKAGE),
        ],
        &compose_and_npm(),
    );
    let keys = |g: &CodecGraph| {
        let mut keys: Vec<String> = g.nodes.iter().map(|n| n.key.clone()).collect();
        keys.sort();
        keys
    };
    assert_eq!(keys(&before), keys(&after));
    assert_eq!(rels(&before), rels(&after));
}

#[test]
fn document_cells_take_their_declared_types_or_refuse() {
    let compose = COMPOSE.replace("image: postgres", "image: 5");
    let files = [file("docker-compose.yml", &compose)];
    refused(
        decode_files(&files, Some(&compose_and_npm())),
        "docker-compose.yml#$.services['db']: property 'image' of :Service (column 'image') is declared STRING but holds INTEGER",
    );
    let compose = COMPOSE.replace("image: postgres", "image: {tag: x}");
    refused(
        decode_files(
            &[file("docker-compose.yml", &compose)],
            Some(&compose_and_npm()),
        ),
        "docker-compose.yml#$.services['db'].image: column 'image' holds a mapping",
    );
}

#[test]
fn document_column_paths_and_bindings_are_checked_against_the_rows_path() {
    let files = files();
    let cases: Vec<(&str, Value, &str)> = vec![
        (
            "services",
            json!("$index(0)"),
            "$index(0) needs wildcard 0 of the rows path to be '[*]'",
        ),
        (
            "services",
            json!("$key(1)"),
            "$key(1) needs wildcard 1 of the rows path to be '.*'",
        ),
        (
            "services",
            json!("@.env.*"),
            "a column path selects one value",
        ),
        (
            "services",
            json!("name"),
            "'name' is not an @-path, $key(n), $index(n) or $file",
        ),
    ];
    for (table, path, needle) in cases {
        let mut mapped = compose_and_npm();
        mapped.0["extensions"]["data_source_tables"][table]["columns"][0]["custom"]["relate"]
            ["path"] = path;
        refused(decode_files(&files, Some(&mapped)), needle);
    }
    let mut mapped = compose_and_npm();
    mapped.0["extensions"]["data_source_tables"]["ports"]["custom"]["relate"]["template"] =
        json!("{x}");
    refused(
        decode_files(&files, Some(&mapped)),
        "custom.relate.template is for lines tables only",
    );
}

#[test]
fn a_yaml_table_reads_its_document_by_its_format() {
    let mut mapped = compose_and_npm();
    mapped.0["extensions"]["data_source_tables"]["package"]["custom"]["relate"]["files"] =
        json!("**/package.*");
    let yaml = "name: web\nversion: 1.0.0\nkeywords: [a, b]\ndependencies: {react: ^18.0.0}\n";
    mapped.0["extensions"]["data_source_tables"]["package"]["custom"]["relate"]["format"] =
        json!("yaml");
    let graph = decode(&[file("web/package.yaml", yaml)], &mapped);
    assert_eq!(node(&graph, "web/package.yaml#$")["version"], str("1.0.0"));
}

#[test]
fn tables_reading_one_document_in_two_syntaxes_are_refused() {
    let mut mapped = compose_and_npm();
    mapped.0["extensions"]["data_source_tables"]["deps"]["custom"]["relate"]["format"] =
        json!("yaml");
    refused(
        decode_files(&[file("package.json", PACKAGE)], Some(&mapped)),
        "package.json: one table reads it as JSON and another as YAML",
    );
}
