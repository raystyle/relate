//! Relationships joined across CSV files: a foreign-key column of a
//! node's own table, and a join table whose rows are relationships.

use super::fixtures::{shop, shop_files, ITEMS, ORDERS};
use super::*;

#[test]
fn csv_files_join_through_foreign_keys_and_join_tables() {
    let graph = decode(&shop_files(ORDERS, ITEMS), &shop());
    assert_eq!(graph.nodes.len(), 7);
    assert_eq!(
        node(&graph, "eu/customers.csv#2"),
        &props(&[("id", CypherValue::Int(2)), ("name", str("Lovelace, Bob"))])
    );
    assert_eq!(
        node(&graph, "orders.csv#0014"),
        &props(&[("id", str("0014")), ("total", CypherValue::Float(100.0))])
    );
    assert_eq!(
        rels(&graph),
        [
            rel("CONTAINS", "orders.csv#0012", "products.csv#p-1"),
            rel("CONTAINS", "orders.csv#0012", "products.csv#p-2"),
            rel("CONTAINS", "orders.csv#0014", "products.csv#p-2"),
            rel("PLACED", "eu/customers.csv#1", "orders.csv#0012"),
            rel("PLACED", "eu/customers.csv#2", "orders.csv#0014"),
        ],
        "an empty foreign-key cell is no relationship"
    );
    let qty = graph
        .rels
        .iter()
        .find(|r| r.start == "orders.csv#0014")
        .map(|r| r.props.clone())
        .unwrap();
    assert_eq!(qty, props(&[("qty", CypherValue::Int(5))]));
}

#[test]
fn ends_identified_by_node_columns_join_as_by_properties() {
    let mut mapped = shop();
    for entry in mapped.0["extensions"]["data_source_mappings"]["default"]
        .as_array_mut()
        .unwrap()
    {
        let entry = entry.as_object_mut().unwrap();
        if let Some(properties) = entry.remove("identifying_properties") {
            entry.insert("identifying_columns".into(), properties);
        }
        for side in ["from_node_identifier", "to_node_identifier"] {
            for identifier in entry
                .get_mut(side)
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                let identifier = identifier.as_object_mut().unwrap();
                let property = identifier.remove("node_property").unwrap();
                identifier.insert("node_column".into(), property);
            }
        }
    }
    let files = shop_files(ORDERS, ITEMS);
    assert_eq!(decode(&files, &mapped), decode(&files, &shop()));
}

#[test]
fn a_key_naming_no_node_or_several_refuses() {
    refused(
        decode_files(
            &shop_files("id,customer,total\n0012,9,1\n", ""),
            Some(&shop()),
        ),
        "orders.csv:2: :PLACED relationship: from key (9) names no :Customer",
    );
    refused(
        decode_files(
            &shop_files(ORDERS, "order,sku,qty\n0012,p-9,1\n"),
            Some(&shop()),
        ),
        "order_items.csv:2: :CONTAINS relationship: to key ('p-9') names no :Product",
    );
    refused(
        decode_files(&shop_files("id,customer,total\n0012,one,1\n", ""), Some(&shop())),
        "orders.csv:2: :PLACED relationship: from key (column 'customer') is declared INTEGER but its text spells no such value",
    );
    let mut files = shop_files("id,customer,total\n0012,1,1\n", "");
    files.push(file("us/customers.csv", "id,name\n1,Eve\n"));
    refused(
        decode_files(&files, Some(&shop())),
        "orders.csv:2: :PLACED relationship: from key (1) names more than one :Customer",
    );
}

#[test]
fn a_key_in_the_rows_own_file_wins_over_other_files() {
    let mapped = ontology(
        json!({"step": {"labels": {"identifier": "Step"}, "properties": {"id": {"type": "STRING"}}}}),
        json!({"next": {"type": "NEXT", "from": {"node": "step"}, "to": {"node": "step"}}}),
        json!({"steps": {"source": "local", "columns": [{"name": "id"}, {"name": "next"}],
            "custom": {"relate": {"files": "*.csv"}}}}),
        json!([
            {"type": "NODE", "node": "step", "table": "steps", "identifying_properties": ["id"], "properties": {"id": {"column": "id"}}},
            {"type": "RELATIONSHIP", "relationship": "next", "table": "steps",
                "from_node_identifier": [{"node_property": "id", "relationship_column": "id"}],
                "to_node_identifier": [{"node_property": "id", "relationship_column": "next"}]}
        ]),
    );
    let files = [
        file("a.csv", "id,next\nx,y\ny,\n"),
        file("b.csv", "id,next\ny,z\nz,\n"),
    ];
    let graph = decode(&files, &mapped);
    assert_eq!(
        rels(&graph),
        [
            rel("NEXT", "a.csv#x", "a.csv#y"),
            rel("NEXT", "b.csv#y", "b.csv#z")
        ]
    );
}

#[test]
fn relationship_ends_must_cover_the_end_node_key() {
    let files = shop_files(ORDERS, ITEMS);
    let edits: Vec<(Edit, &str)> = vec![
        (
            Box::new(|o| {
                o["extensions"]["data_source_mappings"]["default"][3]["from_node_identifier"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"node_property": "name", "relationship_column": "customer"}))
            }),
            "from_node_identifier maps properties [id, name], but node 'customer' is identified by [id]",
        ),
        (
            Box::new(|o| {
                o["extensions"]["data_source_mappings"]["default"][3]["to_node_identifier"][0]
                    ["relationship_column"] = json!("nope")
            }),
            "nope",
        ),
        (
            Box::new(|o| o["relationships"]["placed"]["from"]["node"] = json!("ghost")),
            "from node 'ghost' has no NODE mapping",
        ),
        (
            Box::new(|o| {
                o["extensions"]["data_source_mappings"]["default"][3]["relationship"] =
                    json!("ghost")
            }),
            "Missing relationship with id 'ghost' for relationship mapping",
        ),
        (
            Box::new(|o| {
                o["extensions"]["data_source_mappings"]["default"][1]["table"] = json!("customers")
            }),
            "table 'customers' already maps node 'customer'; a table maps at most one node",
        ),
    ];
    for (edit, needle) in edits {
        let mut mapped = shop();
        edit(&mut mapped.0);
        refused(decode_files(&files, Some(&mapped)), needle);
    }
}

#[test]
fn a_partly_empty_end_key_refuses() {
    let mapped = ontology(
        json!({
            "cell": {"labels": {"identifier": "Cell"},
                "properties": {"row": {"type": "INTEGER"}, "col": {"type": "STRING"}}},
            "note": {"labels": {"identifier": "Note"}, "properties": {"id": {"type": "STRING"}}}
        }),
        json!({"on": {"type": "ON", "from": {"node": "note"}, "to": {"node": "cell"}}}),
        json!({
            "grid.csv": {"source": "local", "columns": [{"name": "row"}, {"name": "col"}]},
            "notes.csv": {"source": "local", "columns": [{"name": "id"}, {"name": "row"}, {"name": "col"}]}
        }),
        json!([
            {"type": "NODE", "node": "cell", "table": "grid.csv", "identifying_properties": ["row", "col"],
                "properties": {"row": {"column": "row"}, "col": {"column": "col"}}},
            {"type": "NODE", "node": "note", "table": "notes.csv", "identifying_properties": ["id"],
                "properties": {"id": {"column": "id"}}},
            {"type": "RELATIONSHIP", "relationship": "on", "table": "notes.csv",
                "from_node_identifier": [{"node_property": "id", "relationship_column": "id"}],
                "to_node_identifier": [{"node_property": "col", "relationship_column": "col"}, {"node_property": "row", "relationship_column": "row"}]}
        ]),
    );
    let grid = file("grid.csv", "row,col\n1,a\n");
    let graph = decode(
        &[grid.clone(), file("notes.csv", "id,row,col\nn,1,a\nm,,\n")],
        &mapped,
    );
    assert_eq!(rels(&graph), [rel("ON", "notes.csv#n", "grid.csv#1,a")]);
    refused(
        decode_files(
            &[grid, file("notes.csv", "id,row,col\nn,1,\n")],
            Some(&mapped),
        ),
        "notes.csv:2: :ON relationship: to key is partly empty",
    );
}

#[test]
fn write_refuses_ambiguous_cross_file_join_key() {
    let mut multi_customer_files = shop_files(ORDERS, ITEMS);
    multi_customer_files.push(file("us/customers.csv", "id,name\n7,Eve\n"));
    unsupported(
        change(&multi_customer_files, &shop(), |g| {
            node_mut(g, "us/customers.csv#7")
                .props
                .insert("id".into(), CypherValue::Int(1));
        }),
        "orders.csv:2: :PLACED relationship: from key (1) names more than one :Customer",
    );
}

#[test]
fn write_refuses_half_empty_rel_row_dangling_end() {
    let ont = ontology(
        json!({
            "person": {
                "labels": {"identifier": "Person"},
                "properties": {"id": {"type": "STRING"}}
            }
        }),
        json!({
            "knows": {
                "type": "KNOWS",
                "from": {"node": "person"},
                "to": {"node": "person"}
            }
        }),
        json!({
            "people.csv": {"source": "local", "columns": [{"name": "id"}]},
            "knows.csv": {"source": "local", "columns": [{"name": "a"}, {"name": "b"}]}
        }),
        json!([
            {"type": "NODE", "node": "person", "table": "people.csv", "identifying_properties": ["id"],
             "properties": {"id": {"column": "id"}}},
            {"type": "RELATIONSHIP", "relationship": "knows", "table": "knows.csv",
             "from_node_identifier": [{"node_property": "id", "relationship_column": "a"}],
             "to_node_identifier": [{"node_property": "id", "relationship_column": "b"}]}
        ]),
    );
    let files = [
        file("people.csv", "id\nalice\nbob\n"),
        file("knows.csv", "a,b\nalice,\n"),
    ];
    unsupported(
        change(&files, &ont, |g| {
            remove_node(g, "people.csv#alice");
        }),
        "knows.csv:2: :KNOWS relationship: from key ('alice') names no :Person",
    );
}
