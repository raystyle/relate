//! Declared types: a text cell parsed from its text, a document cell
//! coerced losslessly, and the refusals of both.

use chrono::NaiveDate;
use ontology_graph_spec::model::property::Neo4jType;

use super::*;
use crate::declared::Declared;

/// The declared type an ontology property spelling `token` reads as.
pub(super) fn declared(token: &str) -> Declared {
    let ty: Neo4jType = serde_json::from_value(json!(token)).expect("an ontology type spelling");
    Declared::try_from(ty).expect("a type the codec knows")
}

fn text(token: &str, text: &str) -> Result<CypherValue, String> {
    declared(token).parse_text(text).map_err(|m| m.detail)
}

#[test]
fn a_text_cell_parses_into_its_declared_type() {
    assert_eq!(text("ANY", "0012"), Ok(str("0012")));
    assert_eq!(text("STRING", "0012"), Ok(str("0012")));
    assert_eq!(text("INTEGER", "0012"), Ok(CypherValue::Int(12)));
    assert_eq!(text("INTEGER16", "-3"), Ok(CypherValue::Int(-3)));
    assert_eq!(text("FLOAT", "2"), Ok(CypherValue::Float(2.0)));
    assert_eq!(text("BOOLEAN", "false"), Ok(CypherValue::Bool(false)));
    let date = text("DATE", "2024-03-01").unwrap();
    let date = relate_core::cypher_to_value(&date);
    assert_eq!(
        date.as_temporal().unwrap().iso_string(),
        NaiveDate::from_ymd_opt(2024, 3, 1).unwrap().to_string()
    );
    for (token, bad) in [
        ("INTEGER", "1.5"),
        ("FLOAT", "NaN"),
        ("FLOAT", "inf"),
        ("BOOLEAN", "True"),
        ("DATE", "03/01/2024"),
        ("LIST<STRING>", "a"),
        ("POINT", "1,2"),
    ] {
        assert_eq!(
            text(token, bad),
            Err(format!(
                "is declared {token} but its text spells no such value"
            ))
        );
    }
}

#[test]
fn only_strings_and_integers_key_a_node() {
    for token in ["STRING", "INTEGER", "INTEGER8"] {
        assert!(declared(token).key_kind().is_some(), "{token}");
    }
    for token in ["ANY", "FLOAT", "BOOLEAN", "DATE", "LIST<STRING>"] {
        assert!(declared(token).key_kind().is_none(), "{token}");
    }
}

#[test]
fn a_document_cell_coerces_losslessly_or_refuses() {
    assert_eq!(
        declared("FLOAT").coerce(CypherValue::Int(3)).ok(),
        Some(CypherValue::Float(3.0))
    );
    assert_eq!(
        declared("LIST<FLOAT>")
            .coerce(CypherValue::List(vec![
                CypherValue::Int(1),
                CypherValue::Float(2.5)
            ]))
            .ok(),
        Some(CypherValue::List(vec![
            CypherValue::Float(1.0),
            CypherValue::Float(2.5)
        ]))
    );
    let misfit = declared("LIST<INTEGER>")
        .coerce(CypherValue::List(vec![CypherValue::Int(1), str("x")]))
        .err()
        .unwrap();
    assert_eq!(misfit.item, Some(1));
    assert!(declared("DURATION").coerce(str("PT15M")).is_ok());
    assert!(declared("STRING").coerce(CypherValue::Int(1)).is_err());
}

#[test]
fn a_list_item_misfit_names_its_item() {
    let mapped = ontology(
        json!({"doc": {"labels": {"identifier": "Doc"},
            "properties": {"id": {"type": "STRING"}, "tags": {"type": "LIST<INTEGER>"}}}}),
        json!({}),
        json!({"docs": {"source": "local", "columns": [{"name": "id"}, {"name": "tags"}],
            "custom": {"relate": {"files": "*.yaml", "rows": "$[*]"}}}}),
        json!([{"type": "NODE", "node": "doc", "table": "docs", "identifying_properties": ["id"],
            "properties": {"id": {"column": "id"}, "tags": {"column": "tags"}}}]),
    );
    refused(
        decode_files(
            &[file("d.yaml", "- {id: a, tags: [1, x]}\n")],
            Some(&mapped),
        ),
        "d.yaml#$[0]: property 'tags' of :Doc (column 'tags', item 1) is declared LIST<INTEGER> but holds STRING",
    );
}

#[test]
fn a_refusal_never_quotes_the_cell_it_refuses() {
    const SECRET: &str = "sk_live_51HxSECRETvalue";
    let env = ontology(
        json!({"var": {"labels": {"identifier": "EnvVar"},
            "properties": {"name": {"type": "STRING"}, "port": {"type": "INTEGER"}}}}),
        json!({}),
        json!({"env": {"source": "local", "columns": [{"name": "key"}, {"name": "value"}],
            "custom": {"relate": {"files": ".env", "format": "lines", "template": "{key}={value}"}}}}),
        json!([{"type": "NODE", "node": "var", "table": "env", "identifying_properties": ["name"],
            "properties": {"name": {"column": "key"}, "port": {"column": "value"}}}]),
    );
    let error = refused(
        decode_files(
            &[file(".env", &format!("PORT=80\nAPI_KEY={SECRET}\n"))],
            Some(&env),
        ),
        ".env:2: property 'port' of :EnvVar (column 'value') is declared INTEGER but its text spells no such value",
    );
    assert!(!error.message.contains(SECRET), "{error}");
    let dated = ontology(
        json!({"doc": {"labels": {"identifier": "Doc"},
            "properties": {"id": {"type": "STRING"}, "day": {"type": "DATE"}}}}),
        json!({}),
        json!({"docs": {"source": "local", "columns": [{"name": "id"}, {"name": "day"}],
            "custom": {"relate": {"files": "*.yaml", "rows": "$[*]"}}}}),
        json!([{"type": "NODE", "node": "doc", "table": "docs", "identifying_properties": ["id"],
            "properties": {"id": {"column": "id"}, "day": {"column": "day"}}}]),
    );
    let error = refused(
        decode_files(
            &[file("d.yaml", &format!("- {{id: a, day: {SECRET}}}\n"))],
            Some(&dated),
        ),
        "d.yaml#$[0]: property 'day' of :Doc (column 'day') is declared DATE but holds STRING, which is no ISO-8601 value of the type",
    );
    assert!(!error.message.contains(SECRET), "{error}");
}
