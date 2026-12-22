//! The spec-version gate and the root clause (ADR-0364 §1, raised to
//! the published 1.1.0 URI by ADR-0487 §1, widened to the released
//! version set by ADR-0744 §1), plus the rejection of every pre-bump
//! shape whichever URI it carries — on the published engine since
//! ADR-0744 §4, whose schema and decode supply the refusal rows.

use relate_ontology::{parse_ontology_document, MAX_SUPPORTED_SPEC_VERSION, PINNED_SCHEMA_URI};

use crate::support::{assert_unsupported_spec_version, json_doc, json_doc_at, refused};

/// The retired draft's schema URI: a different dialect from the
/// `.../docs/ontology-graph-spec/...` line (ADR-0364 §1).
const OLD_DRAFT_URI: &str = "https://neo4j.com/ontology-graph-spec/1.0.0/schema.json";

/// The retired 1.0.0 main URI: the dialect ADR-0364 pinned and ADR-0487
/// raised the gate past — structurally close to 1.1.0 but not the same
/// (ADR-0487 §1).
const RETIRED_MAIN_URI: &str = "https://neo4j.com/docs/ontology-graph-spec/1.0.0/schema.json";

// ---------------------------------------------------------------------------
// Spec-version gate (ADR-0487 §1)
// ---------------------------------------------------------------------------

#[test]
fn the_gate_accepts_the_released_canonical_uris() {
    assert!(parse_ontology_document(json_doc("").as_bytes()).is_ok());

    // The retired 1.0.0 main URI is a released version's canonical URI:
    // the gate accepts it, and the library's decode migrates it — the
    // typed model is re-stamped to the latest, the same no-op migration
    // the database runs (one model, one latest dialect, ADR-0744 §2).
    let doc = parse_ontology_document(json_doc_at(RETIRED_MAIN_URI, "").as_bytes())
        .expect("an older released version's canonical URI is accepted");
    assert_eq!(doc.schema, PINNED_SCHEMA_URI);

    // The published spec library's tolerant spellings of a released
    // version's URI read the same: a missing `schema.json` and trailing
    // slashes are normalized away — every spelling composed from the
    // URI facts the sibling tests share.
    let older_base = RETIRED_MAIN_URI
        .strip_suffix("/schema.json")
        .expect("the retired main URI carries the file name");
    for tolerant in [
        // The file name dropped from the older released version's URI.
        older_base.to_owned(),
        // A trailing slash after the latest URI's file name.
        format!("{PINNED_SCHEMA_URI}/"),
        // Surrounding whitespace around the older URI.
        format!(" {RETIRED_MAIN_URI} "),
    ] {
        parse_ontology_document(json_doc_at(&tolerant, "").as_bytes())
            .unwrap_or_else(|e| panic!("'{tolerant}' is a released version's URI: {e}"));
    }
}

#[test]
fn the_gate_refuses_every_other_uri_spelling() {
    // A newer version fails, naming the pin as the highest supported
    // version, even when the document is otherwise structurally broken
    // (the gate runs before structural validation) — the header itself
    // is deliberately incomplete.
    let newer_uri = "https://neo4j.com/docs/ontology-graph-spec/9.9.9/schema.json";
    // The header is deliberately incomplete — no `id`, no `version` —
    // because the gate runs before structural validation: the refusal
    // fires on the URI alone.
    let incomplete = format!("{{\"schema\":\"{newer_uri}\"}}");
    let err = parse_ontology_document(incomplete.as_bytes()).unwrap_err();
    assert_unsupported_spec_version(&err, newer_uri);
    // The expected envelope is composed from the same exported pins the
    // message itself reads — `spec_version_support()`'s facts, the one
    // composition (ADR-0744 §1) — never re-typed.
    assert_eq!(
        err.to_string(),
        format!(
            "Unsupported ontology spec version: '{newer_uri}'. \
             This version of Relate supports up to Ontology Graph Spec \
             {MAX_SUPPORTED_SPEC_VERSION} ('{PINNED_SCHEMA_URI}')."
        )
    );

    // A released-version-ish but different URI fails too: the version
    // segment and the base are both checked, so a patch or prerelease
    // spelling of a released version — or the file name glued on
    // without its separator, a spelling derived from the pin here so it
    // can never name a stale version — is not one of the canonical
    // URIs (only surrounding whitespace, trailing slashes and a
    // *missing* file name are tolerant forms, ADR-0744 §1).
    let glued_latest = PINNED_SCHEMA_URI.replace("/schema.json", "schema.json");
    for uri in [
        "https://neo4j.com/docs/ontology-graph-spec/1.1.1/schema.json",
        "https://neo4j.com/docs/ontology-graph-spec/1.1.0-rc.1/schema.json",
        "https://neo4j.com/docs/ontology-graph-spec/1.2.1/schema.json",
        "https://neo4j.com/docs/ontology-graph-spec/2.0.1/schema.json",
        "https://example.com/docs/ontology-graph-spec/1.1.0/schema.json",
        glued_latest.as_str(),
    ] {
        let err = parse_ontology_document(json_doc_at(uri, "").as_bytes()).unwrap_err();
        assert_unsupported_spec_version(&err, uri);
    }
}

#[test]
fn old_pinned_uri_fails_at_the_gate() {
    // The pinned draft's URI is a different line from the canonical
    // `.../docs/ontology-graph-spec/...` base: the gate refuses it
    // before structure is looked at, even when the rest of the document
    // is spec-shaped.
    let err = parse_ontology_document(json_doc_at(OLD_DRAFT_URI, "").as_bytes()).unwrap_err();
    assert_unsupported_spec_version(&err, OLD_DRAFT_URI);
}

#[test]
fn non_string_schema_is_a_type_error_not_a_gate_error() {
    let text = refused("{\"schema\":1,\"id\":\"x\",\"version\":\"1\"}");
    assert!(
        text.contains("at /schema: 1 is not of type \"string\""),
        "{text}"
    );
}

// ---------------------------------------------------------------------------
// Root clause
// ---------------------------------------------------------------------------

#[test]
fn root_clause_fixtures() {
    // The minimal document: the three required fields, nothing else.
    let doc = parse_ontology_document(json_doc("").as_bytes()).expect("minimal root validates");
    assert!(doc.nodes.is_empty());
    assert!(doc.relationships.is_empty());

    // Optional metadata, in both syntaxes.
    let doc = parse_ontology_document(json_doc(",\"name\":\"N\",\"description\":\"D\"").as_bytes())
        .unwrap();
    assert_eq!(doc.name, "N");
    assert_eq!(doc.description, "D");

    // `name` is a plain string, not nullable in main.
    let text = refused(&json_doc(",\"name\":null"));
    assert!(
        text.contains("at /name: null is not of type \"string\""),
        "{text}"
    );

    // The root is closed: `$schema`/`$id` document members are rejected.
    for member in ["\"$schema\":\"x\"", "\"$id\":\"x\""] {
        let text = refused(&json_doc(&format!(",{member}")));
        assert!(
            text.contains(&format!(
                "Additional properties are not allowed ('{}' was unexpected)",
                member.split(':').next().unwrap().trim_matches('"')
            )),
            "{member}: {text}"
        );
    }

    // `nodes`/`relationships` are maps.
    for field in ["nodes", "relationships"] {
        let text = refused(&json_doc(&format!(",\"{field}\":[]")));
        assert!(
            text.contains(&format!("at /{field}: [] is not of type \"object\"")),
            "{field}: {text}"
        );
    }
}

#[test]
fn missing_top_level_required_fields_fail() {
    // Each of schema / id / version absent — the library's required
    // message names the member.
    let no_schema = "{\"id\":\"test\",\"version\":\"1\"}";
    let text = refused(no_schema);
    assert!(text.contains("\"schema\" is a required property"), "{text}");

    let no_id = json_doc("").replace("\"id\":\"test\",", "");
    let text = refused(&no_id);
    assert!(text.contains("\"id\" is a required property"), "{text}");

    let no_version = json_doc("").replace(",\"version\":\"1\"", "");
    let text = refused(&no_version);
    assert!(
        text.contains("\"version\" is a required property"),
        "{text}"
    );
}

#[test]
fn version_is_a_string_carried_verbatim() {
    // Any string is accepted and carried unchanged; there is no numeric
    // comparison anywhere (ADR-0364 §2/§5.1).
    let doc = parse_ontology_document(
        format!("{{\"schema\":\"{PINNED_SCHEMA_URI}\",\"id\":\"x\",\"version\":\"2026.10\"}}")
            .as_bytes(),
    )
    .expect("any string version validates");
    assert_eq!(doc.version, "2026.10");

    // The pinned draft's integer version is the first old-shape member a
    // main-URI document hits — the library's schema message.
    for integer in ["1", "-1"] {
        let text = refused(&format!(
            "{{\"schema\":\"{PINNED_SCHEMA_URI}\",\"id\":\"x\",\"version\":{integer}}}"
        ));
        assert!(
            text.contains(&format!("at /version: {integer} is not of type \"string\"")),
            "{integer}: {text}"
        );
    }
}

// ---------------------------------------------------------------------------
// The old pinned shape is rejected by the raised gate and the closed shapes
// (ADR-0364 §1)
// ---------------------------------------------------------------------------

/// One rejection case of the table below: the needle the failure's text
/// must carry, and the builder that wraps a URI in the case's document.
type RejectionCase = (&'static str, fn(&str) -> String);

#[test]
fn old_pinned_shape_is_rejected_whichever_uri_it_carries() {
    // An accepted older version's URI changes nothing about the shapes:
    // the validation checks the latest published schema, so a 1.0.0-URI
    // document carrying a 1.0.0-only member fails on that member — the
    // read-range gate accepts the version, never the retired shapes.
    // The first three are draft spellings (ADR-0364 §1); the last three
    // are 1.0.0-main members 1.1.0 dropped or renamed (ADR-0487 §1/§2).
    // Every case runs under both the latest and the retired URI, built
    // by one header builder each — the integer-`version` case's header
    // itself differs, so its builder is bespoke.
    let cases: &[RejectionCase] = &[
        ("/version", |uri: &str| {
            format!("{{\"schema\":\"{uri}\",\"id\":\"test\",\"version\":1}}")
        }),
        ("'mustExist' was unexpected", |uri| {
            json_doc_at(
                uri,
                ",\"nodes\":{\"N\":{\"label\":\"N\",\"properties\":{\"p\":{\"mustExist\":true}}}}",
            )
        }),
        ("at /nodes/N/constraints: [{\"constraint_type\":\"key\",\"properties\":[\"p\"]}] is not of type \"object\"", |uri| {
            json_doc_at(
                uri,
                ",\"nodes\":{\"N\":{\"label\":\"N\",\"constraints\":[{\"constraint_type\":\"key\",\"properties\":[\"p\"]}]}}",
            )
        }),
        ("'name' was unexpected", |uri| {
            json_doc_at(uri, ",\"nodes\":{\"N\":{\"label\":\"N\",\"name\":\"N\"}}")
        }),
        ("'label' was unexpected", |uri| {
            json_doc_at(
                uri,
                ",\"nodes\":{\"N\":{\"label\":\"N\",\"constraints\":{\"c\":{\"type\":\"KEY\",\"properties\":[\"p\"],\"label\":\"N\"}}}}",
            )
        }),
        ("'tables' was unexpected", |uri| {
            json_doc_at(
                uri,
                ",\"extensions\":{\"tables\":{\"t\":{\"source\":\"csv\"}}}",
            )
        }),
    ];
    for (needle, build) in cases {
        for uri in [PINNED_SCHEMA_URI, RETIRED_MAIN_URI] {
            let doc = build(uri);
            let text = refused(&doc);
            assert!(
                text.contains(needle),
                "{doc}: expected {needle}, got {text}"
            );
        }
    }
}
