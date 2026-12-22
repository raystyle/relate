//! The `CALL` procedure contract's behavior tests (the executor's
//! `procedures` module family): the diverted scan contract's paren-less rejections, the YIELD
//! WHERE typed gate, and the row-provenance shapes of the registry path,
//! beside the terminal call's concluding columns — the zero-row header's
//! resolved yield names.

mod row_provenance_tests {
    use std::collections::BTreeMap;

    use crate::exec::test_support::{
        exec_autocommit, exec_cypher, try_exec_cypher, try_exec_cypher_params,
    };
    use crate::graph::Graph;
    use relate_core::Value;

    /// The diverted scan calls read their arguments positionally, so the
    /// one contract check every dispatch path reads (stellar round 2,
    /// F-2-26/F-2-43) states the paren-less form's rejection by its
    /// form: with a YIELD it is the passing-mode violation — never a
    /// misleading arity count — and standalone it is the arity
    /// rejection over the empty list the grammar passes.
    #[test]
    fn the_diverted_scan_contract_rejects_paren_less_calls_by_their_form() {
        let graph = Graph::default();
        let in_query = try_exec_cypher(&graph, "CALL db.index.vector.queryNodes YIELD node")
            .err()
            .expect("an in-query paren-less vector call is the passing-mode rejection");
        assert!(
            in_query.to_string().contains("InvalidArgumentPassingMode"),
            "{in_query}"
        );
        let standalone = try_exec_cypher(&graph, "CALL db.index.vector.queryNodes")
            .err()
            .expect("a paren-less vector call passes no positional list");
        let text = standalone.to_string();
        assert!(
            text.contains("InvalidNumberOfArguments")
                && text.contains("db.index.vector.queryNodes expected 3, got 0"),
            "{text}"
        );
    }

    /// A `CALL`'s `YIELD … WHERE` is a predicate position: a runtime
    /// non-boolean (a parameter bound to an integer) is the typed
    /// `requires a boolean` rejection every other optional-WHERE site
    /// raises through the one `where_clause_holds` gate — never a silent
    /// row drop (the composer once hand-spelled the truthy check).
    #[test]
    fn a_call_yield_where_with_a_non_boolean_parameter_is_the_typed_rejection() {
        let graph = Graph::default();
        exec_autocommit(&graph, "CREATE (:User), (:Admin)").expect("the fixture's CREATE succeeds");
        let params: BTreeMap<String, Value> =
            [("flag".to_string(), Value::Int(7))].into_iter().collect();
        let error = try_exec_cypher_params(
            &graph,
            "CALL db.labels() YIELD label WHERE $flag RETURN label",
            &params,
        )
        .err()
        .expect("a non-boolean CALL YIELD WHERE predicate must be rejected");
        let text = error.to_string();
        assert!(
            text.contains("InvalidArgumentType") && text.contains("requires a boolean"),
            "{text}"
        );
    }

    /// A no-argument built-in's rows are produced once for the call and
    /// answered by every driving row — two driving rows times two labels,
    /// never one production that only the first row sees.
    #[test]
    fn a_no_argument_builtin_answers_its_rows_for_every_driving_row() {
        let graph = Graph::default();
        exec_autocommit(&graph, "CREATE (:User), (:Admin)").expect("the fixture's CREATE succeeds");

        let result = exec_cypher(
            &graph,
            "UNWIND [1, 2] AS i CALL db.labels() YIELD label \
             RETURN i, label ORDER BY i, label",
        );
        let string = |value: &str| Value::String(value.into());
        assert_eq!(
            result.rows,
            vec![
                vec![Value::Int(1), string("Admin")],
                vec![Value::Int(1), string("User")],
                vec![Value::Int(2), string("Admin")],
                vec![Value::Int(2), string("User")],
            ]
        );
    }

    /// A built-in whose producer reads its arguments produces them under
    /// every driving row's own binding: `db.stats.retrieve` is served the
    /// section each row carries, never an empty argument map.
    #[test]
    fn an_argument_taking_builtin_produces_rows_from_each_rows_bindings() {
        let graph = Graph::default();

        let result = exec_cypher(
            &graph,
            "UNWIND [1, 2] AS i WITH i, 'GRAPH COUNTS' AS wanted \
             CALL db.stats.retrieve(wanted) YIELD section RETURN i, section",
        );
        assert_eq!(
            result.rows,
            vec![
                vec![Value::Int(1), Value::String("GRAPH COUNTS".into())],
                vec![Value::Int(2), Value::String("GRAPH COUNTS".into())],
            ]
        );
    }
}

mod producer_table_pin {
    use std::collections::BTreeMap;

    use crate::exec::procedure_rows::builtin_procedure_rows;
    use crate::graph::Graph;
    use crate::overlay::ExecGraph;
    use crate::procedure_registry::BUILTIN_PROCEDURE_SIGNATURES;
    use relate_core::Value;

    /// The producer table and the registry agree: every executable
    /// signature that declares return columns has exactly one of three
    /// answers — a producer arm in its registry row, a diverted call
    /// path, or a compat callable the front end rewrites away
    /// (ADR-0699); asserted as the table fact itself, never by
    /// classifying the probe's error text. The producer
    /// call stays as smoke: every declared parameter bound to a
    /// representative value, so a producer that reads its arguments is
    /// exercised rather than panicking on the CALL contract's missing
    /// binding. (Lives here, beside the procedures module it reads, so the
    /// lower-level `procedure_rows` never reaches up into its caller, even
    /// in tests.)
    #[test]
    fn every_row_declaring_signature_has_a_producer_or_a_diverted_path() {
        let graph = Graph::default();
        let view = ExecGraph::read(&graph);
        for signature in BUILTIN_PROCEDURE_SIGNATURES {
            // The canonical void predicate, never a re-derivation from
            // `returns` — `is_void` is documented as the one fact.
            if !signature.is_executable() || signature.is_void() {
                continue;
            }
            if crate::exec::procedures::divert_call(&relate_names::SmallName::from_name(
                signature.name,
            ))
            .is_some()
            {
                continue;
            }
            // A compat callable (ADR-0699) is the third non-producer form:
            // the front-end rewrites its CALL into a Cypher body before
            // lowering, so no producer exists — and the dispatch answers a
            // bypassed rewrite with an authored error, which the smoke call
            // below would surface as a panic. Membership is the front
            // table's one fact, read here by name.
            if relate_front::compat_callables::is_compat_callable(signature.name) {
                continue;
            }
            assert!(
                signature.row_producer().is_some(),
                "{} declares return columns but the registry row carries no producer",
                signature.name
            );
            let args: BTreeMap<String, Value> = signature
                .args
                .iter()
                .map(|arg| (arg.name.to_string(), Value::String("GRAPH COUNTS".into())))
                .collect();
            let _ = builtin_procedure_rows(&view, signature, None, &args);
        }
    }
}

/// The concluding procedure call's columns (ADR-0771): a terminal call
/// whose composition answers no rows still names its output shape — the
/// resolved yield table the composition itself built, carried out as the
/// call's terminal result — instead of an empty column list. The
/// rows-present spelling (`visible_keys`) is unchanged historical
/// behavior, pinned beside it.
mod concluding_procedure_columns {
    use crate::exec::test_support::{exec_autocommit, exec_cypher_on, try_exec_cypher_on};
    use crate::graph::{Graph, Procedure};
    use crate::ExecGraph;
    use relate_core::Value;

    /// The reported repro (gh #1194): the first catalog call on a fresh
    /// store is exactly when an agent reads a procedure's output shape,
    /// and an empty column list there reads as "returns nothing" instead
    /// of "no rows yet". All three catalog procedures answer their
    /// signature column with zero rows.
    #[test]
    fn a_standalone_catalog_call_answers_its_signature_columns_on_an_empty_store() {
        let graph = Graph::default();
        let view = ExecGraph::read(&graph);
        for (statement, column) in [
            ("CALL db.labels()", "label"),
            ("CALL db.relationshipTypes()", "relationshipType"),
            ("CALL db.propertyKeys()", "propertyKey"),
        ] {
            let result = exec_cypher_on(&view, statement);
            assert_eq!(
                result.columns,
                [column],
                "{statement} must answer its signature column with no rows"
            );
            assert!(result.rows.is_empty(), "{statement}");
        }
    }

    /// An explicit yield tail names the columns itself — the alias-else-
    /// name spelling the composed row would carry — and `YIELD *` the
    /// declared defaults, both with zero rows.
    #[test]
    fn a_standalone_yield_tail_answers_its_effective_columns_on_an_empty_store() {
        let graph = Graph::default();
        let view = ExecGraph::read(&graph);
        for (statement, columns) in [
            ("CALL db.labels() YIELD label AS l", ["l"]),
            ("CALL db.labels() YIELD *", ["label"]),
        ] {
            let result = exec_cypher_on(&view, statement);
            assert_eq!(result.columns, columns, "{statement}");
            assert!(result.rows.is_empty(), "{statement}");
        }
    }

    /// The boundary between the two terminal-CALL rules: a part ending
    /// in a *void* call answers the void clause's own terminal empty unit
    /// result (the terminal-void rule in `exec_call_clause`), never the
    /// yield-tail columns — an in-query yielded call followed by a void
    /// call therefore answers nothing, rows or not. The zero-row
    /// yield-tail result only serves a terminal *row-producing* call.
    #[test]
    fn an_in_query_call_before_a_terminal_void_call_answers_the_unit_result() {
        let graph = Graph::default();
        let view = ExecGraph::read(&graph);
        let result = exec_cypher_on(
            &view,
            "MATCH (n:Nothing) CALL db.labels() YIELD label CALL db.awaitIndexes()",
        );
        assert!(result.columns.is_empty());
        assert!(result.rows.is_empty());
    }

    /// A registered procedure (a stored set, the registry path) answers
    /// its declared `yield_names` when its stored rows are empty — the
    /// composed row's keys, whatever the registry that resolved them.
    #[test]
    fn an_empty_registered_procedure_answers_its_declared_columns() {
        let graph = Graph::default();
        graph.register_procedure(Procedure {
            name: "empty.proc".to_string(),
            arg_names: Vec::new(),
            arg_types: Vec::new(),
            yield_names: vec!["v".to_string()],
            rows: Vec::new(),
        });
        let view = ExecGraph::read(&graph);
        let result = exec_cypher_on(&view, "CALL empty.proc()");
        assert_eq!(result.columns, ["v"]);
        assert!(result.rows.is_empty());
    }

    /// The two diverted-scan tests' shared fixture: a store carrying a
    /// fulltext index with no matching data, so the query answers the
    /// scan's declared (entity, score) columns with zero rows.
    fn indexed_graph() -> Graph {
        let graph = Graph::default();
        exec_autocommit(
            &graph,
            "CREATE FULLTEXT INDEX idx FOR (m:Movie) ON EACH [m.title]",
        )
        .expect("the fixture's index creation succeeds");
        graph
    }

    /// A diverted scan (the fulltext family's own executor) is a
    /// concluding call too: a query with no hits answers the scan's
    /// declared (entity, score) columns.
    #[test]
    fn a_zero_hit_diverted_scan_answers_its_signature_columns() {
        let graph = indexed_graph();
        let view = ExecGraph::read(&graph);
        let result = exec_cypher_on(&view, "CALL db.index.fulltext.queryNodes('idx', 'nohit')");
        assert_eq!(result.columns, ["node", "score"]);
        assert!(result.rows.is_empty());
    }

    /// A registered namesake of a divertable name never shadows the
    /// divert: execution resolves `db.index.fulltext.queryNodes` through
    /// the dispatch's divert before any registered lookup, so the zero-row
    /// header names the divert's own (entity, score) columns — the
    /// resolution the composition ran, never a second name resolution.
    #[test]
    fn a_registered_divert_namesake_answers_the_divert_columns_not_the_registration() {
        let graph = indexed_graph();
        graph.register_procedure(Procedure {
            name: "db.index.fulltext.queryNodes".to_string(),
            arg_names: vec!["indexName".to_string()],
            arg_types: vec!["STRING".to_string()],
            yield_names: vec!["registered".to_string()],
            rows: Vec::new(),
        });
        let view = ExecGraph::read(&graph);
        let result = exec_cypher_on(&view, "CALL db.index.fulltext.queryNodes('idx', 'nohit')");
        assert_eq!(result.columns, ["node", "score"]);
        assert!(result.rows.is_empty());
    }

    /// A void call declares no return columns: standalone it concludes the
    /// part with no columns, rows or not.
    #[test]
    fn a_void_call_concluding_the_part_answers_no_columns() {
        let graph = Graph::default();
        let view = ExecGraph::read(&graph);
        let result = exec_cypher_on(&view, "CALL db.awaitIndexes()");
        assert!(result.columns.is_empty());
    }

    /// A terminal call's result carries the statement's real counters, not
    /// a fabricated empty default: a write statement concluding in a void
    /// call reports its nodes-created (the write path's stats source, the
    /// same one the rows-present concluding projection reads).
    #[test]
    fn a_terminal_call_result_carries_the_statement_counters() {
        let graph = Graph::default();
        let result = exec_autocommit(&graph, "CREATE (:A) CALL db.awaitIndexes()").unwrap();
        assert!(result.columns.is_empty());
        assert_eq!(result.stats.nodes_created, 1);
    }

    /// The historical rows-present spelling is unchanged: once rows exist
    /// the columns are the row's visible keys, in the row's own order.
    #[test]
    fn a_standalone_call_keeps_the_row_carried_columns_once_rows_exist() {
        let graph = Graph::default();
        exec_autocommit(&graph, "CREATE (:A), (:B)").expect("the fixture's CREATE succeeds");
        let view = ExecGraph::read(&graph);
        let result = exec_cypher_on(&view, "CALL db.labels()");
        assert_eq!(result.columns, ["label"]);
        assert_eq!(
            result.rows,
            vec![
                vec![Value::String("A".into())],
                vec![Value::String("B".into())]
            ]
        );
    }

    /// `db.awaitIndex` is listed by `SHOW PROCEDURES`, so it is callable:
    /// an index that exists is already online (indexes build with the
    /// statement that creates them), so the wait returns at once with no
    /// columns — for a stored index and for a synthesized default lookup
    /// index alike, with the timeout argument bound or defaulted.
    #[test]
    fn await_index_returns_at_once_for_every_index_show_indexes_lists() {
        let graph = Graph::default();
        exec_autocommit(
            &graph,
            "CREATE INDEX person_name FOR (n:Person) ON (n.name)",
        )
        .expect("the fixture's index is created");
        let view = ExecGraph::read(&graph);
        for call in [
            "CALL db.awaitIndex('person_name')",
            "CALL db.awaitIndex('person_name', 5)",
            "CALL db.awaitIndex('index_460996c0')",
        ] {
            let result = try_exec_cypher_on(&view, call)
                .unwrap_or_else(|error| panic!("{call} must run: {error}"));
            assert!(result.columns.is_empty(), "{call}");
            assert!(result.rows.is_empty(), "{call}");
        }
    }

    /// A name no index carries is the `NoSuchIndex` class `DROP INDEX`
    /// raises — not `ProcedureNotFound` (the procedure exists) and not a
    /// silent success.
    #[test]
    fn await_index_refuses_a_name_no_index_carries() {
        let graph = Graph::default();
        let view = ExecGraph::read(&graph);
        let Err(error) = try_exec_cypher_on(&view, "CALL db.awaitIndex('no_such_index')") else {
            panic!("an unknown index name is refused");
        };
        let text = error.to_string();
        assert!(text.contains("NoSuchIndex"), "{text}");
        assert!(!text.contains("ProcedureNotFound"), "{text}");
    }

    /// The listing and the dispatch agree: both `await` procedures the
    /// catalogue lists resolve to an executable row.
    #[test]
    fn every_listed_await_procedure_is_executable() {
        for name in ["db.awaitIndex", "db.awaitIndexes"] {
            let signature = crate::procedure_registry::builtin_procedure_signature(name)
                .unwrap_or_else(|| panic!("{name} is a catalogue row"));
            assert!(signature.is_void(), "{name}");
            assert!(
                signature.is_executable(),
                "{name} is listed but not callable"
            );
        }
    }
}
