use super::*;

#[test]
fn every_value_fixture_matches_canonical_encoding() {
    // The core golden assertion against the module itself.
    golden::assert_all_match(value_to_wire_json);
}

#[test]
fn serialized_key_orders_match_the_documented_construction() {
    // ADR-0634: the byte stream keeps the encoder's construction order —
    // rows keyed in column order, entities `kind`-first, envelope
    // `columns`-first. String-level pins (Value equality ignores order),
    // kept here beside their only caller rather than in the cross-surface
    // `golden` substrate, which serves surface-consumed fixtures.
    //
    // A mixed-order RETURN: keys serialize in the statement's column
    // order, not sorted — and not the row map's own order: the entries
    // are inserted a-, m-, z-first, so only an encoder that walks
    // `columns` (not the map) produces the expected sequence.
    let columns: Vec<String> = ["z", "a", "m"].iter().map(|c| c.to_string()).collect();
    let row: IndexMap<String, CypherValue> = IndexMap::from([
        ("a".to_string(), CypherValue::Int(1)),
        ("m".to_string(), CypherValue::Int(2)),
        ("z".to_string(), CypherValue::Int(3)),
    ]);
    let wire_row = row_to_wire_json(&columns, &row);
    assert_eq!(
        wire_row.to_string(),
        r#"{"z":3,"a":1,"m":2}"#,
        "a row object's keys must serialize in the columns order (ADR-0634)"
    );
    // An entity object opens with its discriminator (ADR-0223).
    let node = golden::value_fixtures()
        .into_iter()
        .find(|fixture| fixture.name == "node")
        .expect("the node fixture exists")
        .value;
    assert!(
        value_to_wire_json(&node)
            .to_string()
            .starts_with(r#"{"kind":"node""#),
        "a wire node must serialize with its `kind` discriminator first (ADR-0634)"
    );
    // The envelope's full member sequence, read off the object's iteration
    // order (insertion order under ADR-0634; without it a `BTreeMap`
    // sorts and this fails). The fixture is built through
    // `response_envelope` itself, so the pin covers the production
    // builder's order — the one home of the member-order fact.
    let (_columns, _row, envelope) = golden::golden_row();
    let members: Vec<&str> = envelope
        .as_object()
        .expect("the golden envelope is an object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        members,
        [
            "columns",
            "columnTypes",
            "rows",
            "stats",
            "notifications",
            "elapsed_ms",
            "parse_ms",
            "plan_ms",
            "execute_ms",
            "lex_parse_ms",
            "rewrite_ms",
            "lower_ms",
            "result_generation_ms",
            "plan_cache",
            "error",
            "plan",
        ],
        "the envelope serializes in its documented member order (ADR-0634)"
    );
}

#[test]
fn no_structured_variant_is_a_display_string() {
    // Guards the historical bug: Node/Rel/Path/Point/Geometry/Vector must
    // be JSON objects/arrays, never stringified. (Temporals are ISO
    // strings by design and are excluded here.)
    for f in golden::value_fixtures() {
        let got = value_to_wire_json(&f.value);
        let is_structured_variant = matches!(
            f.value,
            CypherValue::Node { .. }
                | CypherValue::Relationship { .. }
                | CypherValue::Path { .. }
                | CypherValue::Point(_)
                | CypherValue::Geometry(_)
                | CypherValue::Vector { .. }
                | CypherValue::List(_)
                | CypherValue::Map(_)
        );
        if is_structured_variant {
            assert!(
                got.is_object() || got.is_array(),
                "fixture `{}` must encode structured, got {}",
                f.name,
                got
            );
        }
    }
}

#[test]
fn vector_is_structured_not_display_string() {
    let v = CypherValue::vector(
        crate::value::VectorCoordKind::Int8,
        crate::vector::coords::VectorCoords::from_int(vec![1i64, -2]),
    );
    let got = value_to_wire_json(&v);
    assert_eq!(
        got,
        serde_json::json!({"type": "INTEGER8", "dim": 2, "values": [1, -2]})
    );
}

#[test]
fn stats_includes_all_eleven_with_zeros() {
    let (snap, expected) = golden::stats_fixture();
    let got = stats_to_wire_json(&snap);
    assert_eq!(got, expected);
    // All 11 keys present even where the value is zero.
    let obj = got.as_object().unwrap();
    assert_eq!(obj.len(), 11);
    assert_eq!(obj.get("labels_removed"), Some(&Value::Number(0u64.into())));
}

#[test]
fn default_stats_are_all_zero_but_present() {
    let got = stats_to_wire_json(&WireStatsSnapshot::default());
    let obj = got.as_object().unwrap();
    assert_eq!(obj.len(), 11);
    for (_k, v) in obj {
        assert_eq!(v, &Value::Number(0u64.into()));
    }
}

/// [`stats_from_wire_json`] is the encoder's inverse: a snapshot whose 11
/// counters are all distinct round-trips, so a counter wired to the wrong
/// field fails here.
#[test]
fn stats_from_wire_json_inverts_the_encoder() {
    let snap = WireStatsSnapshot {
        nodes_created: 1,
        nodes_deleted: 2,
        relationships_created: 3,
        relationships_deleted: 4,
        properties_set: 5,
        labels_added: 6,
        labels_removed: 7,
        indexes_added: 8,
        indexes_removed: 9,
        constraints_added: 10,
        constraints_removed: 11,
    };
    let wire = stats_to_wire_json(&snap);
    assert_eq!(
        stats_from_wire_json(wire.as_object().unwrap()).unwrap(),
        snap
    );
}

/// A canonical counter that is missing or not an unsigned integer is the
/// inverse's error, naming the entry — the text the recording reader
/// surfaces verbatim. Entries outside the canonical set are ignored.
#[test]
fn stats_from_wire_json_names_the_offending_counter() {
    let mut stats = stats_to_wire_json(&WireStatsSnapshot::default())
        .as_object()
        .unwrap()
        .clone();
    stats.remove("properties_set");
    assert_eq!(
        stats_from_wire_json(&stats).unwrap_err(),
        "stats entry `properties_set` is missing or not an unsigned integer"
    );
    stats.insert("properties_set".into(), Value::String("5".into()));
    assert_eq!(
        stats_from_wire_json(&stats).unwrap_err(),
        "stats entry `properties_set` is missing or not an unsigned integer"
    );
    stats.insert("properties_set".into(), Value::from(5));
    stats.insert("not_a_counter".into(), Value::from(1));
    assert!(stats_from_wire_json(&stats).is_ok());
}

/// Every counter's Bolt key is its envelope key respelled to Neo4j's
/// kebab-case wire vocabulary (ADR-0309), derived by
/// [`StatCounter::bolt_key`]: the expected spellings are pinned here so a
/// change to the derivation or to an envelope key fails here, not on the
/// wire.
#[test]
fn every_counter_carries_its_bolt_wire_key() {
    let expected = [
        "nodes-created",
        "nodes-deleted",
        "relationships-created",
        "relationships-deleted",
        "properties-set",
        "labels-added",
        "labels-removed",
        "indexes-added",
        "indexes-removed",
        "constraints-added",
        "constraints-removed",
    ];
    for (counter, expected) in STAT_COUNTERS.iter().zip(expected) {
        assert_eq!(counter.bolt_key(), expected, "{}", counter.key);
    }
}

#[test]
fn success_envelope_shape() {
    let columns = vec!["a".to_string(), "b".to_string()];
    let mut row = IndexMap::new();
    row.insert("a".to_string(), CypherValue::Int(1));
    row.insert("b".to_string(), CypherValue::Str("x".into()));
    let rows = vec![row_to_wire_json(&columns, &row)];
    let stats = stats_to_wire_json(&WireStatsSnapshot::default());
    let column_types = vec!["INTEGER".to_string(), "STRING".to_string()];
    let env = response_envelope(ResponseEnvelope {
        columns: &columns,
        column_types: &column_types,
        rows,
        stats,
        notifications: &[],
        timings: golden::FIXTURE_TIMING_STAMP,
        plan: None,
        row_cap: None,
    });

    let obj = env.as_object().unwrap();
    // Exactly the sixteen canonical keys, with `rows` (not `data`) — the
    // LABS-1120 fine sub-split and the plan-cache outcome joined the
    // eleven.
    assert_eq!(obj.len(), 16);
    // LABS-418: the structured plan is always present, null here.
    assert!(obj["plan"].is_null());
    assert!(obj.contains_key("columns"));
    assert!(obj.contains_key("rows"));
    assert!(obj.contains_key("stats"));
    // ADR-0363 decision 9: always present, empty on a plain run.
    assert_eq!(env[notification_keys::NOTIFICATIONS], serde_json::json!([]));
    // ADR-0224: the per-column type names, beside `columns`, same order.
    assert_eq!(
        env.get("columnTypes"),
        Some(&serde_json::json!(["INTEGER", "STRING"]))
    );
    // ADR-0221: the engine-reported statement elapsed, in milliseconds —
    // re-sourced from the fixture stamp, never re-typed — and ADR-0491:
    // its PARSE / PLAN / EXECUTE split beside it, each split key carrying
    // the caller's value.
    assert_eq!(
        obj.get("elapsed_ms"),
        Some(&Value::from(golden::FIXTURE_TIMING_STAMP.elapsed_ms))
    );
    for (key, value) in [
        ("parse_ms", golden::FIXTURE_TIMING_STAMP.parse_ms),
        ("plan_ms", golden::FIXTURE_TIMING_STAMP.plan_ms),
        ("execute_ms", golden::FIXTURE_TIMING_STAMP.execute_ms),
    ] {
        assert_eq!(
            obj.get(key),
            Some(&Value::from(value)),
            "the split key {key} carries the caller's value"
        );
    }
    assert_eq!(obj.get("error"), Some(&Value::Null));
    assert_eq!(env["rows"][0], serde_json::json!({"a": 1, "b": "x"}));
}

/// ADR-0363 decision 9: the envelope's `notifications` array carries the
/// engine-native objects, in order, and stays present when non-empty.
#[test]
fn success_envelope_carries_native_notification_objects() {
    let notification = super::Notification::new(
        super::NotificationKind::CartesianProduct,
        "the MATCH patterns share no join anchor",
    )
    .with_operator_id(2);
    let env = response_envelope(ResponseEnvelope {
        columns: &[],
        column_types: &[],
        rows: Vec::new(),
        stats: stats_to_wire_json(&WireStatsSnapshot::default()),
        notifications: std::slice::from_ref(&notification),
        timings: golden::FIXTURE_TIMING_STAMP,
        plan: None,
        row_cap: None,
    });
    let entries = env[notification_keys::NOTIFICATIONS]
        .as_array()
        .expect("the array is present");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["code"], notification.code());
    assert_eq!(entries[0]["gql_status"], "03N90");
    assert_eq!(entries[0]["operator_id"], 2);
    assert_eq!(entries[0]["remedy"], notification.remedy());
}

#[test]
fn column_type_name_covers_the_adr_0224_set() {
    // One name per variant of the golden row's values, in column order; the
    // golden envelope pins the same derivation, this pins the mapping itself.
    let (_, row, _) = golden::golden_row();
    let names: Vec<&str> = row.values().map(super::column_type_name).collect();
    assert!(names.iter().all(|n| {
        [
            "STRING",
            "INTEGER",
            "FLOAT",
            "BOOLEAN",
            "NODE",
            "RELATIONSHIP",
            "PATH",
            "LIST",
            "MAP",
            "POINT",
            "DATETIME",
            "DATE",
            "TIME",
            "DURATION",
            "VECTOR",
            "UUID",
            "BINARY",
            "ANY",
        ]
        .contains(n)
    }));
    // Null stamps ANY (ADR-0224 stamping rule).
    assert_eq!(super::column_type_name(&CypherValue::Null), "ANY");
}

#[test]
fn the_uuid_kind_classifies_and_crosses_its_wire_string() {
    // ADR-0747: the reserved name goes live — a Uuid value classifies
    // `UUID` on both sides of the bridge, and its wire JSON is the
    // canonical hyphenated string (so the recording format is unchanged).
    let u = CypherValue::Uuid(0x550e8400_e29b_41d4_a716_446655440000);
    assert_eq!(super::column_type_name(&u), "UUID");
    assert_eq!(
        value_to_wire_json(&u),
        serde_json::json!("550e8400-e29b-41d4-a716-446655440000")
    );
    // The display form is the bare text — not a quoted string.
    assert_eq!(u.to_string(), "550e8400-e29b-41d4-a716-446655440000");
    // Equality is within the kind only; two UUIDs never order.
    assert_eq!(u, CypherValue::Uuid(0x550e8400_e29b_41d4_a716_446655440000));
    assert_ne!(
        u,
        CypherValue::Str("550e8400-e29b-41d4-a716-446655440000".into())
    );
    assert_eq!(
        u.partial_cmp(&CypherValue::Uuid(0x550e8400_e29b_41d4_a716_446655440001)),
        None
    );
}

#[test]
fn row_missing_column_is_null() {
    let columns = vec!["a".to_string(), "missing".to_string()];
    let mut row = IndexMap::new();
    row.insert("a".to_string(), CypherValue::Int(1));
    let got = row_to_wire_json(&columns, &row);
    assert_eq!(got, serde_json::json!({"a": 1, "missing": null}));
}

#[test]
fn error_envelope_shape() {
    let env = error_envelope("boom");
    assert_eq!(
        env,
        serde_json::json!({
            "columns": [],
            "rows": [],
            "stats": {},
            "error": "boom"
        })
    );
}

/// The golden row's canonical ADR-0491 envelope — timing split included —
/// reproduced exactly through the one builder: the anti-drift pin for
/// every surface that renders the canonical shape.
#[test]
fn golden_row_envelope_round_trips_through_helpers() {
    let (columns, row, expected) = golden::golden_row();
    let (snap, _) = golden::stats_fixture();
    let rows = rows_for_result(&columns, std::slice::from_ref(&row));
    let column_types = golden::column_types(&row);
    let env = response_envelope(ResponseEnvelope {
        columns: &columns,
        column_types: &column_types,
        rows,
        stats: stats_to_wire_json(&snap),
        notifications: &[],
        timings: golden::FIXTURE_TIMING_STAMP,
        plan: None,
        row_cap: None,
    });
    assert_eq!(env, expected);
}

#[test]
fn rows_for_result_drops_empty_columns_rows() {
    // Write-only: no columns, one empty driving row -> empty rows array
    // (never `[{}]`).
    let empty_row = IndexMap::new();
    let rows = rows_for_result(&[], std::slice::from_ref(&empty_row));
    assert!(
        rows.is_empty(),
        "write-only rows must be empty, got {rows:?}"
    );

    // With columns, every row is encoded.
    let cols = vec!["a".to_string()];
    let mut r = IndexMap::new();
    r.insert("a".to_string(), CypherValue::Int(1));
    let rows = rows_for_result(&cols, std::slice::from_ref(&r));
    assert_eq!(rows, vec![serde_json::json!({"a": 1})]);
}

#[test]
fn write_only_envelope_content_is_pinned() {
    // The shared write-only fixture is built through the same helpers
    // the surfaces call (its own comment), so the pin here is the
    // write-only content itself, asserted against a hand-authored
    // literal: no columns and no column types, empty rows — never
    // `[{}]` — and the counters with zeros included.
    let expected = golden::envelope_write_only().3;
    assert_eq!(expected["columns"], serde_json::json!([]));
    assert_eq!(expected["columnTypes"], serde_json::json!([]));
    assert_eq!(expected["rows"], serde_json::json!([]));
    assert_eq!(
        expected["stats"],
        serde_json::json!({
            "nodes_created": 1,
            "nodes_deleted": 0,
            "relationships_created": 0,
            "relationships_deleted": 0,
            "properties_set": 0,
            "labels_added": 1,
            "labels_removed": 0,
            "indexes_added": 0,
            "indexes_removed": 0,
            "constraints_added": 0,
            "constraints_removed": 0
        })
    );
    // Both keys are documented as always present (ADR-0363 decision 9,
    // LABS-418): indexing a `Value` yields `Null` for a missing member,
    // so presence is asserted explicitly, not just the null value.
    let members = expected.as_object().expect("the envelope is an object");
    assert!(members.get("error").is_some_and(serde_json::Value::is_null));
    assert!(members.get("plan").is_some_and(serde_json::Value::is_null));
}

#[test]
fn non_finite_floats_encode_as_display_strings() {
    // ADR-0858 (updating ADR-0280): non-finite floats render as their
    // canonical `float_text` / `Display` spellings — `"NaN"`/`"Infinity"`/
    // `"-Infinity"` — so a non-finite float is never indistinguishable from
    // a genuine `null` on the wire.
    assert_eq!(
        value_to_wire_json(&CypherValue::Float(f64::NAN)),
        Value::String("NaN".into())
    );
    assert_eq!(
        value_to_wire_json(&CypherValue::Float(f64::INFINITY)),
        Value::String("Infinity".into())
    );
    assert_eq!(
        value_to_wire_json(&CypherValue::Float(f64::NEG_INFINITY)),
        Value::String("-Infinity".into())
    );
}

#[test]
fn point_geographic_3d_has_height_and_marker() {
    let p = CypherValue::Point(PointValue::wgs84_3d(1.0, 2.0, 3.0));
    assert_eq!(
        value_to_wire_json(&p),
        serde_json::json!({
            "srid": 4979,
            "crs": "wgs-84-3d",
            "longitude": 1.0,
            "latitude": 2.0,
            "height": 3.0
        })
    );
}

#[test]
fn point_cartesian_3d_has_z_and_marker() {
    let p = CypherValue::Point(PointValue::cartesian_3d(1.0, 2.0, 3.0));
    assert_eq!(
        value_to_wire_json(&p),
        serde_json::json!({
            "srid": 9157,
            "crs": "cartesian-3d",
            "x": 1.0,
            "y": 2.0,
            "z": 3.0
        })
    );
}

/// The typed warnings vocabulary (typed node warnings, LABS-461: one
/// warning type): every variant carries its wire name and message text,
/// and the parse rejects a name or payload shape outside the vocabulary
/// the wire accessor fails loudly on.
#[test]
fn plan_warning_covers_the_typed_vocabulary() {
    use super::plan_warning::{
        WARNING_ALL_NODES_SCAN, WARNING_CARTESIAN_PRODUCT, WARNING_ESTIMATION_MISS,
    };
    use super::PlanWarning;
    assert_eq!(PlanWarning::EstimationMiss.name(), WARNING_ESTIMATION_MISS);
    assert_eq!(
        PlanWarning::EstimationMiss.message(),
        "estimated rows 10x or more above the actual rows"
    );
    assert_eq!(
        PlanWarning::CartesianProduct.name(),
        WARNING_CARTESIAN_PRODUCT
    );
    assert_eq!(
        PlanWarning::CartesianProduct.message(),
        "the MATCH patterns share no join anchor"
    );
    assert_eq!(PlanWarning::AllNodesScan.name(), WARNING_ALL_NODES_SCAN);
    assert_eq!(
        PlanWarning::AllNodesScan.message(),
        "the scan matches every node; add a label to narrow it"
    );
    // The parse: the vocabulary's names with the payload shape their
    // variant carries, and `None` on anything outside — a wire-contract
    // break the accessor keeps loud.
    assert_eq!(
        PlanWarning::from_wire_parts("EstimationMiss", None),
        Some(PlanWarning::EstimationMiss)
    );
    assert_eq!(
        PlanWarning::from_wire_parts("CartesianProduct", None),
        Some(PlanWarning::CartesianProduct)
    );
    assert_eq!(
        PlanWarning::from_wire_parts("AllNodesScan", None),
        Some(PlanWarning::AllNodesScan)
    );
    assert_eq!(
        PlanWarning::from_wire_parts("AllNodesScan", Some(":Person(name)")),
        None,
        "the label-less scan warning carries no index"
    );
    assert_eq!(
        PlanWarning::from_wire_parts("NotAWarning", None),
        None,
        "outside the vocabulary"
    );
    assert_eq!(
        PlanWarning::from_wire_parts("CartesianProduct", Some(":Person(name)")),
        None,
        "a payload on a payload-less variant"
    );
}
