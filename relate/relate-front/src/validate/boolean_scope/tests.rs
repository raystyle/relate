//! The scope-ordered boolean-position pass's pins: every sentence the
//! reference engine reports for a binding-decided operand (probed live
//! 2026.10.2), and the shapes the pass admits or defers — the runtime's
//! and other rules' to answer.
use super::*;

fn check(query: &str) -> Result<(), EngineError> {
    let stmt = relate_parser::parse(query).unwrap_or_else(|error| panic!("`{query}`: {error}"));
    validate_scoped_boolean_positions(&stmt, PreviewFeatures::none())
}

fn rejection(query: &str) -> EngineError {
    check(query).expect_err(&format!("`{query}` must be rejected at compile time"))
}

fn sentence(query: &str) -> String {
    rejection(query).to_string()
}

/// The `*`/`/` signature spelling, hand-spelled (a pin never composes
/// its expectation from the production helper it pins).
const THREE: &str = "Float, Integer or Duration";
/// The list-coercion sentence the boolean positions answer for every
/// list-shaped operand (ADR-0789's own spelling, live 2026.10.2).
const LIST_COERCION: &str =
    "SyntaxError: Coercion of list to boolean is not allowed. Please use `NOT isEmpty(...)` instead.";

/// The `-` signature spelling, hand-spelled the same way.
const EIGHT: &str = "Float, Integer, Duration, Date, Time, LocalTime, LocalDateTime or DateTime";

/// The property-domain candidates enumeration, hand-spelled the same
/// way: the reference's `was` spelling for a `collect()` over a
/// property read.
const PROPERTY_DOMAIN_CANDIDATES: &str =
    "List<Boolean>, List<Float>, List<Integer>, List<Number>, \
                      List<Point>, List<String>, List<Duration>, List<Date>, \
                      List<Time>, List<LocalTime>, List<LocalDateTime>, \
                      List<DateTime>, List<Vector>, List<List<Boolean>>, \
                      List<List<Float>>, List<List<Integer>>, List<List<Number>>, \
                      List<List<Point>>, List<List<String>>, List<List<Duration>>, \
                      List<List<Date>>, List<List<Time>>, List<List<LocalTime>>, \
                      List<List<LocalDateTime>> or List<List<DateTime>>";

/// One rejection row: the reference's own `Type mismatch` sentence for
/// the query, expected kind and `was` spelling.
fn mismatch(query: &str, expected: &str, was: &str) {
    assert_eq!(
        sentence(query),
        format!("InvalidArgumentType: Type mismatch: expected {expected} but was {was}"),
        "`{query}`"
    );
}

/// [`mismatch`]' boolean-position row — the expected kind is Boolean.
fn boolean_mismatch(query: &str, was: &str) {
    mismatch(query, "Boolean", was);
}

/// The stays-green side: every query must keep the runtime's (or
/// another rule's own) answer, so the pass defers.
fn stays_green(queries: &[&str]) {
    for query in queries {
        check(query).unwrap_or_else(|error| panic!("`{query}` must stay green: {error}"));
    }
}

/// The binding-decided shapes the live probes verified (2026.10.2):
/// a projection's, an UNWIND element's, a pattern binding's, a
/// subquery export's, each with the reference's own sentence.
#[test]
fn binding_decided_boolean_positions_reject_with_live_sentences() {
    for (query, expected) in [
        (
            "WITH 1 AS x WHERE x RETURN x",
            "InvalidArgumentType: Type mismatch: expected Boolean but was Integer",
        ),
        (
            "WITH 1 AS x WITH x AS y WHERE y RETURN y",
            "InvalidArgumentType: Type mismatch: expected Boolean but was Integer",
        ),
        (
            "WITH date('2024-01-01') AS d WHERE d RETURN d",
            "InvalidArgumentType: Type mismatch: expected Boolean but was Date",
        ),
        (
            "MATCH (n) WITH n AS x WHERE x RETURN x",
            "InvalidArgumentType: Type mismatch: expected Boolean but was Node",
        ),
        (
            "MATCH (n) WHERE n RETURN n",
            "InvalidArgumentType: Type mismatch: expected Boolean but was Node",
        ),
        // A binding outside the arithmetic lattice surfaces the
        // operand error (probed 2026.10.2: `n - 2` names `Node`).
        (
            "MATCH (n) WHERE n - 2 RETURN n",
            "InvalidArgumentType: Type mismatch: expected Float, Integer, Duration, Date, Time, LocalTime, LocalDateTime or DateTime but was Node",
        ),
        (
            "UNWIND [1] AS x WITH x AS y WHERE y RETURN y",
            "InvalidArgumentType: Type mismatch: expected Boolean but was Integer",
        ),
        (
            "CALL { RETURN 1 AS x } WITH x AS y WHERE y RETURN y",
            "InvalidArgumentType: Type mismatch: expected Boolean but was Integer",
        ),
        // The operators and predicate slots over a binding, and the
        // arithmetic a binding feeds.
        (
            "WITH 1 AS x WHERE NOT x RETURN x",
            "InvalidArgumentType: Type mismatch: expected Boolean but was Integer",
        ),
        (
            "WITH 1 AS x WHERE x AND true RETURN x",
            "InvalidArgumentType: Type mismatch: expected Boolean but was Integer",
        ),
        (
            "WITH 1 AS x RETURN CASE WHEN x THEN 'a' ELSE 'b' END AS c",
            "InvalidArgumentType: Type mismatch: expected Boolean but was Integer",
        ),
        (
            "WITH 1 AS x RETURN ALL(y IN [1] WHERE x) AS c",
            "InvalidArgumentType: Type mismatch: expected Boolean but was Integer",
        ),
        (
            "WITH 1 AS x RETURN [y IN [1] WHERE x | y] AS c",
            "InvalidArgumentType: Type mismatch: expected Boolean but was Integer",
        ),
        (
            "WITH 1 AS x MATCH (n WHERE x) RETURN n",
            "InvalidArgumentType: Type mismatch: expected Boolean but was Integer",
        ),
        (
            "WITH 1 AS x WHERE x + 1 RETURN x",
            "InvalidArgumentType: Type mismatch: expected Boolean but was Integer",
        ),
        (
            "WITH n.x - n.y AS d WHERE d RETURN d",
            "InvalidArgumentType: Type mismatch: expected Boolean but was Float, Integer, Duration, Date, Time, LocalTime, LocalDateTime or DateTime",
        ),
        // A list binding answers the list rule's binding arm — the
        // coercion sentence, however the list arrived (probed
        // 2026.10.2: a projected list literal and a var-length
        // relationship variable alike).
        (
            "WITH [1] AS xs WHERE xs RETURN xs",
            "SyntaxError: Coercion of list to boolean is not allowed. Please use `NOT isEmpty(...)` instead.",
        ),
        (
            "MATCH ()-[r*1..2]->() WITH r AS x WHERE x RETURN x",
            "SyntaxError: Coercion of list to boolean is not allowed. Please use `NOT isEmpty(...)` instead.",
        ),
        (
            "WITH [1] AS xs RETURN xs AND true AS c",
            "SyntaxError: Coercion of list to boolean is not allowed. Please use `NOT isEmpty(...)` instead.",
        ),
        (
            "WITH [1] AS xs RETURN all(x IN [1, 2] WHERE xs) AS c",
            "SyntaxError: Coercion of list to boolean is not allowed. Please use `NOT isEmpty(...)` instead.",
        ),
    ] {
        assert_eq!(sentence(query), expected, "`{query}`");
    }
}

/// A projection item's aggregating boolean operands are typed during
/// semantic analysis (live 2026.10.2, probed 2026-12-05): the
/// aggregate kind's return names the mismatch — `count` an Integer,
/// `sum`/`avg` the temporal-numbers union, `collect` the list
/// rule's coercion sentence, `percentileDisc` the numeric union —
/// in a `RETURN` and a `WITH` item alike, and the projected type
/// carries into the WITH's tail `WHERE` through its binding.
#[test]
fn projection_item_aggregating_boolean_operands_reject_with_live_sentences() {
    for query in [
        "MATCH (n) RETURN count(*) OR true AS c",
        "MATCH (n) RETURN count(n) AND false AS c",
        "MATCH (n) RETURN count(DISTINCT n) XOR true AS c",
        "MATCH (n) WITH count(*) OR true AS x RETURN x",
    ] {
        boolean_mismatch(query, "Integer");
    }
    boolean_mismatch("MATCH (n) RETURN sum(n.age) OR true AS c", THREE);
    boolean_mismatch(
        "MATCH (n) WITH sum(n.age) AS s WHERE s OR true RETURN s",
        THREE,
    );
    boolean_mismatch(
        "MATCH (n) RETURN percentileDisc(n.age, 1) OR true AS c",
        "Float or Integer",
    );
    for query in [
        "MATCH (n) RETURN collect(n) OR true AS c",
        "MATCH (n) WITH collect(n) AS xs WHERE xs RETURN xs",
        // The candidates listing over a property read is a list the
        // same way (live 2026.10.2, probed 2026-12-07).
        "MATCH (n) WITH collect(n.x) AS c WHERE c RETURN c",
    ] {
        assert_eq!(sentence(query), LIST_COERCION, "`{query}`");
    }
}

/// The stays-green side: `min`/`max` stay per-row (the reference
/// answers them per row too), a bare aggregate projection is no
/// boolean position, a comparison or null test around one is
/// boolean, and the positions the aggregation-placement rules own
/// keep their own answers — this pass defers (a `WHERE` aggregate,
/// bare or nested in the predicate's comparisons), so the planner's
/// aggregation rejection is never masked.
#[test]
fn aggregate_positions_the_reference_leaves_alone_keep_their_answers() {
    stays_green(&[
        "MATCH (n) RETURN min(n.age) OR true AS c",
        "MATCH (n) RETURN max(n.age) AND false AS c",
        "MATCH (n) RETURN count(*) AS c",
        "MATCH (n) RETURN (count(*) > 1) OR true AS c",
        "MATCH (n) RETURN count(*) IS NULL OR true AS c",
        "MATCH (n:Person) WHERE count(*) OR true RETURN n",
        "MATCH (n:Person) WHERE n.age > 1 OR count(*) > 1 RETURN n",
    ]);
}

/// The controls: an undecided binding keeps the runtime's answer, a
/// boolean binding is admitted, a literal spelling keeps the
/// planner's own rejection, and an expression-local binder's
/// variable never borrows its clause-scope twin's type.
#[test]
fn undecided_and_admitted_bindings_keep_their_answers() {
    stays_green(&[
        "WITH n.x AS v WHERE v RETURN v",
        "MATCH (n) WHERE n.name RETURN n",
        // The alias-carried property read is boolean-admitted (a
        // property can hold a boolean — live 2026.10.2).
        "MATCH (n) WITH n.x AS v WHERE v RETURN v",
        "UNWIND [1, 'a'] AS x WITH x AS y WHERE y RETURN y",
        "UNWIND $l AS x WITH x AS y WHERE y RETURN y",
        "WITH true AS b WHERE b RETURN b",
        "WITH null AS z WHERE z RETURN z",
        "WITH 1 AS x WHERE $p RETURN x",
        "WITH 1 AS x MATCH (n) WHERE n.x RETURN n",
        // The quantifier's own variable shadows the clause-scope
        // twin inside its body.
        "WITH 1 AS p RETURN any(p IN ['a'] WHERE p) AS c",
        // A list comprehension's binder shadows the same way — the
        // clause-scope binder-shadow gap is untouched by the
        // comprehension's element typing (the arm's layer is
        // expression-local; the scope walk never types the bound
        // name).
        "WITH 1 AS p RETURN [p IN ['a'] | p * 2] AS c",
        // A map comprehension's binders shadow the same way — the
        // one binder-table derivation (the map comprehension's
        // value binder was missing from the hand-spelled shadow set
        // this change first carried).
        "WITH 1 AS p RETURN {k : p IN {x: 1} WHERE p | k : p} AS c",
        // A literal spelling is the planner's, never this pass's.
        "WITH 1 AS x WHERE 1 RETURN x",
        "MATCH (n WHERE 1) RETURN n",
        "RETURN CASE WHEN 1 THEN 'a' ELSE 'b' END AS c",
    ]);
}

/// Arithmetic operands are typed at every node, not only in a
/// boolean position (ADR-0788, live 2026.10.1): a binding-decided,
/// literal or typed-builtin operand no pair admits is the
/// reference's own sentence, in a projection, a `SET` value, a
/// comprehension or a `CASE` branch alike.
#[test]
fn arithmetic_operands_are_typed_wherever_written() {
    for (query, expected, was) in [
        (
            "WITH 'a' AS s RETURN s * 9223372036854775807 * 2 AS r",
            THREE,
            "String",
        ),
        ("WITH 'a' AS s RETURN 2 * s AS r", THREE, "String"),
        ("WITH 'a' AS s RETURN s - 2 AS r", EIGHT, "String"),
        (
            "WITH 'a' AS s RETURN s % 2 AS r",
            "Float or Integer",
            "String",
        ),
        ("WITH 'a' AS s RETURN s ^ 2 AS r", "Float", "String"),
        ("WITH true AS s RETURN s / 2 AS r", THREE, "Boolean"),
        ("WITH [1] AS s RETURN s * 2 AS r", THREE, "List<Integer>"),
        ("UNWIND ['a'] AS x RETURN x * 2 AS r", THREE, "String"),
        ("MATCH (n) RETURN n * 2 AS r", THREE, "Node"),
        ("RETURN toString(1) * 2 AS r", THREE, "String"),
        (
            "RETURN duration('P1D') * duration('P1D') AS r",
            "Float or Integer",
            "Duration",
        ),
        ("RETURN 2 - date() AS r", "Float or Integer", "Date"),
        ("RETURN null * 'a' AS r", THREE, "String"),
        ("MATCH (n) SET n.x = 'a' * 2", THREE, "String"),
        ("RETURN [x IN [1] | 'a' * 2] AS r", THREE, "String"),
        (
            "RETURN CASE WHEN true THEN 'a' * 2 END AS r",
            THREE,
            "String",
        ),
        (
            "CALL { WITH 'a' AS s RETURN s * 2 AS r } RETURN r",
            THREE,
            "String",
        ),
    ] {
        mismatch(query, expected, was);
    }
}

/// A subscript over a uniformly typed list reads its element (a
/// slice the list), whatever the index, and a projection item types
/// its aggregates' returns — `collect` decorated with its argument's
/// kind (ADR-0789, live 2026.10.1), and over a property read the
/// twenty-five-candidate listing, direct and alias-carried alike
/// (ADR-0803, live 2026.10.2), while an unknown base, a parameter
/// and expressions over properties keep `List<T>`.
#[test]
fn list_elements_and_projection_aggregates_are_typed_operands() {
    for (query, expected, was) in [
        ("WITH ['a'] AS l RETURN l[0] * 2 AS r", THREE, "String"),
        ("RETURN ['a'][0] * 2 AS r", THREE, "String"),
        ("RETURN ['a'][5] * 2 AS r", THREE, "String"),
        ("RETURN ['a'][-1] * 2 AS r", THREE, "String"),
        (
            "WITH ['a'] AS l, 0 AS i RETURN l[i] * 2 AS r",
            THREE,
            "String",
        ),
        ("RETURN 2 * [[1]][0] AS r", THREE, "List<Integer>"),
        (
            "RETURN [['a']][0][0] % 2 AS r",
            "Float or Integer",
            "String",
        ),
        ("RETURN ['a'][0..1] * 2 AS r", THREE, "List<String>"),
        ("RETURN [date()][0] / 2 AS r", THREE, "Date"),
        ("RETURN [1][0] ^ 'a' AS r", "Float", "String"),
        ("RETURN collect(1) * 2 AS r", THREE, "List<Integer>"),
        (
            "RETURN collect(DISTINCT 'a') / 2 AS r",
            THREE,
            "List<String>",
        ),
        ("RETURN 2 * collect(1) AS r", THREE, "List<Integer>"),
        ("RETURN collect(null) * 2 AS r", THREE, "List<T>"),
        ("MATCH (n) RETURN collect(n) * 2 AS r", THREE, "List<Node>"),
        // A `collect` over a property read lists the property
        // domain's candidates (ADR-0803, live 2026.10.2): the direct
        // read, an alias carrying it, a relationship base, and the
        // alias-carried collect itself — every operator's own
        // signature against the one listing.
        (
            "MATCH (n) RETURN collect(n.x) * 2 AS r",
            THREE,
            PROPERTY_DOMAIN_CANDIDATES,
        ),
        (
            "MATCH (n) WITH n.x AS v RETURN collect(v) * 2 AS r",
            THREE,
            PROPERTY_DOMAIN_CANDIDATES,
        ),
        (
            "MATCH ()-[r]->() RETURN collect(r.x) * 2 AS r",
            THREE,
            PROPERTY_DOMAIN_CANDIDATES,
        ),
        (
            "MATCH (n) WITH collect(n.x) AS c RETURN c * 2 AS r",
            THREE,
            PROPERTY_DOMAIN_CANDIDATES,
        ),
        (
            "MATCH (n) RETURN collect(n.x) - 2 AS r",
            EIGHT,
            PROPERTY_DOMAIN_CANDIDATES,
        ),
        // The keepers: a parameter and expressions built from
        // property reads keep `List<T>` (the reference's own
        // expression inference is ADR-0803's recorded residual).
        ("RETURN collect($p) * 2 AS r", THREE, "List<T>"),
        (
            "MATCH (n) RETURN collect(n.x + 'a') * 2 AS r",
            THREE,
            "List<T>",
        ),
        (
            "MATCH (n) RETURN collect(coalesce(n.x, 'a')) * 2 AS r",
            THREE,
            "List<T>",
        ),
        ("RETURN count(*) * 'a' AS r", THREE, "String"),
        ("RETURN max(1) * 'a' AS r", THREE, "String"),
        ("RETURN collect('a')[0] * 2 AS r", THREE, "String"),
        // A single-member union element is its member's kind (live
        // 2026.10.2: `collect(1 * 2)` is a `List<Integer>`).
        ("RETURN collect(1 * 2) * 2 AS r", THREE, "List<Integer>"),
        ("RETURN [1 * 2][0] * 's' AS r", THREE, "String"),
        ("WITH collect(1) * 2 AS x RETURN x", THREE, "List<Integer>"),
        (
            "RETURN CASE WHEN true THEN collect(1) * 2 END AS r",
            THREE,
            "List<Integer>",
        ),
    ] {
        mismatch(query, expected, was);
    }
}

/// A subscript reading a list is a list in a boolean position, one
/// reading a scalar the scalar (ADR-0789, live 2026.10.1).
#[test]
fn a_typed_list_read_in_a_boolean_position_names_its_type() {
    for query in [
        "RETURN [[1]][0] OR true AS r",
        "RETURN [1][0..1] OR true AS r",
        "WITH [[1]] AS l RETURN l[0] OR true AS r",
        "RETURN head([[1]]) OR true AS r",
    ] {
        assert!(
            sentence(query).contains("Coercion of list to boolean"),
            "`{query}`"
        );
    }
    for (query, was) in [
        ("WITH [1] AS l WHERE l[0] RETURN 1 AS r", "Integer"),
        ("RETURN ['a'][0] AND true AS r", "String"),
        ("RETURN collect(1)[0] OR true AS r", "Integer"),
    ] {
        boolean_mismatch(query, was);
    }
}

/// The element-typed reads beyond the list kinds (live 2026.10.2,
/// probed 2026-12-07): a map literal's constant-key entry — the
/// `['k']` subscript and the `.k` property spelling, inline,
/// alias-carried, and through a `WITH` that re-binds a LOAD CSV row
/// name to a map literal — a comprehension's element, `tail`'s
/// element-decorated return, and `keys`' declared `List<String>`
/// (value-independent: an unknown map argument types the same).
/// Each names its kind in the arithmetic operand error, whatever
/// the row count.
#[test]
fn map_key_comprehension_and_tail_reads_are_typed_operands() {
    for (query, expected, was) in [
        ("RETURN {k: 'a'}['k'] * 2 AS r", THREE, "String"),
        ("RETURN {k: 'a'}.k * 2 AS r", THREE, "String"),
        ("WITH {k: 'a'} AS m RETURN m['k'] * 2 AS r", THREE, "String"),
        ("WITH {k: 'a'} AS m RETURN m.k * 2 AS r", THREE, "String"),
        (
            "LOAD CSV WITH HEADERS FROM 'file:///a.csv' AS row WITH {a: 'x'} AS row RETURN row.a / 2 AS r",
            THREE,
            "String",
        ),
        ("RETURN {k: date('2024-01-01')}['k'] - 2 AS r", "Duration", "Integer"),
        ("RETURN [x IN ['a'] | x][0] * 2 AS r", THREE, "String"),
        ("RETURN [x IN [1] | x * 2][0] * 's' AS r", THREE, "String"),
        (
            "RETURN [x IN ['a'] | x][0..1] * 2 AS r",
            THREE,
            "List<String>",
        ),
        ("RETURN tail(['a', 'b'])[0] * 2 AS r", THREE, "String"),
        ("RETURN keys({a: 1})[0] * 2 AS r", THREE, "String"),
        ("WITH {a: 1} AS m RETURN keys(m)[0] * 2 AS r", THREE, "String"),
    ] {
        mismatch(query, expected, was);
    }
}

/// The typed reads in a boolean position name their kind (live
/// 2026.10.2, probed 2026-12-07): a map-literal key read and a
/// comprehension's element read.
#[test]
fn a_typed_map_key_or_comprehension_read_in_a_boolean_position_names_its_type() {
    for (query, was) in [
        ("RETURN {k: 'a'}['k'] OR true AS r", "String"),
        ("RETURN {k: 'a'}.k AND true AS r", "String"),
        ("RETURN [x IN ['a'] | x][0] AND true AS r", "String"),
        (
            "RETURN [x IN [1, 2] WHERE x > 1][0] OR true AS r",
            "Integer",
        ),
        ("RETURN tail(['a'])[0] OR true AS r", "String"),
    ] {
        boolean_mismatch(query, was);
    }
}

/// The arithmetic stays-green side: `+` (also concatenation and
/// append), an undecided operand (a property, a parameter, a
/// heterogeneous element, a mixed `UNWIND`), a numeric
/// aggregate, a malformed aggregate (its arity rejection is first)
/// and an aggregate outside a projection keep the runtime's answer.
#[test]
fn undecided_arithmetic_operands_keep_their_answers() {
    stays_green(&[
        "WITH 'a' AS s RETURN s + 2 AS r",
        // A map-literal key read whose entry pairs validly: typed
        // now, and green because the arithmetic is valid — the
        // control that the typing is not over-broad.
        "WITH {a: 1} AS m RETURN m.a * 2 AS r",
        "RETURN $p * 2 AS r",
        "RETURN $p[0] * 2 AS r",
        "RETURN ['a', 1][0] * 2 AS r",
        "RETURN ['a', null][0] * 2 AS r",
        "RETURN [null][0] * 2 AS r",
        "RETURN ['a'][0] + 2 AS r",
        "RETURN collect(1) + 2 AS r",
        "RETURN [duration('P1D')][0] * 2 AS r",
        "UNWIND ['a', 1] AS s RETURN s * 9223372036854775807 * 2 AS r",
        "MATCH (n) RETURN count(n) * 2 AS r",
        "RETURN sum(1) * 2 AS r",
        "RETURN min('a') * 2 AS r",
        "RETURN percentileDisc(1) * 'a' AS r",
        "MATCH (n) SET n.x = collect(1) * 2",
        "WITH 2 AS x RETURN x * 2.5 - 1 AS r",
        "RETURN duration('P1D') * 2 AS r",
        // A property read itself is an unknown-but-quantifiable
        // operand and a boolean-position admission (live 2026.10.2:
        // `WITH n.x AS v RETURN v * 2` answers); the candidates
        // listing concatenates as any list and its element is the
        // runtime's.
        "MATCH (n) WITH n.x AS v RETURN v * 2 AS r",
        "MATCH (n) RETURN collect(n.x) + [1] AS r",
        "MATCH (n) RETURN collect(n.x)[0] * 2 AS r",
    ]);
}
/// A LOAD CSV row's fields are Strings (live 2026.10.1: `1 / row.field1`
/// is the compile-time `Type mismatch: expected Float or Integer but
/// was String`): a `WITH HEADERS` row's static field read and a
/// headerless row's element read both type as String, so arithmetic
/// over them is rejected before any row is read.
#[test]
fn load_csv_row_fields_type_as_strings_in_arithmetic() {
    for (query, expected) in [
        (
            "LOAD CSV WITH HEADERS FROM 'file:///a.csv' AS row RETURN 1 / row.field1 AS r",
            "Float or Integer",
        ),
        (
            "LOAD CSV WITH HEADERS FROM 'file:///a.csv' AS row RETURN row.a * 2 AS r",
            THREE,
        ),
        (
            "LOAD CSV WITH HEADERS FROM 'file:///a.csv' AS row WITH row RETURN 2 - (row.a) AS r",
            "Float or Integer",
        ),
        (
            "LOAD CSV FROM 'file:///a.csv' AS row RETURN 1 / row[0] AS r",
            "Float or Integer",
        ),
    ] {
        mismatch(query, expected, "String");
    }
}

/// What a LOAD CSV row does not decide stays green: `+` (string
/// concatenation), the row itself, a dynamic key, a function that
/// reads the field, and a `WITH` that re-binds the row name to a
/// map literal whose entry arithmetic pairs validly. A re-binding
/// to a map literal with a decided mismatching entry is the
/// map-literal rule's own rejection now (the new family's test).
#[test]
fn load_csv_row_reads_that_are_not_decided_stay_green() {
    stays_green(&[
        "LOAD CSV WITH HEADERS FROM 'file:///a.csv' AS row RETURN row.a + 1 AS r",
        "LOAD CSV WITH HEADERS FROM 'file:///a.csv' AS row RETURN toInteger(row.a) / 2 AS r",
        "LOAD CSV WITH HEADERS FROM 'file:///a.csv' AS row RETURN row['a'] / 2 AS r",
        "LOAD CSV WITH HEADERS FROM 'file:///a.csv' AS row WITH {a: 1} AS row RETURN row.a / 2 AS r",
        "LOAD CSV WITH HEADERS FROM 'file:///a.csv' AS row RETURN row / 2 AS r",
    ]);
}
