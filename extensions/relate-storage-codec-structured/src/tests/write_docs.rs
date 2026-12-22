//! JSON and YAML rows written back through the edit kit: cells set, added
//! and removed, entries renamed, rows added to and removed from their
//! collections, every other byte kept.

use super::fixtures::{compose_and_npm, files, COMPOSE, DB, PACKAGE, PKG, WEB};
use super::*;

const PORT0: &str = "docker-compose.yml#$.services['web'].ports[0]";
const PORT1: &str = "docker-compose.yml#$.services['web'].ports[1]";

#[test]
fn an_unchanged_graph_leaves_every_document_as_it_is() {
    unchanged(&files(), &compose_and_npm());
}

#[test]
fn cells_set_and_remove_in_place() {
    let (patch, out) = changed(&files(), &compose_and_npm(), |g| {
        node_mut(g, WEB)
            .props
            .insert("image".into(), str("nginx:1.27"));
        node_mut(g, DB).props.shift_remove("image");
        let package = node_mut(g, PKG);
        package.props.insert("version".into(), str("1.1.0"));
        package.props.insert(
            "keywords".into(),
            CypherValue::List(vec![str("a"), str("c")]),
        );
        node_mut(g, "web/package.json#$.dependencies['left-pad']")
            .props
            .insert("range".into(), str("1.3.1"));
    });
    assert_eq!(
        text(&out, "docker-compose.yml"),
        COMPOSE
            .replace("nginx:1.25 # pinned", "nginx:1.27 # pinned")
            .replace("  db:\n    image: postgres\n", "  db:\n    {}\n")
    );
    assert_eq!(
        text(&out, "web/package.json"),
        PACKAGE
            .replace("1.0.0", "1.1.0")
            .replace("[\"a\", \"b\"]", "[\"a\", \"c\"]")
            .replace("\"1.3.0\"", "\"1.3.1\"")
    );
    assert!(patch.keys.is_empty());
}

#[test]
fn a_missing_member_is_added_to_its_row() {
    let (_, out) = changed(&files(), &compose_and_npm(), |g| {
        node_mut(g, PKG).props.shift_remove("version");
    });
    let (_, back) = changed(&out, &compose_and_npm(), |g| {
        node_mut(g, PKG)
            .props
            .insert("version".into(), str("2.0.0"));
    });
    assert_eq!(
        text(&back, "web/package.json"),
        PACKAGE.replace("  \"version\": \"1.0.0\",\n", "").replace(
            "\"left-pad\": \"1.3.0\"}\n",
            "\"left-pad\": \"1.3.0\"},\n  \"version\": \"2.0.0\"\n"
        )
    );
}

#[test]
fn a_new_entry_row_lands_under_its_bound_name() {
    let mut added = 0;
    let (patch, out) = changed(&files(), &compose_and_npm(), |g| {
        added = add_node(
            g,
            "Dependency",
            &[("name", str("lodash")), ("range", str("^4.17.0"))],
        );
        add_rel(g, "REQUIRES", id(g, PKG), added, &[]);
    });
    assert_eq!(
        text(&out, "web/package.json"),
        PACKAGE.replace(
            "\"left-pad\": \"1.3.0\"}",
            "\"left-pad\": \"1.3.0\", \"lodash\": \"^4.17.0\"}"
        )
    );
    assert_eq!(
        new_key(&patch, added),
        "web/package.json#$.dependencies['lodash']"
    );
}

#[test]
fn a_new_item_row_is_pushed_into_the_list_its_bindings_name() {
    let mut added = 0;
    let (patch, out) = changed(&files(), &compose_and_npm(), |g| {
        added = add_node(
            g,
            "Port",
            &[
                ("service", str("web")),
                ("position", CypherValue::Int(2)),
                ("mapping", str("8080:80")),
            ],
        );
        add_rel(g, "EXPOSES", id(g, WEB), added, &[]);
    });
    assert_eq!(
        text(&out, "docker-compose.yml"),
        COMPOSE.replace(
            "      - \"443:443\"\n",
            "      - \"443:443\"\n      - 8080:80\n"
        )
    );
    assert_eq!(
        new_key(&patch, added),
        "docker-compose.yml#$.services['web'].ports[2]"
    );
}

#[test]
fn a_deleted_item_moves_the_rows_after_it() {
    let mut kept = 0;
    let (patch, out) = changed(&files(), &compose_and_npm(), |g| {
        kept = id(g, PORT1);
        remove_node(g, PORT0);
        node_mut(g, PORT1)
            .props
            .insert("position".into(), CypherValue::Int(0));
    });
    assert_eq!(
        text(&out, "docker-compose.yml"),
        COMPOSE.replace("      - \"80:80\"\n", "")
    );
    assert_eq!(new_key(&patch, kept), PORT0);
    unsupported(
        change(&files(), &compose_and_npm(), |g| remove_node(g, PORT0)),
        "the edited files do not read back as the graph: '",
    );
}

#[test]
fn a_renamed_entry_rekeys_its_row_and_follows_into_references() {
    let mut db = 0;
    let (patch, out) = changed(&files(), &compose_and_npm(), |g| {
        db = id(g, DB);
        node_mut(g, DB).props.insert("name".into(), str("database"));
    });
    assert_eq!(
        text(&out, "docker-compose.yml"),
        COMPOSE
            .replace("[db]", "[database]")
            .replace("  db:\n", "  database:\n")
    );
    assert_eq!(
        new_key(&patch, db),
        "docker-compose.yml#$.services['database']"
    );
}

#[test]
fn a_deleted_entry_row_takes_its_references_with_it() {
    let (_, out) = changed(&files(), &compose_and_npm(), |g| remove_node(g, DB));
    assert_eq!(
        text(&out, "docker-compose.yml"),
        COMPOSE
            .replace("[db]", "[]")
            .replace("  db:\n    image: postgres\n", "")
    );
}

#[test]
fn document_changes_the_rows_cannot_hold_refuse() {
    unsupported(
        change(&files(), &compose_and_npm(), |g| remove_node(g, PKG)),
        "deleting 'web/package.json#$' is not supported: its row is the whole file",
    );
    unsupported(
        change(&files(), &compose_and_npm(), |g| {
            let gone = id(g, WEB);
            g.nodes.retain(|n| n.id != gone);
            g.rels.retain(|r| r.start != gone && r.end != gone);
        }),
        "'docker-compose.yml#$.services['web'].ports[0]''s :EXPOSES relationship: two changes write different values into column 'service'",
    );
    unsupported(
        change(&files(), &compose_and_npm(), |g| {
            node_mut(g, WEB)
                .props
                .insert("file".into(), str("other.yml"));
        }),
        "docker-compose.yml#$.services['web'] column 'file': $file is the row's place, which an edit does not move",
    );
    unsupported(
        change(&files(), &compose_and_npm(), |g| {
            node_mut(g, PORT1)
                .props
                .insert("position".into(), CypherValue::Int(5));
        }),
        "docker-compose.yml#$.services['web'].ports[1] column 'position': $index(1) is the row's place, which an edit does not move",
    );
    unsupported(
        change(&files(), &compose_and_npm(), |g| {
            node_mut(g, DB).props.insert("name".into(), str("web"));
        }),
        "the name 'web' is taken",
    );
    let bare = [file("web/package.json", "{\"name\": \"web\"}")];
    unsupported(
        change(&bare, &compose_and_npm(), |g| {
            let dep = add_node(g, "Dependency", &[("name", str("x")), ("range", str("1"))]);
            add_rel(g, "REQUIRES", id(g, PKG), dep, &[]);
        }),
        "a new row of table 'deps': web/package.json#$.dependencies does not exist",
    );
    unsupported(
        change(&files(), &compose_and_npm(), |g| {
            add_node(
                g,
                "Package",
                &[("path", str("web/package.json")), ("name", str("x"))],
            );
        }),
        "a new row of table 'package': its rows path names one fixed place",
    );
}

#[test]
fn map_and_seq_collections_in_one_document_apply_adds_and_drops_together() {
    let mut cache = 0;
    let mut port = 0;
    let (patch, out) = changed(&files(), &compose_and_npm(), |g| {
        remove_node(g, DB);
        remove_node(g, PORT0);
        node_mut(g, PORT1)
            .props
            .insert("position".into(), CypherValue::Int(0));
        cache = add_node(
            g,
            "Service",
            &[
                ("name", str("cache")),
                ("image", str("redis:7")),
                ("file", str("docker-compose.yml")),
            ],
        );
        port = add_node(
            g,
            "Port",
            &[
                ("service", str("web")),
                ("position", CypherValue::Int(1)),
                ("mapping", str("8443:443")),
            ],
        );
        add_rel(g, "EXPOSES", id(g, WEB), port, &[]);
    });
    let compose = text(&out, "docker-compose.yml");
    assert!(!compose.contains("  db:\n"));
    assert!(compose.contains("cache:"));
    assert!(compose.contains("redis:7"));
    assert!(!compose.contains("\"80:80\""));
    assert!(compose.contains("\"443:443\""));
    assert!(compose.contains("8443:443"));
    assert_eq!(
        new_key(&patch, cache),
        "docker-compose.yml#$.services['cache']"
    );
    assert_eq!(
        new_key(&patch, port),
        "docker-compose.yml#$.services['web'].ports[1]"
    );
}
