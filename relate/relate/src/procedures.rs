//! `CALL` validation of logical plans.
//!
//! Validation checks `CALL` clauses at compile time against registered
//! procedures and the executor's canonical built-in signature registry.
//! The ADR-0116 namespace classifiers (read/write routing, the §2
//! database-administration classifier, the §4 `system` gate) live in
//! `relate_planner::namespaces` — the one home for the namespace rules,
//! next to the §3 `USE` rules. The
//! executor-registry predicate [`call_is_write`] lives in the executor
//! beside the registry it reads (`relate_executor::call_is_write`), so
//! the executor's ADR-0402 statement write-attempt walk and this crate's
//! namespace gate share it.

use std::collections::BTreeMap;

use relate_executor::Graph;
use relate_ir::{Clause, Expr};
use relate_planner::LogicalPlan;

use crate::{Error, Result, Value};

/// Compile-time validation of `CALL` clauses against registered procedures
/// and the executor's canonical built-in procedure signature registry
/// (`relate_executor::procedure_registry`) — the same table the
/// executor's `CALL` dispatch and the `SHOW PROCEDURES` catalog read, so
/// validation can no longer disagree with execution or the catalog (e.g. the
/// vector `query` argument is `LIST<FLOAT>` everywhere).
pub(crate) fn validate_calls(
    graph: &Graph,
    logical: &LogicalPlan,
    params: &BTreeMap<String, Value>,
) -> Result<()> {
    // One full-descent walk: EVERY `CALL` in the clause tree — top-level
    // clauses, `NEXT` stages, `CALL { … }` bodies, `WHEN`/`ELSE` branches,
    // `FOREACH` bodies and expression subqueries (via `walk_plan_clauses`)
    // — is validated against its resolved contract, and the 42N25 position
    // rule reads the same contract (an empty output set IS the void fact),
    // so one resolution per call answers both questions. Without the full
    // descent a `CALL` in a nested position skipped every check and an
    // undeclared `YIELD` name silently bound null.
    //
    // Deliberate contrast: the §4 42N17 offender collection
    // (`relate_planner::unsupported_system_clause_names`) stays
    // part-granular, because 42N17 judges the statement's top-level shape
    // while CALL validation must cover every call site. Do not "unify"
    // the two walks.
    let in_query = !logical.is_standalone_call_shape();
    let mut result = Ok(());
    relate_planner::walk_plan_clauses(logical, &mut |clause| {
        if result.is_ok() {
            result = validate_call_clause(graph, clause, params, in_query);
        }
    });
    result
}

/// One call's resolved contract: its declared parameters, how many of them
/// are mandatory, and the columns it returns — whichever registry it came
/// from.
struct CallContract {
    arg_names: Vec<String>,
    arg_types: Vec<String>,
    required_args: usize,
    output_names: Vec<String>,
}

impl CallContract {
    /// The contract's void fact: no declared output columns. The one
    /// spelling the compile-time 42N25 rule reads — both resolution arms
    /// below build `output_names` from the same registry fields the
    /// executor's canonical `is_void_procedure` reads (a registered
    /// procedure's `yield_names`, a signature's return columns), so the
    /// compile-time and runtime void classifications cannot drift.
    fn is_void(&self) -> bool {
        self.output_names.is_empty()
    }
}

/// Resolve a call's contract out of the two registries, which have
/// different shapes: the store's registered procedures first, then the
/// executor's executable built-in signatures. A name in neither is the
/// procedure-not-found error.
fn resolve_call_contract(graph: &Graph, name: &relate_names::SmallName) -> Result<CallContract> {
    // The procedure registry is &str-keyed (the executor's catalog
    // domain); the IR call name reads through the text bridge.
    if let Some(proc) = name.with_str(|text| graph.procedure(text)) {
        let required_args = proc.arg_names.len();
        return Ok(CallContract {
            arg_names: proc.arg_names,
            arg_types: proc.arg_types,
            required_args,
            output_names: proc.yield_names,
        });
    }
    let signature = name
        .with_str(relate_executor::builtin_procedure_signature)
        .filter(|signature| signature.is_executable())
        // Text render (the not-found error path, cold).
        .ok_or_else(|| Error::procedure_not_found(name.to_string().as_str()))?;
    let (arg_names, arg_types): (Vec<_>, Vec<_>) = signature
        .parameters()
        .map(|(name, type_str)| (name.to_string(), type_str.to_string()))
        .unzip();
    Ok(CallContract {
        arg_names,
        arg_types,
        required_args: signature.required_args(),
        output_names: signature.return_columns().map(str::to_string).collect(),
    })
}

/// The per-clause validation body of [`validate_calls`]: a no-op for
/// non-`CALL` clauses. In-query (`in_query`: anywhere but the statement's
/// own lone call, `LogicalPlan::is_standalone_call_shape`), a non-void
/// call must name its columns with `YIELD` (42N25) — the contract's empty
/// output set is the void fact (`is_void_procedure`'s two arms read the
/// same two registries), so the position rule costs no second resolution.
fn validate_call_clause(
    graph: &Graph,
    clause: &Clause,
    params: &BTreeMap<String, Value>,
    in_query: bool,
) -> Result<()> {
    let Clause::Call {
        name,
        args,
        yield_items,
        ..
    } = clause
    else {
        return Ok(());
    };
    // The one passing-mode value (the IR's `CallArgs`): the explicit
    // flag and the positional list it once travelled beside are one
    // fact here — `is_explicit` and `args` are its two projections.
    let explicit = args.is_explicit();
    let args = args.args();
    let contract = resolve_call_contract(graph, name)?;
    let void = contract.is_void();
    let CallContract {
        arg_names,
        arg_types,
        required_args,
        output_names,
    } = contract;
    // The metadata's one construction invariant — a declared type per
    // declared argument — checked here exactly as the executor's per-row
    // binder checks it (`CallBinding::new`'s internal error): a
    // caller-supplied registration that breaks the pairing is an engine
    // bug to report, never a positional skip the zip would take silently
    // (or a debug panic an assert would raise).
    if arg_names.len() != arg_types.len() {
        return Err(Error::internal(format!(
            "procedure '{name}' declares {} arguments but {} types",
            arg_names.len(),
            arg_types.len()
        )));
    }
    // A procedure whose parameters all carry defaults is callable
    // paren-less in-query too (LABS-389): only parameters without a
    // default are mandatory, so the implicit-pass guard keys on
    // required_args, not any-args.
    // The two contract guards, one implementation: the executor's own
    // predicates own the policy and the error text for the runtime path;
    // this compile-time facade consults the same two (never a second
    // spelling of either message).
    relate_executor::check_implicit_passing_mode(explicit, required_args, yield_items.has_yield())?;
    if explicit {
        // Text render (once per call site): the arity check's and the
        // declared-type guard's error texts name the procedure.
        let name_text = name.to_string();
        relate_executor::check_explicit_arity(
            &name_text,
            required_args,
            arg_names.len(),
            args.len(),
        )?;
        // The declared-type argument guard, one named check like the
        // arity beside it: the registry's own type strings judge the
        // statically-known argument kinds (ADR-0917); everything a row
        // decides stays the per-row binder's. Positional expressions
        // exist only in the explicit form, so the guard runs here alone.
        check_argument_types(&name_text, args, &arg_types, params)?;
    }
    if !explicit && required_args > 0 && !yield_items.has_yield() {
        // Only parameters without a default are mandatory.
        let missing = arg_names
            .iter()
            .take(required_args)
            .any(|n| !params.contains_key(n));
        if missing {
            return Err(Error::syntax(format!(
                "MissingParameter: implicit args for {name}"
            )));
        }
    }
    // Every explicit named YIELD item must be a column the procedure
    // actually declares. `YIELD *` binds the full output set and is
    // always allowed; a name the procedure does not return is a
    // compile-time error rather than a silently-null binding.
    for item in yield_items.names() {
        if !item.with_str(|text| output_names.iter().any(|declared| declared == text)) {
            return Err(Error::syntax(format!(
                "UnknownProcedureOutput: {name} does not return `{item}`"
            )));
        }
    }
    // 42N25: inside a query, a non-void call names its columns or it names
    // nothing. The contract already holds the void fact (an empty output
    // set), so the check rides the one resolution above — no second
    // registry lookup, and a YIELDed call never even asks.
    if in_query && !yield_items.has_yield() && !void {
        return Err(Error::syntax(
            "MissingYield: 42N25 a procedure call inside a query must name its results with YIELD",
        ));
    }
    Ok(())
}

/// The declared-type argument guard of [`validate_calls`]: every argument
/// whose statically-known kind ([`relate_ir::static_arg_kind`], the
/// IR-model resolution over the same core tables) the resolved contract's
/// declared type string refuses is a compile-time error — the positional
/// sentence the contradicting literal has always raised, through the one
/// detail renderer the per-row binder composes its own typed rejection
/// from ([`relate_executor::proc_argument_type_detail`]). The caller
/// states the construction invariant once (a declared type per declared
/// argument, as the binder does); the explicit arity check bounded the
/// argument list to that same count.
fn check_argument_types(
    name: &str,
    args: &[Expr],
    arg_types: &[String],
    params: &BTreeMap<String, Value>,
) -> Result<()> {
    for (arg, ty) in args.iter().zip(arg_types) {
        let Some(kind) = relate_ir::static_arg_kind(arg, params) else {
            continue;
        };
        if !relate_executor::kind_matches_proc_type(&kind, ty) {
            return Err(Error::syntax(format!(
                "InvalidArgumentType: {}",
                relate_executor::proc_argument_type_detail(name, None, ty)
            )));
        }
    }
    Ok(())
}

/// The executor's one write-procedure predicate, re-exported for the
/// namespace gate (`crate::gate`); its definition and rationale live beside
/// the registry it reads (`relate_executor::call_is_write`).
pub(crate) use relate_executor::call_is_write;

/// The statement's one write-attempt fact (ADR-0402 Decision 2), re-exported
/// for the READ access-mode gate (ADR-0742, `crate::gate`): the plan walk
/// over the effect question and the planner's clause table. Its definition
/// and rationale live in the exec module that records it at statement entry
/// (`relate_executor::plan_mutates_store`).
pub(crate) use relate_executor::plan_mutates_store;

#[cfg(test)]
mod tests {
    use super::*;

    fn plan_of(cypher: &str) -> LogicalPlan {
        let ast = relate_front::parse_cypher(cypher).unwrap();
        relate_planner::plan(ast, &mut |_| false).unwrap()
    }

    #[test]
    fn validate_calls_covers_next_stages() {
        // Regression: `validate_calls` must recurse into `NEXT` stages —
        // before it did, a `CALL` in a later stage skipped compile-time
        // validation entirely and an undeclared YIELD name silently bound
        // null.
        let graph = Graph::default();
        let no_params = BTreeMap::new();

        let error = validate_calls(
            &graph,
            &plan_of("CREATE (:L) RETURN 1 AS x NEXT CALL db.labels() YIELD nope RETURN nope"),
            &no_params,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("UnknownProcedureOutput"),
            "{error}"
        );

        // A valid NEXT-stage CALL still validates.
        validate_calls(
            &graph,
            &plan_of("CREATE (:L) RETURN 1 AS x NEXT CALL db.labels() YIELD label RETURN label"),
            &no_params,
        )
        .unwrap();

        // Arity and parameter-mode checks apply in NEXT stages too.
        let error = validate_calls(
            &graph,
            &plan_of("RETURN 1 AS x NEXT CALL db.labels(1)"),
            &no_params,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("InvalidNumberOfArguments"),
            "{error}"
        );

        // A NEXT part or a UNION arm is never the standalone call form: a
        // lone non-void call there must name its columns (42N25).
        for cypher in [
            "RETURN 1 AS x NEXT CALL db.labels()",
            "RETURN 1 AS x NEXT CALL db.labels() NEXT RETURN 1 AS y",
            "CALL db.labels() NEXT RETURN 1 AS y",
            "CALL db.labels() UNION CALL db.labels()",
        ] {
            let error = validate_calls(&graph, &plan_of(cypher), &no_params).unwrap_err();
            assert!(
                error.to_string().contains("MissingYield"),
                "{cypher}: {error}"
            );
        }
        // A void procedure is callable bare in a NEXT part, as anywhere, and
        // a leading USE keeps the whole-statement call standalone.
        for cypher in [
            "RETURN 1 AS x NEXT CALL db.awaitIndexes()",
            "USE neo4j CALL db.labels()",
        ] {
            validate_calls(&graph, &plan_of(cypher), &no_params)
                .unwrap_or_else(|error| panic!("{cypher}: {error}"));
        }
    }

    #[test]
    fn validate_calls_covers_nested_call_positions() {
        // Regression: `validate_calls` walks the FULL clause tree
        // (`walk_plan_clauses`) — a `CALL` nested in a `CALL { … }`
        // subquery or a `WHEN` branch is validated too; before the full
        // descent an undeclared YIELD there silently bound null. A FOREACH
        // body is not in the set: it admits only updating clauses, so a
        // `CALL` cannot appear there (42I01, live Neo4j) — the FOREACH-body
        // rules pin that position instead.
        let graph = Graph::default();
        let no_params = BTreeMap::new();
        for cypher in [
            "CALL { CALL db.labels() YIELD nope RETURN nope } RETURN 1 AS x",
            "WHEN true THEN { CALL db.labels() YIELD nope RETURN nope }",
        ] {
            let error = validate_calls(&graph, &plan_of(cypher), &no_params).unwrap_err();
            assert!(
                error.to_string().contains("UnknownProcedureOutput"),
                "{cypher}: {error}"
            );
        }
        // Valid nested CALLs still validate.
        for cypher in [
            "CALL { CALL db.labels() YIELD label RETURN label } RETURN 1 AS x",
            "WHEN true THEN { CALL db.labels() YIELD label RETURN label }",
        ] {
            validate_calls(&graph, &plan_of(cypher), &no_params).unwrap();
        }
    }

    /// The declared-type argument check's computed half (ADR-0917): a
    /// statically-known argument kind that contradicts the signature's
    /// declared type string is refused at compile time — a declared-return
    /// call, a list literal's element kind, a bound parameter's value —
    /// while every undecided argument (an unbound parameter, a variable)
    /// stays the per-row binder's and still validates.
    #[test]
    fn validate_calls_refutes_statically_typed_computed_arguments() {
        let graph = Graph::default();
        let no_params = BTreeMap::new();
        for (cypher, expected) in [
            // A declared-return call: `toString` is a String whatever its
            // argument spells.
            (
                "CALL db.awaitIndexes(toString(1))",
                "InvalidArgumentType: db.awaitIndexes argument expects INTEGER",
            ),
            // A scalar kind against a `LIST<FLOAT>` signature argument (the
            // registry vocabulary judges the list kind, never the
            // elements — the procedure body does that).
            (
                "CALL db.index.vector.queryNodes('i', 3, 'a')",
                "InvalidArgumentType: db.index.vector.queryNodes argument expects LIST<FLOAT>",
            ),
            // A bound parameter's value decides its kind.
            (
                "CALL db.awaitIndexes($t)",
                "InvalidArgumentType: db.awaitIndexes argument expects INTEGER",
            ),
        ] {
            let mut params = BTreeMap::new();
            params.insert("t".to_string(), Value::String("x".into()));
            let error = validate_calls(&graph, &plan_of(cypher), &params).unwrap_err();
            assert!(error.to_string().contains(expected), "{cypher}: {error}");
        }
        // An unbound parameter, a variable, and an argument-decided call
        // are the runtime's: the plan validates.
        for cypher in [
            "CALL db.awaitIndexes($t)",
            "WITH 'x' AS t CALL db.awaitIndexes(t)",
            "CALL db.awaitIndexes(coalesce(1, $t))",
        ] {
            validate_calls(&graph, &plan_of(cypher), &no_params)
                .unwrap_or_else(|error| panic!("{cypher}: {error}"));
        }
        // A matching computed argument still validates.
        validate_calls(
            &graph,
            &plan_of("CALL db.awaitIndexes(toInteger('300'))"),
            &no_params,
        )
        .unwrap();
        validate_calls(
            &graph,
            &plan_of("CALL db.index.vector.queryNodes('i', 3, [1.0])"),
            &no_params,
        )
        .unwrap();
        // The registry vocabulary judges the list kind, never the
        // elements: an integer list into `LIST<FLOAT>` is the body's own
        // check, not compile-time's.
        validate_calls(
            &graph,
            &plan_of("CALL db.index.vector.queryNodes('i', 3, [1])"),
            &no_params,
        )
        .unwrap();
    }
}
