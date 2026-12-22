//! CSV and line rows written back: cells spliced in place, rows deleted
//! and appended, foreign keys and join rows following the graph, every
//! other byte kept.

use super::fixtures::{
    env_and_owners, shop, shop_files, CUSTOMERS, ENV, ITEMS, ORDERS, OWNERS, PRODUCTS,
};
use super::*;

type Change = Box<dyn Fn(&mut EncodeGraph)>;

fn shop_now() -> Vec<FolderFile> {
    shop_files(ORDERS, ITEMS)
}

#[test]
fn an_unchanged_graph_leaves_every_text_view_as_it_is() {
    unchanged(&shop_now(), &shop());
    unchanged(
        &[file(".env", ENV), file("CODEOWNERS", OWNERS)],
        &env_and_owners(),
    );
    unchanged(
        &[file("people.csv", "\u{feff}id,name\r\n\"a\",Ada\r\nb,\"\"")],
        &person(),
    );
}

#[test]
fn a_csv_cell_keeps_its_quoting_and_gains_it_only_when_needed() {
    let (patch, files) = changed(&shop_now(), &shop(), |g| {
        node_mut(g, "eu/customers.csv#1")
            .props
            .insert("name".into(), str("Ada \"A\", L"));
        node_mut(g, "eu/customers.csv#2")
            .props
            .insert("name".into(), str("Eve"));
        node_mut(g, "orders.csv#0012")
            .props
            .insert("total".into(), CypherValue::Float(10.0));
    });
    assert_eq!(
        text(&files, "eu/customers.csv"),
        "id,name\n1,\"Ada \"\"A\"\", L\"\n2,\"Eve\"\n"
    );
    assert_eq!(
        text(&files, "orders.csv"),
        "id,customer,total\n0012,1,10.0\n0013,,3\n0014,2,1e2\n"
    );
    assert_eq!(patch.writes.len(), 2, "untouched files are not written");
    assert!(patch.keys.is_empty());
}

#[test]
fn new_nodes_and_relationships_append_rows() {
    let mut ids = (0, 0);
    let (patch, files) = changed(&shop_now(), &shop(), |g| {
        let cy = add_node(
            g,
            "Customer",
            &[("id", CypherValue::Int(3)), ("name", str("Cy"))],
        );
        let nib = add_node(g, "Product", &[("sku", str("p-3")), ("title", str("Nib"))]);
        let order = id(g, "orders.csv#0013");
        add_rel(g, "PLACED", cy, order, &[]);
        add_rel(g, "CONTAINS", order, nib, &[("qty", CypherValue::Int(4))]);
        ids = (cy, nib);
    });
    assert_eq!(
        text(&files, "eu/customers.csv"),
        format!("{CUSTOMERS}3,Cy\n")
    );
    assert_eq!(text(&files, "products.csv"), format!("{PRODUCTS}p-3,Nib\n"));
    assert_eq!(
        text(&files, "orders.csv"),
        "id,customer,total\n0012,1,9.5\n0013,3,3\n0014,2,1e2\n",
        "an empty foreign key fills"
    );
    assert_eq!(
        text(&files, "order_items.csv"),
        format!("{ITEMS}0013,p-3,4\n")
    );
    assert_eq!(new_key(&patch, ids.0), "eu/customers.csv#3");
    assert_eq!(new_key(&patch, ids.1), "products.csv#p-3");
}

#[test]
fn deletes_repoints_and_join_row_edits_touch_only_their_rows() {
    let (_, files) = changed(&shop_now(), &shop(), |g| {
        remove_node(g, "products.csv#p-1");
        let (bob, o12, o14) = (
            id(g, "eu/customers.csv#2"),
            id(g, "orders.csv#0012"),
            id(g, "orders.csv#0014"),
        );
        g.rels.retain(|r| r.rel_type != "PLACED");
        add_rel(g, "PLACED", bob, o12, &[]);
        let p2 = id(g, "products.csv#p-2");
        g.rels
            .retain(|r| !(r.rel_type == "CONTAINS" && r.start == o12 && r.end == p2));
        let qty = g
            .rels
            .iter_mut()
            .find(|r| r.rel_type == "CONTAINS" && r.start == o14)
            .unwrap();
        qty.props.insert("qty".into(), CypherValue::Int(6));
    });
    assert_eq!(text(&files, "products.csv"), "sku,title\np-2,Ink\n");
    assert_eq!(
        text(&files, "orders.csv"),
        "id,customer,total\n0012,2,9.5\n0013,,3\n0014,,1e2\n",
        "a foreign key re-points and clears"
    );
    assert_eq!(
        text(&files, "order_items.csv"),
        "order,sku,qty\n0014,p-2,6\n"
    );
}

#[test]
fn a_changed_key_rekeys_its_node_and_follows_into_every_reference() {
    let mut ids = (0, 0);
    let (patch, files) = changed(&shop_now(), &shop(), |g| {
        ids = (id(g, "products.csv#p-2"), id(g, "eu/customers.csv#2"));
        node_mut(g, "products.csv#p-2")
            .props
            .insert("sku".into(), str("p-9"));
        node_mut(g, "eu/customers.csv#2")
            .props
            .insert("id".into(), CypherValue::Int(7));
    });
    assert_eq!(
        text(&files, "products.csv"),
        "sku,title\np-1,Pen\np-9,Ink\n"
    );
    assert_eq!(
        text(&files, "order_items.csv"),
        "order,sku,qty\n0012,p-1,2\n0012,p-9,1\n0014,p-9,5\n"
    );
    assert_eq!(
        text(&files, "orders.csv"),
        "id,customer,total\n0012,1,9.5\n0013,,3\n0014,7,1e2\n"
    );
    assert_eq!(new_key(&patch, ids.0), "products.csv#p-9");
    assert_eq!(new_key(&patch, ids.1), "eu/customers.csv#7");
}

#[test]
fn csv_appends_keep_the_line_break_the_bom_and_a_missing_last_break() {
    let files = [file("people.csv", "\u{feff}id,name\r\n1,Ada\r\n2,Bob")];
    let (_, out) = changed(&files, &person(), |g| {
        remove_node(g, "people.csv#2");
        add_node(g, "Person", &[("id", str("3")), ("full", str("Cy"))]);
    });
    assert_eq!(
        text(&out, "people.csv"),
        "\u{feff}id,name\r\n1,Ada\r\n3,Cy\r\n"
    );
    let (_, out) = changed(&files, &person(), |g| {
        add_node(g, "Person", &[("id", str("3")), ("full", str(""))]);
    });
    assert_eq!(
        text(&out, "people.csv"),
        "\u{feff}id,name\r\n1,Ada\r\n2,Bob\r\n3,\"\"\r\n",
        "an empty string is quoted, so it reads back as one"
    );
    let (_, out) = changed(&[file("people.csv", "")], &person(), |g| {
        add_node(g, "Person", &[("id", str("1")), ("full", str("Ada"))]);
    });
    assert_eq!(
        text(&out, "people.csv"),
        "id,name\n1,Ada\n",
        "an empty file gains its header"
    );
    let (_, out) = changed(&[file("people.csv", "id,name\n")], &person(), |g| {
        add_node(g, "Person", &[("id", str("1")), ("full", str("Ada"))]);
    });
    assert_eq!(
        text(&out, "people.csv"),
        "id,name\n1,Ada\n",
        "a header-only file keeps its header without duplicating it"
    );
}

#[test]
fn lines_set_fill_clear_append_and_delete_through_the_template() {
    let mut ids = (0, 0, 0);
    let files = [file(".env", ENV), file("CODEOWNERS", OWNERS)];
    let (patch, out) = changed(&files, &env_and_owners(), |g| {
        node_mut(g, ".env#DB_URL")
            .props
            .insert("value".into(), str("sqlite://y"));
        node_mut(g, ".env#EMPTY")
            .props
            .insert("value".into(), str("1"));
        remove_node(g, "CODEOWNERS#/docs/");
        let var = add_node(g, "EnvVar", &[("name", str("NEW")), ("value", str("x=y"))]);
        let rule = add_node(
            g,
            "OwnerRule",
            &[("pattern", str("*.md")), ("owners", str("@docs"))],
        );
        node_mut(g, "CODEOWNERS#*.rs")
            .props
            .insert("pattern".into(), str("*.rs?"));
        ids = (var, rule, id(g, "CODEOWNERS#*.rs"));
    });
    assert_eq!(
        text(&out, ".env"),
        "# database\r\nDB_URL=sqlite://y\r\n\r\nEMPTY=1\r\n# NOT=a row\r\njust text\r\nNEW=x=y\r\n"
    );
    assert_eq!(
        text(&out, "CODEOWNERS"),
        "# owners\n*.rs? @rust-team @core\n\n*.md @docs\n"
    );
    assert_eq!(new_key(&patch, ids.0), ".env#NEW");
    assert_eq!(new_key(&patch, ids.1), "CODEOWNERS#*.md");
    assert_eq!(new_key(&patch, ids.2), "CODEOWNERS#*.rs?");
    let (_, out) = changed(&files, &env_and_owners(), |g| {
        node_mut(g, ".env#DB_URL").props.shift_remove("value");
    });
    assert!(text(&out, ".env").contains("\r\nDB_URL=\r\n"));
}

#[test]
fn line_edits_the_template_cannot_read_back_refuse() {
    let files = [file(".env", ENV), file("CODEOWNERS", OWNERS)];
    unsupported(
        change(&files, &env_and_owners(), |g| {
            node_mut(g, ".env#DB_URL")
                .props
                .insert("value".into(), str("a\nb"));
        }),
        ".env:2: a line cell cannot hold a line break",
    );
    unsupported(
        change(&files, &env_and_owners(), |g| {
            add_node(g, "EnvVar", &[("name", str("#X")), ("value", str("1"))]);
        }),
        "the edited files do not read back as the graph: '.env##X' is missing",
    );
    unsupported(
        change(&files, &env_and_owners(), |g| {
            node_mut(g, ".env#DB_URL")
                .props
                .insert("name".into(), str("A=B"));
        }),
        "the edited files do not read back as the graph:",
    );
}

#[test]
fn unmapped_ambiguous_and_unwritable_changes_refuse() {
    let files = shop_now();
    let cases: Vec<(Change, &str)> = vec![
        (
            Box::new(|g| {
                node_mut(g, "eu/customers.csv#1")
                    .props
                    .insert("age".into(), CypherValue::Int(3));
            }),
            "'eu/customers.csv#1': property 'age' is not mapped",
        ),
        (
            Box::new(|g| {
                node_mut(g, "eu/customers.csv#1").labels.push("Vip".into());
            }),
            "'eu/customers.csv#1' cannot change its labels",
        ),
        (
            Box::new(|g| node_mut(g, "eu/customers.csv#1").key = Some("eu/customers.csv#9".into())),
            "'eu/customers.csv#9' no longer matches the files",
        ),
        (
            Box::new(|g| {
                add_node(g, "Ghost", &[]);
            }),
            "a new :Ghost node has no NODE mapping",
        ),
        (
            Box::new(|g| {
                let (a, b) = (id(g, "eu/customers.csv#1"), id(g, "eu/customers.csv#2"));
                add_rel(g, "KNOWS", a, b, &[]);
            }),
            "('eu/customers.csv#1')-[:KNOWS]->('eu/customers.csv#2'): no RELATIONSHIP mapping writes it",
        ),
        (
            Box::new(|g| {
                let (a, o) = (id(g, "eu/customers.csv#2"), id(g, "orders.csv#0012"));
                add_rel(g, "PLACED", a, o, &[]);
            }),
            "'orders.csv#0012': its row holds one :PLACED relationship, and the graph gives it several",
        ),
        (
            Box::new(|g| {
                let r = g.rels.iter_mut().find(|r| r.rel_type == "CONTAINS").unwrap();
                r.props.insert("note".into(), str("x"));
            }),
            "property 'note' is not mapped",
        ),
        (
            Box::new(|g| {
                node_mut(g, "eu/customers.csv#1")
                    .props
                    .insert("name".into(), CypherValue::List(vec![str("a")]));
            }),
            "eu/customers.csv:2: a text cell cannot hold LIST",
        ),
        (
            Box::new(|g| {
                node_mut(g, "orders.csv#0012")
                    .props
                    .insert("total".into(), str("much"));
            }),
            "the edited files do not read back as the graph: orders.csv:2: property 'total' of :Order (column 'total') is declared FLOAT",
        ),
    ];
    for (edit, needle) in cases {
        unsupported(change(&files, &shop(), edit), needle);
    }
}

#[test]
fn a_new_row_needs_one_file_and_one_mapping() {
    let mut mapped = person();
    mapped.0["extensions"]["data_source_tables"]["people.csv"]["custom"] =
        json!({"relate": {"files": "people/*.csv"}});
    let files = [
        file("people/a.csv", "id,name\na,Ada\n"),
        file("people/b.csv", "id,name\nb,Bob\n"),
    ];
    unsupported(
        change(&files, &mapped, |g| {
            add_node(g, "Person", &[("id", str("c"))]);
        }),
        "a new row of table 'people.csv' has no file to go in: the table reads 2 files",
    );
    let mut twice = person();
    let list = &mut twice.0["extensions"]["data_source_mappings"]["default"];
    let mut again = list[0].clone();
    again["table"] = json!("staff.csv");
    list.as_array_mut().unwrap().push(again);
    twice.0["extensions"]["data_source_tables"]["staff.csv"] =
        json!({"source": "local", "columns": [{"name": "id"}, {"name": "name"}]});
    unsupported(
        change(&[file("people.csv", "id,name\n")], &twice, |g| {
            add_node(g, "Person", &[("id", str("c"))]);
        }),
        "a new :Person node matches more than one NODE mapping",
    );
}

#[test]
fn a_foreign_key_from_the_rows_own_node_re_points() {
    let mapped = ontology(
        json!({"step": {"labels": {"identifier": "Step"}, "properties": {"id": {"type": "STRING"}}}}),
        json!({"next": {"type": "NEXT", "from": {"node": "step"}, "to": {"node": "step"}}}),
        json!({"steps.csv": {"source": "local", "columns": [{"name": "id"}, {"name": "next"}]}}),
        json!([
            {"type": "NODE", "node": "step", "table": "steps.csv", "identifying_properties": ["id"], "properties": {"id": {"column": "id"}}},
            {"type": "RELATIONSHIP", "relationship": "next", "table": "steps.csv",
                "from_node_identifier": [{"node_property": "id", "relationship_column": "id"}],
                "to_node_identifier": [{"node_property": "id", "relationship_column": "next"}]}
        ]),
    );
    let files = [file("steps.csv", "id,next\nx,y\ny,\nz,\n")];
    unchanged(&files, &mapped);
    let (_, out) = changed(&files, &mapped, |g| {
        let (x, y, z) = (
            id(g, "steps.csv#x"),
            id(g, "steps.csv#y"),
            id(g, "steps.csv#z"),
        );
        g.rels.clear();
        add_rel(g, "NEXT", x, z, &[]);
        add_rel(g, "NEXT", z, y, &[]);
    });
    assert_eq!(text(&out, "steps.csv"), "id,next\nx,z\ny,\nz,y\n");
}

#[test]
fn two_tables_appending_to_one_file_separate_its_last_line_once() {
    let mapped = ontology(
        json!({
            "set": {"labels": {"identifier": "Set"},
                "properties": {"name": {"type": "STRING"}, "value": {"type": "STRING"}}},
            "pair": {"labels": {"identifier": "Pair"},
                "properties": {"name": {"type": "STRING"}, "value": {"type": "STRING"}}}
        }),
        json!({}),
        json!({
            "sets": {"source": "local", "columns": [{"name": "k"}, {"name": "v"}],
                "custom": {"relate": {"files": "conf", "format": "lines", "template": "{k}={v}"}}},
            "pairs": {"source": "local", "columns": [{"name": "k"}, {"name": "v"}],
                "custom": {"relate": {"files": "conf", "format": "lines", "template": "{k}:{v}"}}}
        }),
        json!([
            {"type": "NODE", "node": "set", "table": "sets", "identifying_properties": ["name"],
                "properties": {"name": {"column": "k"}, "value": {"column": "v"}}},
            {"type": "NODE", "node": "pair", "table": "pairs", "identifying_properties": ["name"],
                "properties": {"name": {"column": "k"}, "value": {"column": "v"}}}
        ]),
    );
    for brk in ["\n", "\r\n"] {
        let files = [file("conf", &format!("a=1{brk}b:2"))];
        let (_, out) = changed(&files, &mapped, |g| {
            add_node(g, "Set", &[("name", str("c")), ("value", str("3"))]);
            add_node(g, "Pair", &[("name", str("d")), ("value", str("4"))]);
        });
        assert_eq!(
            text(&out, "conf"),
            format!("a=1{brk}b:2{brk}c=3{brk}d:4{brk}"),
            "one break before the new rows, none between the tables' blocks"
        );
    }
}

#[test]
fn two_csv_tables_with_different_headers_on_an_empty_file_refuse() {
    let mapped = ontology(
        json!({
            "alpha": {"labels": {"identifier": "Alpha"}, "properties": {"id": {"type": "STRING"}}},
            "beta": {"labels": {"identifier": "Beta"}, "properties": {"code": {"type": "STRING"}}}
        }),
        json!({}),
        json!({
            "alphas": {"source": "local", "columns": [{"name": "id"}],
                "custom": {"relate": {"files": "shared.csv"}}},
            "betas": {"source": "local", "columns": [{"name": "code"}],
                "custom": {"relate": {"files": "shared.csv"}}}
        }),
        json!([
            {"type": "NODE", "node": "alpha", "table": "alphas", "identifying_properties": ["id"],
                "properties": {"id": {"column": "id"}}},
            {"type": "NODE", "node": "beta", "table": "betas", "identifying_properties": ["code"],
                "properties": {"code": {"column": "code"}}}
        ]),
    );
    unsupported(
        change(&[file("shared.csv", "")], &mapped, |g| {
            add_node(g, "Alpha", &[("id", str("a1"))]);
            add_node(g, "Beta", &[("code", str("b1"))]);
        }),
        "shared.csv: two CSV tables append different headers to an empty file",
    );
}
