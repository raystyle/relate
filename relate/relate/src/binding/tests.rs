use super::*;
use crate::Database;

#[test]
fn binding_wire_adapter_preserves_rows_and_stats_shape() {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    let result = c.query("CREATE (:N {v: 1}) RETURN 7 AS n").unwrap();
    let wire = query_result_to_wire(&result).unwrap();
    assert_eq!(wire["columns"], serde_json::json!(["n"]));
    assert_eq!(wire["rows"][0]["n"], 7);
    assert_eq!(wire["stats"]["nodes_created"], 1);
    assert_eq!(wire["stats"]["indexes_added"], 0);
    assert_eq!(wire["stats"]["constraints_removed"], 0);
}

/// The row helper is the envelope's `rows` member and the historical
/// positional → named → wire chain, byte for byte, over the value shapes a
/// row carries (scalars, null, list, map, node, an empty result).
#[test]
fn wire_rows_helper_is_the_envelope_rows_and_the_historical_chain() {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    for cypher in [
        "UNWIND range(1, 5) AS i RETURN i AS n, toString(i) AS s, null AS z, [i, {k: i}] AS l",
        "CREATE (a:N {v: 1, w: 'x'}) RETURN a, 1.5 AS f, true AS b",
        "UNWIND [] AS i RETURN i AS n",
    ] {
        let result = c.query(cypher).unwrap();
        let rows = query_result_wire_rows(&result);
        let historical = relate_model::wire::rows_for_result(
            &result.header.columns,
            &query_result_to_cypher_rows(&result),
        );
        assert_eq!(
            serde_json::to_string(&rows).unwrap(),
            serde_json::to_string(&historical).unwrap(),
            "{cypher}"
        );
        let envelope = query_result_to_wire(&result).unwrap();
        assert_eq!(
            serde_json::to_string(&envelope["rows"]).unwrap(),
            serde_json::to_string(&rows).unwrap(),
            "{cypher}"
        );
    }
}

/// The counters are invariantly non-negative, so the i64 → u64 boundary
/// states that instead of clamping: a counter that ever went negative is
/// a contract break and fails loudly here rather than reporting a
/// silent 0.
#[test]
#[should_panic(expected = "update counters are non-negative")]
fn wire_stats_reject_a_negative_counter() {
    let stats = QueryStats {
        nodes_created: -1,
        ..QueryStats::default()
    };
    query_stats_to_wire(&stats);
}

/// ADR-0309: the wire snapshot reports the engine's schema DDL counters
/// (an `IF [NOT] EXISTS` no-op counts 0, a constraint's backing index is
/// not an index) and Neo4j's update counters: labels per node, one
/// property write per write (a removal or an overwrite counts once), and
/// nothing for what a delete takes with it.
#[test]
fn wire_stats_are_neo4j_update_counters_and_schema_ddl() {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    let wire = |c: &mut crate::Connection, q: &str| {
        query_stats_to_wire(&c.query(q).unwrap_or_else(|e| panic!("{q}: {e}")).stats)
    };
    assert_eq!(
        wire(&mut c, "CREATE INDEX i FOR (n:N) ON (n.p)").indexes_added,
        1
    );
    assert_eq!(
        wire(&mut c, "CREATE INDEX i IF NOT EXISTS FOR (n:N) ON (n.p)").indexes_added,
        0
    );
    assert_eq!(wire(&mut c, "DROP INDEX i").indexes_removed, 1);
    assert_eq!(wire(&mut c, "DROP INDEX i IF EXISTS").indexes_removed, 0);
    let unique = wire(
        &mut c,
        "CREATE CONSTRAINT u FOR (n:N) REQUIRE n.k IS UNIQUE",
    );
    assert_eq!((unique.constraints_added, unique.indexes_added), (1, 0));
    let dropped = wire(&mut c, "DROP CONSTRAINT u");
    assert_eq!(
        (dropped.constraints_removed, dropped.indexes_removed),
        (1, 0)
    );
    let create = wire(&mut c, "CREATE (:A {a: 1, b: 2})-[:R {w: 1}]->(:A)");
    assert_eq!((create.labels_added, create.properties_set), (2, 3));
    let set = wire(
        &mut c,
        "MATCH (n:A) WHERE n.a = 1 SET n:X, n.a = 2, n.c = 3 REMOVE n.b",
    );
    assert_eq!((set.labels_added, set.properties_set), (1, 3));
    assert_eq!(wire(&mut c, "MATCH (n:X) REMOVE n:X").labels_removed, 1);
    let delete = wire(&mut c, "MATCH (n:A) DETACH DELETE n");
    assert_eq!((delete.nodes_deleted, delete.relationships_deleted), (2, 1));
    assert_eq!((delete.labels_removed, delete.properties_set), (0, 0));
}

#[test]
fn binding_error_metadata_maps_dbapi_classes() {
    assert_eq!(
        binding_error_metadata(&Error::syntax("bad query")),
        ("SyntaxError", "SyntaxError")
    );
    assert_eq!(
        binding_error_metadata(&Error::parameter_missing("x")),
        ("ParameterMissing", "ParameterMissing")
    );
    // ADR-0565: an unregistered procedure is the `ProcedureError` class
    // live reports; the fine kind names the missing procedure.
    assert_eq!(
        binding_error_metadata(&Error::procedure_not_found("dbms.noSuchProc")),
        ("ProcedureNotFound", "ProcedureError")
    );
    // A registered call failing its own signature at runtime carries
    // live's `ProcedureCallFailed` kind under the same class (probed
    // 2026-11-20 on 2026.10.1).
    assert_eq!(
        binding_error_metadata(&Error::procedure_call(
            "Invalid call signature for Between: Provided input was \
             [String(\"abc\"), String(\"def\")]"
        )),
        ("ProcedureCallFailed", "ProcedureError")
    );
    assert_eq!(
        binding_error_metadata(&Error::execution("ConstraintVerificationFailed: duplicate")),
        (
            "ConstraintVerificationFailed",
            "ConstraintVerificationFailed"
        )
    );
    // ADR-0489: the typed argument class is Neo4j's `ArgumentError`,
    // not the `SemanticError` its Display prefix would suggest.
    assert_eq!(
        binding_error_metadata(&Error::argument_error("InvalidIndexConfig")),
        ("ArgumentError", "ArgumentError")
    );
    // ADR-0494: the whole capacity family — the WAL payload cap
    // included — is the one memory-limit kind, never the
    // `StorageError` class the WAL refusal carried pre-reclassification.
    assert_eq!(
        binding_error_metadata(&Error::capacity_wal_payload(
            67_108_865,
            Error::WAL_PAYLOAD_CAP_BYTES
        )),
        ("MemoryLimitExceeded", "ArgumentError")
    );
    // The schema/DDL condition tokens carry a GQLSTATUS but no class of
    // their own: the bindings keep the fallback class, so the class
    // vocabulary is unchanged.
    assert_eq!(
        binding_error_metadata(&Error::semantic("ConstraintAlreadyExists")),
        ("SemanticError", "SemanticError")
    );
    assert_eq!(
        binding_error_metadata(&Error::execution("IndexDoesNotExist: idx")),
        ("SemanticError", "SemanticError")
    );
    // The creation failure keeps the legacy constraint-verification
    // class the creation-over-violating-data errors always reported.
    assert_eq!(
        binding_error_metadata(&Error::semantic(
            "ConstraintCreationFailed: ConstraintValidationFailed: `c` property type"
        )),
        (
            "ConstraintVerificationFailed",
            "ConstraintVerificationFailed"
        )
    );
}

/// ADR-0307: each new typed variant classifies exactly as the stringly
/// error it replaced did.
#[test]
fn binding_error_metadata_keeps_the_legacy_class_of_adr_0307_variants() {
    let cases = [
        (
            Error::arithmetic(ArithmeticFailure::DivisionByZero),
            Error::ty("/ by zero"),
        ),
        (
            Error::arithmetic(ArithmeticFailure::ModuloByZero),
            Error::ty("% by zero"),
        ),
        (
            Error::arithmetic(ArithmeticFailure::RoundingNecessary),
            Error::execution("ArithmeticError: rounding necessary"),
        ),
        (
            Error::database_not_found("nosuchdb"),
            Error::semantic("DatabaseNotFound: Graph not found: nosuchdb"),
        ),
        (Error::cancelled(), Error::execution("query cancelled")),
    ];
    for (typed, legacy) in cases {
        assert_eq!(
            binding_error_metadata(&typed),
            binding_error_metadata(&legacy),
            "{typed:?}"
        );
    }
}

#[test]
fn binding_error_metadata_prefers_nested_specific_names() {
    // The executor nests typed details inside outer messages; the nested
    // `Name:` token wins over the outer variant default for the
    // still-stringly constraint classes.
    assert_eq!(
        binding_error_metadata(&Error::semantic(
            "outer context: ConstraintVerificationFailed: duplicate key"
        )),
        (
            "ConstraintVerificationFailed",
            "ConstraintVerificationFailed"
        )
    );
    assert_eq!(
        binding_error_metadata(&Error::semantic("outer: ConstraintValidationFailed: bad")),
        (
            "ConstraintVerificationFailed",
            "ConstraintVerificationFailed"
        )
    );
    // A well-formed reference to an absent entity reports live's class.
    assert_eq!(
        binding_error_metadata(&Error::execution("EntityNotFound: no such database")),
        ("EntityNotFound", "EntityNotFound")
    );
    // The typed type-error/parameter classes classify from the variant,
    // wherever the detail text goes.
    assert_eq!(
        binding_error_metadata(&Error::invalid_argument_type("q")),
        ("TypeError", "TypeError")
    );
    assert_eq!(
        binding_error_metadata(&Error::type_error("q")),
        ("TypeError", "TypeError")
    );
    assert_eq!(
        binding_error_metadata(&Error::parameter_missing("p")),
        ("ParameterMissing", "ParameterMissing")
    );
    // The Type variant itself classifies as TypeError.
    assert_eq!(
        binding_error_metadata(&Error::ty("EntityNotFound: x")),
        ("TypeError", "TypeError")
    );
}

/// A stringly error whose text merely resembles a typed class's
/// `Name:` token keeps its own variant's generic class: classification
/// comes from the type, never from rendered text.
#[test]
fn binding_error_metadata_ignores_lookalike_tokens_in_strings() {
    assert_eq!(
        binding_error_metadata(&Error::execution("while running: InvalidArgumentType: q")),
        ("SemanticError", "SemanticError")
    );
    assert_eq!(
        binding_error_metadata(&Error::execution("nested ParameterMissing: p")),
        ("SemanticError", "SemanticError")
    );
    assert_eq!(
        binding_error_metadata(&Error::syntax("TypeError: not the typed class")),
        ("SyntaxError", "SyntaxError")
    );
    // Engine-internal failures (ADR-0259 worker spawn/panic) classify as
    // InternalError and never reach the name scan.
    assert_eq!(
        binding_error_metadata(&Error::internal("query worker thread panicked: boom")),
        ("InternalError", "InternalError")
    );
}

/// Every CE-text formatter (ADR-0116 §9, ADR-0117 §6) produces an error
/// whose `"<Kind>:"` token the bindings recover as the kind name.
#[test]
fn binding_error_metadata_recovers_ce_message_kinds() {
    use relate_core::ce_messages as ce;
    let cases: &[(Error, &'static str)] = &[
        (
            ce::unsupported_administration_command("CREATE DATABASE foo"),
            "UnsupportedAdministrationCommand",
        ),
        (ce::graph_not_found("movies"), "DatabaseNotFound"),
        (
            ce::composite_only_graph_function("graph.byName('neo4j')"),
            "SemanticError",
        ),
        // CE's class for 42NA5 is Statement.SyntaxError (fixture
        // `multi_graph_union`), and its message carries no class tag.
        (ce::multiple_graphs("system"), "SyntaxError"),
        (
            ce::element_id_no_namespace("4:00000000-0000-0000-0000-000000000000:n1"),
            "SemanticError",
        ),
        (ce::unsupported_system_clauses("MATCH"), "SemanticError"),
        // The 2026-11-04 ADR-0116 completions: the §4 composability
        // text is a SemanticError like the 42N17 family it completes;
        // the 42N79 auto-routing rejection is a Syntax error whose
        // UseClauseWithAdministrationCommand kind token is not a
        // nested-class name, so it reports the class-level spelling
        // (the tck_class the harness's 42N79 mapping enforces).
        (
            ce::clauses_not_allowed_on_system_database("WITH"),
            "SemanticError",
        ),
        (ce::use_clause_with_administration_command(), "SyntaxError"),
        (ce::read_only_write(), "WriteOnReadOnlyAccessDatabase"),
        // ADR-0649's committed-source write policy: a statement-level
        // semantic rejection, the read-only twin's class.
        (ce::committed_ontology_immutable(), "SemanticError"),
        (ce::alter_unknown_database("movies"), "DatabaseNotFound"),
        (ce::database_does_not_exist("movies"), "DatabaseNotFound"),
        (ce::namespace_change_in_transaction(), "TransactionError"),
    ];
    for (error, kind) in cases {
        assert_eq!(
            binding_error_metadata(error),
            (*kind, *kind),
            "wrong metadata for {error}"
        );
    }
}

/// ADR-0890 decision 3: the two create-mode refusals carry their own
/// kinds under the storage family's unchanged `SemanticError` class —
/// the exclusive-create refusal's kind moves here from `StorageError`
/// (a decided, user-visible change), and a publish's verb-framed
/// refusal is the same typed kind with the same message text the
/// stringly framing rendered.
#[test]
fn binding_error_metadata_kinds_the_create_mode_refusals() {
    // The bare exclusive create (an open under `MustNotExist`, or the
    // storage layer's own).
    assert_eq!(
        binding_error_metadata(&Error::DestinationExists {
            verb: None,
            detail: Some("/site/store.rl".into())
        }),
        ("StoreAlreadyExists", "SemanticError")
    );
    assert_eq!(
        Error::DestinationExists {
            verb: None,
            detail: Some("/site/store.rl".into())
        }
        .to_string(),
        "storage error: destination already exists: /site/store.rl"
    );
    // A publish's verb framing: the message text the stringly
    // rendering carried, byte for byte, on the typed variant.
    assert_eq!(
        binding_error_metadata(&Error::DestinationExists {
            verb: Some("clone"),
            detail: Some("/site/dest.rl".into())
        }),
        ("StoreAlreadyExists", "SemanticError")
    );
    assert_eq!(
        Error::DestinationExists {
            verb: Some("clone"),
            detail: Some("/site/dest.rl".into())
        }
        .to_string(),
        "storage error: clone destination already exists: /site/dest.rl"
    );
    // The never-create refusal.
    assert_eq!(
        binding_error_metadata(&Error::StoreNotFound {
            detail: Some("/site/missing.rl".into())
        }),
        ("StoreNotFound", "SemanticError")
    );
    assert_eq!(
        Error::StoreNotFound {
            detail: Some("/site/missing.rl".into())
        }
        .to_string(),
        "storage error: store not found: /site/missing.rl"
    );
}
