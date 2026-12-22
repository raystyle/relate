//! The host's decode budget: the JSON value bound and the shipped limits
//! a realistic graph meets.

use super::*;

/// The value bound counts the structural bytes outside strings: exact for
/// non-empty containers, one over for an empty one, and blind to the
/// commas, colons and brackets inside a string (escaped quotes included).
#[test]
fn the_value_bound_counts_structure_outside_strings() {
    assert_eq!(json_values_bound(b"1"), 1);
    assert_eq!(json_values_bound(b"[1,2,3]"), 4);
    assert_eq!(json_values_bound(br#"{"a":1,"b":[true,null]}"#), 7);
    assert_eq!(json_values_bound(b"[]"), 2);
    assert_eq!(json_values_bound(br#"["a,b:[{", "\",]"]"#), 3);
}

#[test]
fn the_value_bound_handles_escape_and_boundary_transitions() {
    assert_eq!(json_values_bound(b""), 1);
    assert_eq!(json_values_bound(br#"["\\",1]"#), 3);
    assert_eq!(json_values_bound(br#"["\\\",",2]"#), 3);
    assert_eq!(json_values_bound(br#"["\\\\",3]"#), 3);
    assert_eq!(json_values_bound(br#"\[,\]"#), 3);
    assert_eq!(json_values_bound(br#"["a\"#), 2);
    assert_eq!(json_values_bound(br#"["a""b",1]"#), 3);
}

#[test]
fn decode_response_counts_escaped_strings_without_false_budget_refusal() {
    let graph = CodecGraph {
        nodes: vec![CodecNode {
            key: r#"a\"b\\,:[{}"#.into(),
            labels: vec!["File".into()],
            props: IndexMap::from([(
                "text".to_string(),
                CypherValue::Str(r#"[1,2,3],{\"k\":\"v\"}\\"#.into()),
            )]),
        }],
        rels: Vec::new(),
    };
    let line = Response::success(json!(1), serde_json::to_value(&graph).unwrap()).to_line();
    let values = json_values_bound(line.as_bytes());
    assert_eq!(
        decode_response_within::<CodecGraph>(line.as_bytes(), 1, values),
        Ok(graph)
    );
    assert_eq!(
        decode_response_within::<CodecGraph>(line.as_bytes(), 1, values - 1),
        Err(CodecWireError::TooManyValues {
            values,
            budget: values - 1,
        })
    );
}

/// A dense answer — one list property of many small values, a few bytes
/// each on the line and a JSON tree node each while it decodes — is
/// refused past the decode budget before any of it decodes; the same
/// answer under the budget decodes whole.
#[test]
fn a_dense_answer_past_the_value_budget_is_refused_before_decoding() {
    let dense = CodecGraph {
        nodes: vec![CodecNode {
            key: "a.txt".into(),
            labels: vec!["File".into()],
            props: IndexMap::from([(
                "xs".to_string(),
                CypherValue::List(vec![CypherValue::Int(0); 10_000]),
            )]),
        }],
        rels: Vec::new(),
    };
    let line = Response::success(json!(1), serde_json::to_value(&dense).unwrap()).to_line();
    let values = json_values_bound(line.as_bytes());
    assert!(values > 10_000, "{values}");
    assert_eq!(
        decode_response_within::<CodecGraph>(line.as_bytes(), 1, 1_000),
        Err(CodecWireError::TooManyValues {
            values,
            budget: 1_000
        })
    );
    assert_eq!(
        decode_response_within::<CodecGraph>(line.as_bytes(), 1, values),
        Ok(dense.clone())
    );
    // The shipped decode runs under the shipped budget.
    assert_eq!(decode_response::<CodecGraph>(line.as_bytes(), 1), Ok(dense));
}

/// A realistic folder graph past 500,000 nodes and relationships —
/// 250,000 line nodes under 2,500 files, each joined by its `HAS_LINE`,
/// every key, label and text as short as a real folder spells them —
/// decodes under the shipped limits, and spells close to 8 bytes per
/// value: grown, a graph this terse meets the value budget at about the
/// byte cap, never far short of it.
#[test]
fn a_realistic_graph_meets_the_value_budget_at_about_the_byte_cap() {
    let mut graph = CodecGraph::default();
    for file in 0..2_500 {
        let path = format!("notes/{file}.txt");
        graph.nodes.push(CodecNode {
            key: path.clone(),
            labels: vec!["File".into()],
            props: IndexMap::from([("path".to_string(), CypherValue::Str(path.clone()))]),
        });
        for line in 1..=100 {
            let key = format!("{path}#{line}");
            graph.nodes.push(CodecNode {
                key: key.clone(),
                labels: vec!["Line".into()],
                props: IndexMap::from([(
                    "text".to_string(),
                    CypherValue::Str("- [ ] todo".into()),
                )]),
            });
            graph.rels.push(CodecRel {
                rel_type: "HAS_LINE".into(),
                start: path.clone(),
                end: key,
                props: IndexMap::from([("order".to_string(), CypherValue::Int(line))]),
            });
        }
    }
    assert!(graph.nodes.len() + graph.rels.len() > 500_000);
    let line = Response::success(json!(1), serde_json::to_value(&graph).unwrap()).to_line();
    let bytes = line.len() as u64;
    let values = json_values_bound(line.as_bytes());
    assert!(bytes <= MAX_CODEC_MESSAGE_BYTES, "{bytes} bytes");
    assert!(values <= MAX_CODEC_ANSWER_VALUES, "{values} values");
    assert!(
        bytes >= 7 * values,
        "{bytes} bytes for {values} values: the value budget would bind well before the byte cap"
    );
    let decoded: CodecGraph = decode_response(line.as_bytes(), 1).unwrap();
    assert_eq!(decoded, graph);
}
