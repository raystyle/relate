//! The CSV view: the byte-position scanner and rows read from it.

use super::fixtures::{shop, shop_files, ITEMS, ORDERS};
use super::*;
use crate::csv::{scan, Csv};

#[test]
fn the_scanner_keeps_every_field_span() {
    let text = "\u{feff}id,name\r\n1,\"Lovelace, \"\"Ada\"\"\"\r\n2,\r\n\r\n3,\"multi\nline\"";
    let Csv::Table { header, records } = scan("t.csv", text).unwrap() else {
        panic!("expected table");
    };
    assert_eq!(header.span.start, 3);
    let names: Vec<&str> = header.fields.iter().map(|f| f.value.as_str()).collect();
    assert_eq!(names, ["id", "name"]);
    assert_eq!(records.len(), 3);
    let quoted = &records[0].fields[1];
    assert!(quoted.quoted);
    assert_eq!(quoted.value, "Lovelace, \"Ada\"");
    assert_eq!(&text[quoted.span.clone()], "\"Lovelace, \"\"Ada\"\"\"");
    let first = &records[0];
    assert_eq!(&text[first.span.clone()], "1,\"Lovelace, \"\"Ada\"\"\"");
    assert_eq!(&text[first.span.end..first.next], "\r\n");
    let empty = &records[1].fields[1];
    assert!(!empty.quoted && empty.value.is_empty() && empty.span.is_empty());
    let last = &records[2];
    assert_eq!(last.fields[1].value, "multi\nline");
    assert_eq!(last.next, text.len());
}

#[test]
fn the_scanner_refuses_what_rfc_4180_does_not_spell() {
    let malformed = |text: &str, needle: &str| {
        let error = scan("t.csv", text).expect_err("refused");
        assert!(error.message.contains(needle), "{error}");
    };
    malformed("a,b\n1,\"open\n", "t.csv:2: a quoted field is never closed");
    malformed("a,b\n1,\"x\"y\n", "t.csv:2: text follows a closing quote");
    malformed("a,b\n1,x\"y\n", "t.csv:2: an unquoted field holds a quote");
    malformed(
        "a,b\n1,2\n3\n",
        "t.csv:3: the record has 1 fields, the header 2",
    );
    let empty = scan("t.csv", "").unwrap();
    assert!(matches!(empty, Csv::Empty));
}

fn items() -> CodecOntology {
    ontology(
        json!({"item": {
            "labels": {"identifier": "Item"},
            "properties": {
                "id": {"type": "STRING"},
                "n": {"type": "INTEGER"},
                "price": {"type": "FLOAT"},
                "ok": {"type": "BOOLEAN"},
                "day": {"type": "DATE"},
                "note": {},
                "file": {"type": "STRING"}
            }
        }}),
        json!({}),
        json!({"items": {"source": "local", "columns": [
            {"name": "id"}, {"name": "n"}, {"name": "price"}, {"name": "ok"},
            {"name": "day"}, {"name": "note"},
            {"name": "file", "custom": {"relate": {"path": "$file"}}}
        ], "custom": {"relate": {"files": "data/*.csv"}}}}),
        json!([{"type": "NODE", "node": "item", "table": "items", "properties": {
            "id": {"column": "id"}, "n": {"column": "n"}, "price": {"column": "price"},
            "ok": {"column": "ok"}, "day": {"column": "day"}, "note": {"column": "note"},
            "file": {"column": "file"}
        }, "identifying_properties": ["id"]}]),
    )
}

#[test]
fn csv_cells_are_strings_unless_declared() {
    let text = "extra,id,n,price,ok,day,note\nz,0012,7,2.5,true,2024-03-01,0012\nz,b,,,,,\"\"\n";
    let files = [file("data/a.csv", text), file("other.csv", "{")];
    let graph = decode(&files, &items());
    assert_eq!(graph.nodes.len(), 2);
    let day = super::declared::declared("DATE")
        .parse_text("2024-03-01")
        .ok()
        .unwrap();
    assert_eq!(
        node(&graph, "data/a.csv#0012"),
        &props(&[
            ("id", str("0012")),
            ("n", CypherValue::Int(7)),
            ("price", CypherValue::Float(2.5)),
            ("ok", CypherValue::Bool(true)),
            ("day", day),
            ("note", str("0012")),
            ("file", str("data/a.csv")),
        ])
    );
    assert_eq!(
        node(&graph, "data/a.csv#b"),
        &props(&[
            ("id", str("b")),
            ("note", str("")),
            ("file", str("data/a.csv"))
        ]),
        "an empty unquoted cell holds nothing, a quoted one the empty string"
    );
}

#[test]
fn a_csv_cell_its_declared_type_cannot_read_refuses_with_its_line() {
    let text = "id,n,price,ok,day,note\na,1,1,true,2024-01-01,\nb,seven,1,true,2024-01-01,\n";
    refused(
        decode_files(&[file("data/a.csv", text)], Some(&items())),
        "data/a.csv:3: property 'n' of :Item (column 'n') is declared INTEGER but its text spells no such value",
    );
    refused(
        decode_files(&[file("data/a.csv", "id,n\na,1\n")], Some(&items())),
        "data/a.csv: the header has no column 'price' (table 'items')",
    );
    refused(
        decode_files(
            &[file(
                "data/a.csv",
                "id,n,price,ok,day,note\n,1,1,true,2024-01-01,\n",
            )],
            Some(&items()),
        ),
        "data/a.csv:2: key property 'id' of :Item has no value",
    );
    refused(
        decode_files(
            &[file("data/a.csv", "id,n,price,ok,day,note\na,,,,,\na,,,,,\n")],
            Some(&items()),
        ),
        "data/a.csv:3: the row keys node 'data/a.csv#a', which the row at data/a.csv:2 keys already",
    );
}

#[test]
fn a_header_only_or_empty_csv_holds_no_rows() {
    let files = [
        file("data/a.csv", "id,n,price,ok,day,note\r\n"),
        file("data/b.csv", ""),
    ];
    assert!(decode(&files, &items()).nodes.is_empty());
}

#[test]
fn a_multi_column_key_joins_its_values_escaped() {
    let mapped = ontology(
        json!({"cell": {"labels": {"identifier": "Cell"},
            "properties": {"row": {"type": "INTEGER"}, "col": {"type": "STRING"}}}}),
        json!({}),
        json!({"grid.csv": {"source": "local", "columns": [{"name": "row"}, {"name": "col"}]}}),
        json!([{"type": "NODE", "node": "cell", "table": "grid.csv",
            "properties": {"row": {"column": "row"}, "col": {"column": "col"}}, "identifying_properties": ["row", "col"]}]),
    );
    let graph = decode(&[file("grid.csv", "row,col\n1,\"a,b\"\n1,a\\\n")], &mapped);
    let keys: Vec<&str> = graph.nodes.iter().map(|n| n.key.as_str()).collect();
    assert_eq!(keys, ["grid.csv#1,a\\,b", "grid.csv#1,a\\\\"]);
}

#[test]
fn a_single_key_value_never_spells_a_composite_key_or_a_document_path() {
    let mapped = ontology(
        json!({
            "one": {"labels": {"identifier": "One"}, "properties": {"k": {"type": "STRING"}}},
            "two": {"labels": {"identifier": "Two"},
                "properties": {"p": {"type": "STRING"}, "q": {"type": "STRING"}}}
        }),
        json!({}),
        json!({
            "ones": {"source": "local", "columns": [{"name": "k"}],
                "custom": {"relate": {"files": "grid.csv"}}},
            "twos": {"source": "local", "columns": [{"name": "p"}, {"name": "q"}],
                "custom": {"relate": {"files": "grid.csv"}}}
        }),
        json!([
            {"type": "NODE", "node": "one", "table": "ones",
                "properties": {"k": {"column": "k"}}, "identifying_properties": ["k"]},
            {"type": "NODE", "node": "two", "table": "twos",
                "properties": {"p": {"column": "p"}, "q": {"column": "q"}}, "identifying_properties": ["p", "q"]}
        ]),
    );
    let graph = decode(
        &[file("grid.csv", "k,p,q\n\"a,b\",a,b\n$.x,$,x\n")],
        &mapped,
    );
    let keys: Vec<&str> = graph.nodes.iter().map(|n| n.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "grid.csv#a\\,b",
            "grid.csv#\\$.x",
            "grid.csv#a,b",
            "grid.csv#\\$,x"
        ]
    );
}

#[test]
fn csv_write_refuses_invalid_declared_type_and_duplicate_key_on_readback() {
    let files = shop_files(ORDERS, ITEMS);
    unsupported(
        change(&files, &shop(), |g| {
            node_mut(g, "orders.csv#0012")
                .props
                .insert("total".into(), str("not-a-float"));
        }),
        "orders.csv:2: property 'total' of :Order (column 'total') is declared FLOAT",
    );
    unsupported(
        change(&files, &shop(), |g| {
            add_node(g, "Product", &[("sku", str("p-1")), ("title", str("Dup"))]);
        }),
        "keys node 'products.csv#p-1'",
    );
}
