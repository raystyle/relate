//! `COMBINE` plan visibility (ADR-0897 §9): EXPLAIN marks each vector
//! source that can engage the filter-first pre-filter with its own
//! `(filter-first: eligible)` token inside the COMBINE's details, and
//! PROFILE reports one record per source — its ordinal path, kind, index,
//! candidates fetched and the scan facts of its kind (the vector serving
//! path, or the fulltext work facts) — beside the fused stage's set size
//! and workspace charge. The counters read facts the scans already
//! produce: no row, order, score or error changes with PROFILE on.
//!
//! The fixture is built so each source's kind is distinguishable in the
//! record: the vector sources fetch 3 candidates, the fulltext source
//! matches exactly 5 documents, so a swapped attribution reads wrong
//! counts and fails.

use relate::{CombineSourceRecord, CombineSourceScan, PreviewFeature, Value};
use relate_model::wire::{
    plan_keys, plan_node_wire, CombineSourceKind, PlanCombineSourceScan, PlanFulltextScanWire,
    PlanVectorScanWire,
};

use crate::common;

const LABEL: &str = "CombObsCompDoc";

/// 20 documents. `idx_exact` is a `NONE`-quantized index over `emb` (the
/// exact sweep, filter-first eligible through `WITH [n.id, n.grp]`),
/// `idx_comp` a `BINARY` one over `emb2` (the companion serves it: the
/// label is on the companion allow-list), and `ft` a fulltext index over
/// `body`. Five documents say `alpha`, two `gamma`, the rest `delta`.
fn store() -> relate::Connection {
    common::companion::enable();
    let mut c = common::fixtures::gated_connection(&[PreviewFeature::HybridSearch]);
    c.query(&format!(
        "CREATE VECTOR INDEX idx_exact FOR (n:{LABEL}) ON (n.emb) WITH [n.id, n.grp] \
         OPTIONS {{indexConfig: {{`vector.dimensions`: 4, \
         `vector.similarity_function`: 'cosine', `vector.quantization.type`: 'none'}}}}"
    ))
    .unwrap();
    c.query(&format!(
        "CREATE VECTOR INDEX idx_comp FOR (n:{LABEL}) ON (n.emb2) \
         OPTIONS {{indexConfig: {{`vector.dimensions`: 4, \
         `vector.similarity_function`: 'cosine'}}}}"
    ))
    .unwrap();
    c.query(&format!(
        "CREATE FULLTEXT INDEX ft FOR (n:{LABEL}) ON EACH [n.body]"
    ))
    .unwrap();
    c.query(&format!(
        "UNWIND range(0, 19) AS i CREATE (:{LABEL} {{id: i, grp: i % 2, \
         body: CASE WHEN i % 4 = 0 THEN 'alpha' WHEN i IN [1, 5] THEN 'gamma' \
                    ELSE 'delta' END, \
         emb: vector([toFloat(i % 5) / 4.0, 0.5, toFloat(i % 3) / 2.0, 0.25], 4, FLOAT32), \
         emb2: vector([toFloat(i % 5) / 4.0, 0.5, toFloat(i % 3) / 2.0, 0.25], 4, FLOAT32)}})"
    ))
    .unwrap();
    c.query("CALL db.awaitIndexes()").unwrap();
    c
}

fn params() -> std::collections::BTreeMap<String, Value> {
    common::values::params(&[
        ("q", common::values::floats(&[1.0, 0.5, 0.0, 0.25])),
        ("g", Value::Int(7)),
    ])
}

const V_EXACT: &str = "VECTOR INDEX idx_exact FOR $q LIMIT 3";
const V_FILTERED: &str = "VECTOR INDEX idx_exact FOR $q WHERE n.id = 7 LIMIT 3";
const V_FILTERED_PARAM: &str = "VECTOR INDEX idx_exact FOR $q WHERE n.id = $g LIMIT 3";
const V_COMPANION: &str = "VECTOR INDEX idx_comp FOR $q LIMIT 3";
const FT: &str = "FULLTEXT INDEX ft FOR 'alpha' LIMIT 8";

/// One COMBINE statement over the sources, in the order given.
fn statement(mode: &str, sources: &str) -> String {
    format!(
        "{mode} MATCH (n) SEARCH n IN (COMBINE ({sources}) USING WRRF) \
         SCORE AS s RETURN n.id AS id, s ORDER BY s DESC, id"
    )
}

/// The COMBINE operator's details text.
fn details(result: &relate::QueryResult) -> &str {
    &common::plan::find_node_where(common::plan::plan(result), |n| {
        n.details.contains("SEARCH COMBINE")
    })
    .expect("the plan carries a COMBINE operator")
    .details
}

/// The record at `path`.
fn source<'a>(profile: &'a relate::CombineProfile, path: &[usize]) -> &'a CombineSourceRecord {
    profile
        .sources
        .iter()
        .find(|record| record.path == path)
        .unwrap_or_else(|| panic!("a record at {path:?}: {:?}", profile.sources))
}

/// The vector counters of a vector record; a fulltext or nested record has
/// none.
fn vector(record: &CombineSourceRecord) -> relate::VectorScanCounters {
    match record.scan {
        CombineSourceScan::Vector(scans) => scans,
        other => panic!("not a vector record: {other:?}"),
    }
}

/// The fulltext facts of a fulltext record.
fn fulltext(record: &CombineSourceRecord) -> relate::FulltextScanCounters {
    match record.scan {
        CombineSourceScan::Fulltext(scans) => scans,
        other => panic!("not a fulltext record: {other:?}"),
    }
}

/// EXPLAIN: the marker rides the filtered vector source alone. The
/// unfiltered vector source, the companion-eligible-but-unfiltered one and
/// the fulltext source carry none, in either source order, whichever way
/// the filter's right-hand side is spelled — and every spelling lands on
/// the one operator.
#[test]
fn explain_marks_the_eligible_vector_source_only() {
    let mut c = store();
    let marker = "(filter-first: eligible)";
    let mut operator: Option<String> = None;

    for (sources, want) in [
        (format!("{V_FILTERED}, {FT}"), "VECTOR INDEX idx_exact (filter-first: eligible), FULLTEXT INDEX ft)"),
        (format!("{FT}, {V_FILTERED}"), "FULLTEXT INDEX ft, VECTOR INDEX idx_exact (filter-first: eligible))"),
        (
            format!("{V_FILTERED_PARAM}, {FT}"),
            "VECTOR INDEX idx_exact (filter-first: eligible), FULLTEXT INDEX ft)",
        ),
        (
            format!("{V_EXACT}, {V_FILTERED}, {FT}"),
            "COMBINE (VECTOR INDEX idx_exact, VECTOR INDEX idx_exact (filter-first: eligible), FULLTEXT INDEX ft)",
        ),
    ] {
        let result = c
            .query_with_params(&statement("EXPLAIN", &sources), params())
            .unwrap();
        let text = details(&result);
        assert!(text.contains(want), "{sources}: {text}");
        assert_eq!(text.matches(marker).count(), 1, "{sources}: {text}");
        common::plan::assert_one_operator(&mut operator, common::plan::find_node_where(
            common::plan::plan(&result),
            |n| n.details.contains("SEARCH COMBINE"),
        ).unwrap());
    }

    // No filter anywhere: no marker.
    for sources in [
        format!("{V_EXACT}, {FT}"),
        format!("{V_COMPANION}, {FT}"),
        format!("{FT}, {V_EXACT}"),
    ] {
        let result = c
            .query_with_params(&statement("EXPLAIN", &sources), params())
            .unwrap();
        assert!(!details(&result).contains(marker), "{sources}");
    }
}

/// A nested COMBINE's leaves are marked the same way: the marker follows
/// the leaf wherever it nests, and the enclosing clause carries no marker
/// of its own.
#[test]
fn explain_marks_a_nested_combine_leaf() {
    let mut c = store();
    let sources = format!("{FT}, COMBINE ({V_FILTERED}, {V_COMPANION}) USING WRRF WEIGHT 2");
    let result = c
        .query_with_params(&statement("EXPLAIN", &sources), params())
        .unwrap();
    let text = details(&result);
    assert!(
        text.contains(
            "SEARCH COMBINE (FULLTEXT INDEX ft, VECTOR INDEX idx_exact (filter-first: eligible), \
             VECTOR INDEX idx_comp)"
        ),
        "{text}"
    );
    assert!(!text.contains(", filter-first: eligible"), "{text}");
}

/// A plain single-source SEARCH keeps ADR-0894's clause-level marker: the
/// per-source token is the COMBINE's spelling only.
#[test]
fn a_plain_search_keeps_the_clause_level_marker() {
    let mut c = store();
    let result = c
        .query_with_params(
            "EXPLAIN MATCH (n) SEARCH n IN (VECTOR INDEX idx_exact FOR $q \
             WHERE n.id = 7 LIMIT 3) SCORE AS s RETURN n.id",
            params(),
        )
        .unwrap();
    let node = common::plan::find_node_where(common::plan::plan(&result), |n| {
        n.details.contains(", SEARCH VECTOR INDEX idx_exact")
    })
    .unwrap();
    assert!(
        node.details
            .contains("SEARCH VECTOR INDEX idx_exact, filter-first: eligible"),
        "{}",
        node.details
    );
}

/// PROFILE, unfiltered vector + fulltext: two records, each carrying its
/// own kind's facts. The vector source fetched 3 candidates and ran one
/// exact sweep; the fulltext source matched exactly the 5 `alpha`
/// documents, read their postings and resolved one corpus. A swapped
/// attribution would put the 3 on the fulltext record or the 5 on the
/// vector one.
#[test]
fn profile_attributes_each_source_to_its_own_kind() {
    let mut c = store();
    let result = c
        .query_with_params(&statement("PROFILE", &format!("{V_EXACT}, {FT}")), params())
        .unwrap();
    let profile = common::plan::combine_profile(&result);
    assert_eq!(profile.sources.len(), 2, "{:?}", profile.sources);

    let vector = source(profile, &[0]);
    assert_eq!(vector.scan.kind(), CombineSourceKind::Vector);
    assert_eq!(vector.index.as_deref(), Some("idx_exact"));
    assert_eq!(vector.candidates, 3);
    assert_eq!(
        vector.scan,
        CombineSourceScan::Vector(relate::VectorScanCounters {
            value_scan: 1,
            ..Default::default()
        })
    );

    let fulltext = source(profile, &[1]);
    assert_eq!(fulltext.scan.kind(), CombineSourceKind::Fulltext);
    assert_eq!(fulltext.index.as_deref(), Some("ft"));
    assert_eq!(fulltext.candidates, 5);
    let facts = self::fulltext(fulltext);
    assert_eq!(facts.docs_scored, 5);
    assert!(facts.postings_read >= 5, "{facts:?}");
    assert_eq!(
        facts.corpus_warm + facts.corpus_builds(),
        1,
        "one corpus resolve"
    );

    // The fused stage: 3 vector ids and 5 alpha ids, the union of the two.
    assert!(
        (5..=8).contains(&profile.fused_entries),
        "fused {}",
        profile.fused_entries
    );
    assert!(profile.fused_bytes > 0, "the fused map's charge is visible");
}

/// Source order is the record order: reversing the sources swaps the
/// paths, never the kinds' counters.
#[test]
fn profile_follows_the_source_order() {
    let mut c = store();
    let result = c
        .query_with_params(&statement("PROFILE", &format!("{FT}, {V_EXACT}")), params())
        .unwrap();
    let profile = common::plan::combine_profile(&result);
    let fulltext = source(profile, &[0]);
    assert_eq!(fulltext.scan.kind(), CombineSourceKind::Fulltext);
    assert_eq!(fulltext.candidates, 5);
    assert_eq!(self::fulltext(fulltext).docs_scored, 5);
    let vector_source = source(profile, &[1]);
    assert_eq!(vector_source.scan.kind(), CombineSourceKind::Vector);
    assert_eq!(vector_source.candidates, 3);
    assert_eq!(self::vector(vector_source).value_scan, 1);
}

/// The vector path that served each source: the exact sweep for the
/// `NONE` index, the companion for the `BINARY` one — two vector sources
/// in one COMBINE are told apart by their records, which the clause-level
/// `VectorScan*` total (the sum) cannot do.
#[test]
fn profile_names_the_serving_path_per_vector_source() {
    let mut c = store();
    let result = c
        .query_with_params(
            &statement("PROFILE", &format!("{V_EXACT}, {V_COMPANION}, {FT}")),
            params(),
        )
        .unwrap();
    let profile = common::plan::combine_profile(&result);
    assert_eq!(
        vector(source(profile, &[0])),
        relate::VectorScanCounters {
            value_scan: 1,
            ..Default::default()
        }
    );
    assert_eq!(
        vector(source(profile, &[1])),
        relate::VectorScanCounters {
            companion: 1,
            ..Default::default()
        }
    );
    // The node-level group is the sum of the two vector sources.
    assert_eq!(
        common::plan::vector_scans(&result),
        relate::VectorScanCounters {
            value_scan: 1,
            companion: 1,
            ..Default::default()
        }
    );
}

/// A filtered vector source reports its filter-first engagement on its
/// own record, the unfiltered one beside it reports none — literal and
/// `$param` spellings alike.
#[test]
fn profile_counts_filter_first_on_the_filtered_source_only() {
    let mut c = store();
    for filtered in [V_FILTERED, V_FILTERED_PARAM] {
        let result = c
            .query_with_params(
                &statement("PROFILE", &format!("{V_EXACT}, {filtered}, {FT}")),
                params(),
            )
            .unwrap();
        let profile = common::plan::combine_profile(&result);
        assert_eq!(vector(source(profile, &[0])).filter_first, 0, "{filtered}");
        let engaged = source(profile, &[1]);
        assert_eq!(vector(engaged).value_scan, 1, "{filtered}");
        assert_eq!(vector(engaged).filter_first, 1, "{filtered}");
        assert_eq!(engaged.candidates, 1, "one document has id 7");
    }
}

/// Nested COMBINE sources attribute under their enclosing source's
/// ordinal: the inner records read `1.0`, `1.1`, the nested combine's own
/// record `1` carries its fused list's length and no scan counters.
#[test]
fn profile_attributes_nested_sources_by_path() {
    let mut c = store();
    let sources = format!("{V_EXACT}, COMBINE ({FT}, {V_COMPANION}) USING WRRF");
    let result = c
        .query_with_params(&statement("PROFILE", &sources), params())
        .unwrap();
    let profile = common::plan::combine_profile(&result);
    assert_eq!(profile.sources.len(), 4, "{:?}", profile.sources);
    assert_eq!(source(profile, &[0]).scan.kind(), CombineSourceKind::Vector);
    let nested = source(profile, &[1]);
    assert_eq!(nested.scan, CombineSourceScan::Combine);
    assert_eq!(nested.index, None);
    assert!(nested.candidates >= 5, "{nested:?}");
    let inner_fulltext = source(profile, &[1, 0]);
    assert_eq!(inner_fulltext.scan.kind(), CombineSourceKind::Fulltext);
    assert_eq!(fulltext(inner_fulltext).docs_scored, 5);
    let inner_vector = source(profile, &[1, 1]);
    assert_eq!(inner_vector.scan.kind(), CombineSourceKind::Vector);
    assert_eq!(vector(inner_vector).companion, 1);
}

/// A COMBINE reached once per input row reports one record per source,
/// not one per row: the candidates and scan counters are the sum over the
/// three rows, the fused set sums likewise.
#[test]
fn profile_sums_each_source_over_the_input_rows() {
    let mut c = store();
    let sources = format!("{V_EXACT}, {FT}");
    let single = c
        .query_with_params(&statement("PROFILE", &sources), params())
        .unwrap();
    let single = common::plan::combine_profile(&single).clone();
    let result = c
        .query_with_params(
            &format!(
                "PROFILE UNWIND [1, 2, 3] AS k MATCH (n) SEARCH n IN \
                 (COMBINE ({sources}) USING WRRF) SCORE AS s RETURN k, n.id AS id, s"
            ),
            params(),
        )
        .unwrap();
    let profile = common::plan::combine_profile(&result);
    assert_eq!(profile.sources.len(), 2, "{:?}", profile.sources);
    assert_eq!(source(profile, &[0]).candidates, 3 * 3);
    assert_eq!(vector(source(profile, &[0])).value_scan, 3);
    assert_eq!(source(profile, &[1]).candidates, 3 * 5);
    assert_eq!(fulltext(source(profile, &[1])).docs_scored, 3 * 5);
    assert_eq!(profile.fused_entries, 3 * single.fused_entries);
}

/// The records change nothing the statement answers: rows, order and
/// scores (bit for bit) are identical with and without PROFILE, for the
/// plain, filtered and nested shapes.
#[test]
fn profile_does_not_change_the_answer() {
    let mut c = store();
    for sources in [
        format!("{V_EXACT}, {FT}"),
        format!("{V_FILTERED}, {FT}"),
        format!("{FT}, {V_COMPANION}, {V_FILTERED_PARAM}"),
        format!("{V_EXACT}, COMBINE ({FT}, {V_COMPANION}) USING WRRF WEIGHT 2"),
    ] {
        let plain = c
            .query_with_params(&statement("", &sources), params())
            .unwrap();
        let profiled = c
            .query_with_params(&statement("PROFILE", &sources), params())
            .unwrap();
        assert!(!plain.rows.is_empty(), "{sources}");
        assert_eq!(plain.rows, profiled.rows, "{sources}");
    }
}

/// The wire: the node's args carry the fused pair and the `CombineSources`
/// list, and the typed decoder reads the same records back — the
/// producer's and the decoder's key schemes are one table.
#[test]
fn the_wire_carries_the_records_and_the_decoder_reads_them() {
    let mut c = store();
    let result = c
        .query_with_params(
            &statement("PROFILE", &format!("{V_FILTERED}, {FT}")),
            params(),
        )
        .unwrap();
    let node = common::plan::combining_node(&result);
    let Some(Value::List(entries)) = common::plan::wire_arg(node, plan_keys::COMBINE_SOURCES)
    else {
        panic!("the node carries a CombineSources list");
    };
    assert_eq!(entries.len(), 2);
    let Value::Map(first) = &entries[0] else {
        panic!("an entry is a map");
    };
    assert_eq!(
        first.get(plan_keys::COMBINE_SOURCE_PATH),
        Some(&Value::String("0".into()))
    );
    assert_eq!(
        first.get(plan_keys::COMBINE_SOURCE_KIND),
        Some(&Value::String("vector".into()))
    );
    assert_eq!(
        first.get(plan_keys::VECTOR_SCAN_FILTER_FIRST),
        Some(&Value::Int(1))
    );

    // The typed decode, through the producer's own value form.
    let wire_value = relate_core::value_to_cypher(&node.to_value());
    let wire = plan_node_wire(&wire_value);
    let decoded = &wire.metrics().expect("a PROFILE node").combine;
    assert_eq!(decoded.sources.len(), 2);
    assert_eq!(decoded.sources[0].source, "0");
    assert_eq!(decoded.sources[0].scan.index(), Some("idx_exact"));
    assert_eq!(decoded.sources[0].candidates, 1);
    assert_eq!(
        decoded.sources[0].scan,
        PlanCombineSourceScan::Vector {
            index: "idx_exact".to_string(),
            scan: PlanVectorScanWire {
                value_scan: 1,
                companion: 0,
                filter_first: 1,
            },
        }
    );
    let PlanCombineSourceScan::Fulltext {
        scan: PlanFulltextScanWire { docs_scored, .. },
        ..
    } = decoded.sources[1].scan
    else {
        panic!("the second source is the fulltext one");
    };
    assert_eq!(docs_scored, 5);

    // The relate.plan/v1 document.
    let doc = common::plan::plan_wire_combine(&result);
    assert_eq!(doc["sources"][0]["kind"], "vector");
    assert_eq!(doc["sources"][0]["source"], "0");
    assert_eq!(doc["sources"][0]["vector_scan"]["filter_first"], 1);
    assert_eq!(doc["sources"][1]["kind"], "fulltext");
    assert_eq!(doc["sources"][1]["fulltext_scan"]["docs_scored"], 5);
    assert!(doc["sources"][1].get("vector_scan").is_none());
    assert_eq!(doc["fused_entries"], decoded.fused_entries);
}

/// A plain fulltext SEARCH reports the production counters too: the work
/// pin the differential suite reads in-crate is a PROFILE fact.
#[test]
fn a_plain_fulltext_search_reports_its_work_facts() {
    let mut c = store();
    let result = c
        .query(&format!(
            "PROFILE MATCH (n) SEARCH n IN ({FT}) SCORE AS s RETURN n.id AS id"
        ))
        .unwrap();
    let scans: Vec<_> = common::plan::find_nodes_where(common::plan::plan(&result), |node| {
        common::plan::metrics(node).is_some_and(|m| m.fulltext_scan.ran())
    })
    .into_iter()
    .filter_map(common::plan::metrics)
    .map(|m| m.fulltext_scan)
    .collect();
    assert_eq!(scans.len(), 1);
    assert_eq!(scans[0].docs_scored, 5);
    assert_eq!(scans[0].corpus_warm + scans[0].corpus_builds(), 1);
    let combine = common::plan::find_node_where(common::plan::plan(&result), |node| {
        common::plan::metrics(node).is_some_and(|m| m.combine.ran())
    });
    assert!(combine.is_none(), "a plain SEARCH has no COMBINE record");
}
