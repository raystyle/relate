//! Boolean-operator operands whose type is statically known, engine-visible
//! — two operand rules share this home. The temporal-returning builtin
//! family's declared domain: a temporal call next to `OR true` —
//! the absorbing constant whose evaluation-time fold used to swallow the
//! runtime type error, the finding's two shapes — and beside every other
//! boolean operator is the compile-time `Type mismatch: expected Boolean
//! but was <Kind>` the reference server's semantic analysis reports.
//! A temporal value that reaches the operator through a *variable* is
//! statically known too (live 2026.10.2, probed 2026-12-04: a `WITH`
//! projection's and an `UNWIND` element's both reject), while a
//! parameter operand keeps its runtime answer and an aggregating call is
//! typed in a projection item (live 2026.10.2, probed 2026-12-05 — the
//! pins below) and left to the aggregation-placement rules everywhere
//! else. Constructors, clock spellings and value accessors
//! (`duration.between`, `datetime.fromepoch`, `<kind>.truncate`) are one
//! family. And a list comprehension — a statically-known LIST
//! by construction — refuses with the reference server's own coercion
//! sentence ("Coercion of list to boolean is not allowed. …"), its
//! predicate-root and boundary coverage in `predicate_list_coercion.rs`.
//! The class split (compile-time SyntaxError vs runtime TypeError) is
//! pinned in `compile_time_error_classes.rs`; the
//! F110/F1 fold and unbound-variable pins live in `misc_tail_forms.rs`
//! and `undefined_variable.rs`.

use crate::common;

use common::fixtures::connection;
use common::rows::{refused_literal, run, run_with_params, scalar_one};
use common::values::{date_value, params};
use relate::Value;

/// Every temporal-returning builtin kind, both `OR` operand orders and
/// the other three boolean operators, rejects at compile time naming its
/// own kind — the pinned expectation hand-spelled once (a pin must not
/// compose its expectation from the production helper it pins).
#[test]
fn temporal_returning_boolean_operands_reject_naming_their_kind() {
    let mut conn = connection();
    let pinned =
        |kind: &str| format!("InvalidArgumentType: Type mismatch: expected Boolean but was {kind}");
    for (statement, kind) in [
        // The finding's two shapes: the fold can no longer swallow these.
        ("RETURN date('2024-02-29') OR true AS c", "Date"),
        ("RETURN true OR date('2024-02-29') AS c", "Date"),
        ("RETURN time('10:15') OR true AS c", "Time"),
        ("RETURN localtime('10:15') OR true AS c", "LocalTime"),
        (
            "RETURN datetime('2024-02-29T10:15') OR true AS c",
            "DateTime",
        ),
        (
            "RETURN localdatetime('2024-02-29T10:15') OR true AS c",
            "LocalDateTime",
        ),
        ("RETURN duration('P14DT16H12M') OR true AS c", "Duration"),
        // An alias spelling canonicalizes to its kind.
        ("RETURN local_time('10:15') OR true AS c", "LocalTime"),
        (
            "RETURN zoned_datetime('2024-02-29T10:15') OR true AS c",
            "DateTime",
        ),
        // The clock spellings (REL8-2761's repro): the accessor half of
        // the family the constructor-only classification used to miss.
        ("RETURN date.realtime() OR true AS c", "Date"),
        ("RETURN datetime.transaction() OR true AS c", "DateTime"),
        (
            "RETURN localdatetime.statement() OR true AS c",
            "LocalDateTime",
        ),
        ("RETURN localtime.realtime() OR true AS c", "LocalTime"),
        ("RETURN time.statement() OR true AS c", "Time"),
        // The value accessors: between (and its GQL underscore spelling
        // and unit siblings), the epoch constructors, the truncate
        // spellings.
        (
            "RETURN duration.between(date('2024-01-01'), date('2024-02-01')) OR true AS c",
            "Duration",
        ),
        (
            "RETURN duration_between(date('2024-01-01'), date('2024-02-01')) OR true AS c",
            "Duration",
        ),
        (
            "RETURN duration.inDays(date('2024-01-01'), date('2024-02-01')) OR true AS c",
            "Duration",
        ),
        ("RETURN datetime.fromepoch(0, 0) OR true AS c", "DateTime"),
        (
            "RETURN datetime.fromepochmillis(0) OR true AS c",
            "DateTime",
        ),
        ("RETURN date.truncate('year') OR true AS c", "Date"),
        // The never-absorbing operators reject the same way — one phase
        // earlier than the runtime rejection they carried before.
        ("RETURN date('2024-02-29') AND true AS c", "Date"),
        ("RETURN date('2024-02-29') XOR true AS c", "Date"),
        ("RETURN NOT date('2024-02-29') AS c", "Date"),
        // The dead operand of the fold's mirror side.
        ("RETURN date('2024-02-29') AND false AS c", "Date"),
        // The literal rule shares the sentence and the CamelCase kind
        // rendering (live's own spelling) — pinned here so the one
        // binding's change is engine-visible, not incidental.
        ("RETURN 1 OR true AS c", "Integer"),
        ("RETURN true AND 's' AS c", "String"),
        ("RETURN NOT [1] AS c", "List"),
    ] {
        let err = refused_literal(&mut conn, statement).to_string();
        let want = pinned(kind);
        assert!(
            err.contains(&want),
            "`{statement}` must carry `{want}`, got {err}"
        );
    }
}

/// The rule reaches every clause shape's expressions through the shared
/// walk: a `WHERE` operand — the bare root included, matching its nested
/// forms — a write-clause property map, a `MERGE` `ON CREATE SET` value
/// and a `FOREACH` list all reject, the positions the literal rule's own
/// coverage test pins for its kinds.
#[test]
fn the_temporal_operand_rule_reaches_every_clause_shape() {
    let mut conn = connection();
    for statement in [
        "WITH 1 AS x WHERE true OR date('2024-01-01') RETURN x",
        // The bare WHERE root: the same compile-time mismatch its nested
        // forms get, where the pre-fix engine reached for the runtime
        // TypeError.
        "MATCH (n) WHERE date('2024-01-01') RETURN n",
        "WITH 1 AS x WHERE date('2024-01-01') RETURN x",
        "CREATE (n {flag: date('2024-01-01') OR true})",
        "MERGE (n:Person {id: 1}) ON CREATE SET n.flag = NOT date('2024-01-01')",
        "FOREACH (x IN NOT date('2024-01-01') | CREATE (n {v: 1}))",
    ] {
        let err = refused_literal(&mut conn, statement).to_string();
        assert!(
            err.contains("Type mismatch: expected Boolean but was Date"),
            "`{statement}` must carry the Date mismatch, got {err}"
        );
    }
    // The boolean position `allReduce()`'s predicate occupies reads the
    // same classifier under its own sentence — the constructor and a
    // clock spelling (REL8-2761) both, one family.
    for predicate in [
        "date('2024-01-01')",
        "date.realtime()",
        "duration.between(date('2024-01-01'), date('2024-02-01'))",
    ] {
        let err = refused_literal(
            &mut conn,
            &format!("RETURN allReduce(acc = 0, x IN [1, 2] | acc + x, {predicate}) AS r"),
        )
        .to_string();
        assert!(
            err.contains("allReduce() predicate must be boolean"),
            "the allReduce predicate keeps its own sentence, got {err}"
        );
    }
}

/// A list comprehension as a boolean-operator operand or `allReduce()`
/// predicate is the same statically-known LIST the predicate roots
/// refuse (`predicate_list_coercion.rs`), under the reference server's
/// own coercion sentence — either operand order, the absorbing constant
/// included. The class pin lives in `compile_time_error_classes.rs`.
#[test]
fn list_comprehension_boolean_operands_reject_with_the_coercion_sentence() {
    let mut conn = connection();
    for statement in [
        "RETURN NOT [x IN [1, 2] | x] AS c",
        "RETURN [x IN [1, 2] | x] AND true AS c",
        "RETURN true AND [x IN [1, 2] | x] AS c",
        "RETURN [x IN [1, 2] | x] XOR true AS c",
        "RETURN [x IN [1, 2] | x] OR true AS c",
        "RETURN true OR [x IN [1, 2] | x] AS c",
        "RETURN allReduce(acc = 0, x IN [1, 2] | acc + x, [y IN [1] | y]) AS r",
    ] {
        let err = refused_literal(&mut conn, statement).to_string();
        assert!(
            err.contains(
                "Coercion of list to boolean is not allowed. Please use `NOT isEmpty(...)` instead."
            ),
            "`{statement}` must carry the reference coercion sentence, got {err}"
        );
    }
}

/// The operands the rule must leave answering: a *parameter* operand is
/// runtime-decided — beside an absorbing constant the fold still skips
/// its value, answering the constant. A temporal value through a
/// *variable* no longer belongs here: the scope-ordered pass types the
/// projection, and live 2026.10.2 (probed 2026-12-04) rejects both
/// spellings during semantic analysis — the rows below pin that. A bare
/// temporal value in a *projection* is the point of the query: the row
/// asserts its shape only — a hand-built expectation would re-derive
/// the constructor's exact value from the production path under test.
#[test]
fn parameter_boolean_operands_keep_their_answers() {
    let mut conn = connection();
    // A variable-bound temporal operand is statically known through its
    // binding: compile-time, naming its kind (live 2026.10.2, probed
    // 2026-12-04 — the runtime answers these rows used to pin are stale).
    for query in [
        "WITH date('2024-01-01') AS d RETURN true OR d AS c",
        "UNWIND [date('2024-01-01')] AS d RETURN d OR true AS c",
    ] {
        let error = conn.query(query).unwrap_err().to_string();
        assert!(
            error.contains("expected Boolean but was Date"),
            "{query}: {error}"
        );
    }
    // The constructor in a non-boolean position is untouched.
    assert!(matches!(
        scalar_one(&mut conn, "RETURN date('2024-02-29') AS c"),
        Value::Temporal(_)
    ));
    // A parameter operand is runtime-decided: a bound date folds away
    // beside the absorbing constant instead of rejecting, and a bound
    // boolean answers — the deprecated per-row conversion's domain.
    for value in [date_value("2024-02-29"), Value::Bool(false)] {
        let result = run_with_params(
            &mut conn,
            "RETURN $p OR true AS c",
            params(&[("p", value.clone())]),
        );
        assert_eq!(result.rows, vec![vec![Value::Bool(true)]], "$p = {value:?}");
    }
}

/// An aggregating call in a projection item's boolean operand is typed
/// during semantic analysis (live 2026.10.2, probed 2026-12-05): the
/// kind's return names the mismatch — `count` an Integer, `sum`/`avg`
/// the temporal-numbers union, `stDev`/`percentileCont` a Float,
/// `percentileDisc` the numeric union — the aggregate carried through a
/// `WITH` binding too, and `collect` the list rule's coercion sentence.
/// `min`/`max` stay answering (the reference answers them per row; the
/// engine's keyless-aggregation fold answers one row — the deliberate
/// divergence `misc_tail_forms.rs` records), and every position the
/// aggregation-placement rules own keeps their answer: a `WHERE`
/// operand's aggregate is the aggregation error, never the mismatch.
#[test]
fn projection_aggregate_boolean_operands_reject_with_live_sentences() {
    let mut conn = connection();
    run(&mut conn, "CREATE (:Person {age: 1})");
    let pinned = |kind: &str| format!("Type mismatch: expected Boolean but was {kind}");
    for (statement, want) in [
        // The finding's two shapes: the fold can no longer swallow these.
        ("RETURN count(*) OR true AS c", pinned("Integer")),
        ("RETURN true OR count(*) AS c", pinned("Integer")),
        ("RETURN count(*) AND false AS c", pinned("Integer")),
        ("RETURN count(*) XOR true AS c", pinned("Integer")),
        ("RETURN NOT count(*) AS c", pinned("Integer")),
        (
            "MATCH (n:Person) RETURN count(n) AND false AS c",
            pinned("Integer"),
        ),
        (
            "MATCH (n:Person) RETURN sum(n.age) OR true AS c",
            pinned("Float, Integer or Duration"),
        ),
        (
            "MATCH (n:Person) RETURN avg(n.age) AND false AS c",
            pinned("Float, Integer or Duration"),
        ),
        (
            "MATCH (n:Person) RETURN stDev(n.age) OR true AS c",
            pinned("Float"),
        ),
        (
            "MATCH (n:Person) RETURN percentileDisc(n.age, 0.5) OR true AS c",
            pinned("Float or Integer"),
        ),
        (
            "MATCH (n:Person) RETURN percentileCont(n.age, 0.5) OR true AS c",
            pinned("Float"),
        ),
        // The arithmetic and argument-decided embeddings over an
        // aggregate keep its type.
        ("RETURN count(*) + 1 OR true AS c", pinned("Integer")),
        ("RETURN head([count(*)]) OR true AS c", pinned("Integer")),
        // The collect aggregate is the list rule's: the coercion
        // sentence, never `was List`.
        (
            "MATCH (n:Person) RETURN collect(n) OR true AS c",
            "Coercion of list to boolean is not allowed. Please use `NOT isEmpty(...)` instead."
                .to_string(),
        ),
        // Carried through a WITH binding, into the tail WHERE.
        (
            "MATCH (n:Person) WITH count(*) AS c WHERE c OR true RETURN c",
            pinned("Integer"),
        ),
        (
            "MATCH (n:Person) WITH collect(n) AS xs WHERE xs RETURN xs",
            "Coercion of list to boolean is not allowed. Please use `NOT isEmpty(...)` instead."
                .to_string(),
        ),
        (
            "MATCH (n:Person) WITH sum(n.age) AS s WHERE s OR true RETURN s",
            pinned("Float, Integer or Duration"),
        ),
        // A CASE WHEN condition over an aggregate, inside the projection
        // item that embeds it.
        (
            "MATCH (n:Person) RETURN CASE WHEN count(*) THEN 'a' ELSE 'b' END AS c",
            pinned("Integer"),
        ),
        // A subquery body's projection item rejects the same way.
        (
            "CALL { MATCH (n:Person) RETURN count(*) OR true AS x } RETURN x",
            pinned("Integer"),
        ),
    ] {
        let err = refused_literal(&mut conn, statement).to_string();
        assert!(
            err.contains(&want),
            "`{statement}` must carry `{want}`, got {err}"
        );
    }
    // The stays-green side: min/max keep the fold's answers, a bare
    // aggregate projection is no boolean position, and a comparison or
    // null test around one is boolean.
    assert_eq!(
        scalar_one(
            &mut conn,
            "MATCH (n:Person) RETURN (min(n.age) OR true) AS v"
        ),
        Value::Bool(true)
    );
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n:Person) RETURN count(*) AS v"),
        Value::Int(1)
    );
    assert_eq!(
        scalar_one(
            &mut conn,
            "MATCH (n:Person) RETURN (count(*) > 1) OR true AS v"
        ),
        Value::Bool(true)
    );
    assert_eq!(
        scalar_one(
            &mut conn,
            "MATCH (n:Person) RETURN count(*) IS NULL OR true AS v"
        ),
        Value::Bool(true)
    );
    // A malformed aggregate call answers its own arity rejection first,
    // never the boolean mismatch its kind's return would raise (live
    // 2026.10.2: `Insufficient parameters for function 'percentileDisc'`;
    // the engine's own contract sentence under its recorded class), also
    // beside an absorbing constant, where the eval-site check the fold
    // never runs used to let the query answer.
    for (statement, want) in [
        (
            "MATCH (n:Person) RETURN percentileDisc(n.age) OR true AS c",
            "TypeError: percentile needs two arguments",
        ),
        (
            "MATCH (n:Person) RETURN percentileDisc(n.age, 0.5, 1) OR true AS c",
            "TypeError: percentile needs two arguments",
        ),
        (
            "MATCH (n:Person) RETURN false AND percentileCont(n.age) AS c",
            "TypeError: percentile needs two arguments",
        ),
    ] {
        let err = refused_literal(&mut conn, statement).to_string();
        assert!(err.contains(want), "`{statement}`: {err}");
    }
    // The WHERE placements keep the aggregation rules' own answer (the
    // reference engine's first answer there too, probed 2026-12-05).
    for (statement, want) in [
        (
            "MATCH (n:Person) WHERE count(*) OR true RETURN n",
            "aggregations are not allowed in WHERE",
        ),
        (
            "MATCH (n:Person) WHERE n.age > 1 OR count(*) > 1 RETURN n",
            "aggregations are not allowed in WHERE",
        ),
    ] {
        let err = refused_literal(&mut conn, statement).to_string();
        assert!(err.contains(want), "`{statement}`: {err}");
    }
}
