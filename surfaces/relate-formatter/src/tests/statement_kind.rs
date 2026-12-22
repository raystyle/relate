//! End-to-end `StatementKind` tests against a real `:memory:` database.

use super::*;

#[test]
fn statement_kind_end_to_end_plain_explain_and_profile() {
    let mut conn = conn();
    conn.query("CREATE (:Item {v: 1}), (:Item {v: 2})").unwrap();

    let plain_res = conn
        .query("MATCH (n:Item) RETURN n.v AS v ORDER BY v")
        .unwrap();
    let plain_kind = StatementKind::of(&plain_res).unwrap();
    assert!(!plain_kind.has_plan());
    assert!(matches!(
        plain_kind,
        StatementKind::Plain {
            row_cap: None,
            notifications: []
        }
    ));
    let plain_rows: Vec<IndexMap<String, CypherValue>> = plain_res
        .rows
        .iter()
        .take(1)
        .map(|vals| {
            plain_res
                .header
                .columns
                .iter()
                .zip(vals.iter())
                .map(|(c, v)| (c.clone(), relate::value_to_cypher(v)))
                .collect()
        })
        .collect();
    let cap = RowCap {
        total: 2,
        by: RowCapBy::Rows,
    };
    let plain_meta = StatementMeta {
        column_types: &plain_res.header.column_types,
        kind: StatementKind::Plain {
            row_cap: Some(cap),
            notifications: plain_res.notifications(),
        },
        timings: None,
        outcome: Default::default(),
    };
    assert_eq!(plain_meta.row_cap(), Some(cap));
    let mut out = Vec::new();
    Formatter::new(Mode::Envelope)
        .format(&mut out, &plain_res.header.columns, &plain_rows, plain_meta)
        .unwrap();
    let env: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(env["truncated"], true);
    assert_eq!(env["rowCap"]["kept"], 1);
    assert_eq!(env["rowCap"]["total"], 2);
    assert!(env.get("plan").is_none());

    let explain_res = conn
        .query("EXPLAIN MATCH (n:MissingLabel) RETURN n")
        .unwrap();
    let explain_kind = StatementKind::of(&explain_res).unwrap();
    assert!(explain_kind.has_plan());
    assert!(matches!(explain_kind, StatementKind::Explain(_)));
    let explain_meta = StatementMeta {
        column_types: &explain_res.header.column_types,
        kind: explain_kind,
        timings: None,
        outcome: Default::default(),
    };
    assert_eq!(explain_meta.row_cap(), None);
    assert!(!explain_meta.notifications().is_empty());
    out.clear();
    Formatter::new(Mode::Json)
        .format(&mut out, &explain_res.header.columns, &[], explain_meta)
        .unwrap();
    let explain_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert!(explain_json.get("plan").is_some());
    assert!(explain_json.get("data").is_none());
    assert!(explain_json.get("rowCap").is_none());

    let err = Formatter::new(Mode::Speedscope)
        .format(
            &mut out,
            &explain_res.header.columns,
            &[],
            StatementMeta {
                column_types: &explain_res.header.column_types,
                kind: StatementKind::of(&explain_res).unwrap(),
                timings: None,
                outcome: Default::default(),
            },
        )
        .expect_err("EXPLAIN cannot render speedscope");
    assert!(err.to_string().contains("no PROFILE metrics"));

    let profile_res = conn
        .query("PROFILE MATCH (n:Item) RETURN n.v AS v ORDER BY v")
        .unwrap();
    let StatementKind::Profile { plan, .. } = StatementKind::of(&profile_res).unwrap() else {
        panic!("PROFILE must classify as StatementKind::Profile");
    };
    let profile_meta = StatementMeta {
        column_types: &profile_res.header.column_types,
        kind: StatementKind::Profile {
            plan,
            row_cap: Some(cap),
        },
        timings: None,
        outcome: Default::default(),
    };
    assert_eq!(profile_meta.row_cap(), Some(cap));
    out.clear();
    Formatter::new(Mode::Json)
        .format(
            &mut out,
            &profile_res.header.columns,
            &plain_rows,
            profile_meta,
        )
        .unwrap();
    let profile_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(profile_json["data"].as_array().unwrap().len(), 1);
    assert!(profile_json.get("plan").is_some());
    assert_eq!(profile_json["rowCap"]["kept"], 1);
    assert_eq!(profile_json["rowCap"]["total"], 2);

    out.clear();
    Formatter::new(Mode::Speedscope)
        .format(
            &mut out,
            &profile_res.header.columns,
            &plain_rows,
            StatementMeta {
                column_types: &profile_res.header.column_types,
                kind: StatementKind::of(&profile_res).unwrap(),
                timings: None,
                outcome: Default::default(),
            },
        )
        .unwrap();
    let speedscope: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(speedscope["profiles"][0]["type"], "evented");
}
