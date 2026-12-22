//! The vector-SEARCH fixture family: the spelling perturbations one search
//! is asserted under (plain, a `$param` query, the filtered form), the shared
//! query value, the `(id, score)` answer readers, and the cached-path
//! differential step. A statement fixture, not a plan probe — `common::plan`
//! owns the plan-tree readers.

use std::collections::BTreeMap;

use relate::Value;

/// The fixture corpus's dimension: the one width the index DDL, the
/// population and the query coordinates all carry.
pub const FIXTURE_DIM: usize = 4;

/// The query coordinates, held once: the same numbers build the bound
/// parameter and the inline Cypher list, so the spellings cannot drift.
const COORDS: [f64; FIXTURE_DIM] = [1.0, 0.5, 0.0, 0.25];

/// The population's per-coordinate Cypher expressions, one per
/// [`FIXTURE_DIM`] so the carrier width cannot drift from the query's.
const FIXTURE_EXPRS: [&str; FIXTURE_DIM] = [
    "toFloat(i % 5) / 4.0",
    "0.5",
    "toFloat(i % 3) / 2.0",
    "0.25",
];

/// The one `CREATE VECTOR INDEX idx_{label}` DDL the vector-path fixtures
/// build at [`FIXTURE_DIM`].
pub fn index_ddl(label: &str, quantization: Option<&str>) -> String {
    index_ddl_for(label, FIXTURE_DIM, quantization)
}

/// [`index_ddl`] at an explicit dimension: cosine, `WITH [n.grp]`, and an
/// optional quantization type (absent keeps the DDL default, BINARY). The one
/// DDL spelling every vector fixture — the fixed-width path suites and the
/// dimension-parameterized scan suites — builds.
pub fn index_ddl_for(label: &str, dim: usize, quantization: Option<&str>) -> String {
    index_ddl_on(
        &format!("(n:{label})"),
        &format!("idx_{label}"),
        "(n.emb) WITH [n.grp]",
        dim,
        quantization,
    )
}

/// The config block's one home: `CREATE VECTOR INDEX {name} FOR {target} ON
/// {on}` at `dim` dimensions, cosine, with the optional quantization type.
/// `on` is the property list with any `WITH` clause, e.g. `(n.emb)`. The form
/// for a target the label-shaped [`index_ddl_for`] cannot name, such as a
/// relationship pattern.
pub fn index_ddl_on(
    target: &str,
    name: &str,
    on: &str,
    dim: usize,
    quantization: Option<&str>,
) -> String {
    let quantization = quantization
        .map(|q| format!(", `vector.quantization.type`: '{q}'"))
        .unwrap_or_default();
    format!(
        "CREATE VECTOR INDEX {name} FOR {target} ON {on} \
         OPTIONS {{indexConfig: {{`vector.dimensions`: {dim}, \
         `vector.similarity_function`: 'cosine'{quantization}}}}}"
    )
}

/// The fixture population: 20 `:L` carriers with [`FIXTURE_DIM`]-dimension
/// FLOAT32 vectors and a two-valued `grp`, the corpus every path fixture
/// searches.
pub fn populate(c: &mut relate::Connection, label: &str) {
    insert_carriers(c, label, &FIXTURE_EXPRS.join(", "), FIXTURE_DIM, 20);
}

/// A `count`-carrier population at an explicit dimension: one coordinate
/// expression per dimension (an odd multiplier and offset per column, so the
/// columns differ and exact ties stay dense), a two-valued `grp`, and an `id`
/// equal to the row's index. The one population builder the
/// dimension-parameterized scan suites use.
pub fn populate_dim(c: &mut relate::Connection, label: &str, dim: usize, count: usize) {
    let coords: Vec<String> = (0..dim)
        .map(|k| format!("toFloat((i * {} + {}) % 17) / 16.0", 2 * k + 1, k))
        .collect();
    insert_carriers(c, label, &coords.join(", "), dim, count);
}

/// The one population `CREATE`: `count` `:L` carriers shaped as `id`, `grp`
/// and `emb` from the caller's joined coordinate expressions. A zero count is
/// unrepresentable in one `UNWIND` range, so it fails loudly instead of
/// fabricating one carrier.
fn insert_carriers(
    c: &mut relate::Connection,
    label: &str,
    coords: &str,
    dim: usize,
    count: usize,
) {
    assert!(
        count > 0,
        "a vector fixture population needs at least one carrier"
    );
    c.query(&format!(
        "UNWIND range(0, {}) AS i CREATE (:{label} {{id: i, grp: i % 2, \
         emb: vector([{coords}], {dim}, FLOAT32)}})",
        count - 1
    ))
    .unwrap();
}

/// The one SEARCH statement skeleton: `operand` is the query vector or its
/// `$param` binding, `filter` the optional post-`FOR` predicate, `limit` the
/// window. The PROFILE decision is the named constructors' (`profile_statement`
/// on `search_with`), never this signature's.
fn search_statement(label: &str, operand: &str, filter: &str, limit: usize) -> String {
    format!(
        "MATCH (n:{label}) SEARCH n IN (VECTOR INDEX idx_{label} \
         FOR {operand}{filter} LIMIT {limit}) SCORE AS s RETURN n.id AS id, s"
    )
}

/// `statement` with the `PROFILE` prefix: the one spelling of the profiling
/// mode at the call site that wants it.
fn profile_statement(statement: String) -> String {
    format!("PROFILE {statement}")
}

/// One plain (unprofiled) search over `idx_{label}` at an explicit limit.
pub fn search_with(label: &str, operand: &str, filter: &str, limit: usize) -> String {
    search_statement(label, operand, filter, limit)
}

/// [`search_with`] with the `PROFILE` prefix.
pub fn profile_search_with(label: &str, operand: &str, filter: &str, limit: usize) -> String {
    profile_statement(search_statement(label, operand, filter, limit))
}

/// The one search over `idx_{label}` at the fixture's `LIMIT 5`.
fn search_statement_at_five(label: &str, operand: &str, filter: &str) -> String {
    search_statement(label, operand, filter, 5)
}

/// The one search over `idx_{label}`: the shared [`COORDS`] query at
/// `LIMIT 5`, unprofiled.
pub fn plain_search(label: &str) -> String {
    search_statement_at_five(label, &format!("{COORDS:?}"), "")
}

/// [`plain_search`] with the `PROFILE` prefix.
pub fn plain_profile_search(label: &str) -> String {
    profile_statement(plain_search(label))
}

/// The three spellings of one vector search over `idx_{label}` — plain, a
/// `$param` query, and the filtered form — with the shared query value. One
/// fixture, so a fourth perturbation reaches every companion suite.
pub fn search_perturbations(label: &str) -> ([String; 3], Value) {
    let coords = format!("{COORDS:?}");
    let spellings = [
        profile_search_with(label, &coords, "", 5),
        profile_search_with(label, "$q", "", 5),
        profile_search_with(label, &coords, " WHERE n.grp = 1", 5),
    ];
    let q = super::values::floats(&COORDS);
    (spellings, q)
}

/// The expected PROFILE count of an exact `Value`-sweep scan.
pub fn value_scan() -> relate::VectorScanCounters {
    relate::VectorScanCounters {
        value_scan: 1,
        ..Default::default()
    }
}

/// The expected PROFILE count of a companion-served scan.
pub fn companion_scan() -> relate::VectorScanCounters {
    relate::VectorScanCounters {
        companion: 1,
        ..Default::default()
    }
}

/// The `(id, score bits)` rows a vector SEARCH returns, in answer order —
/// the vector suites' one answer reader, so the row shape and the panic
/// text live once.
pub fn answer(
    c: &mut relate::Connection,
    statement: &str,
    p: &BTreeMap<String, relate::Value>,
) -> Vec<(i64, u64)> {
    super::rows::answer_bits(c, statement, p)
}

/// The exact `Value` scan's answer at `c`'s snapshot: an unrelated
/// uncommitted write makes the cached serve path (the companion) decline,
/// then the transaction rolls back. The oracle every differential suite
/// compares a cached answer against.
pub fn declined_answer(
    c: &mut relate::Connection,
    statement: &str,
    p: &BTreeMap<String, relate::Value>,
) -> Vec<(i64, u64)> {
    super::rows::declined_answer_bits(c, statement, p, "Scratch")
}

/// One cached-path differential step at walk `step`, window `k`: the
/// unfiltered and the filtered answer must equal the exact `Value` scan's,
/// for query `q` and filter value `g`. The one loop both cached-path suites
/// run; `step` names the write-walk iteration a failure came from.
pub fn assert_paths_agree(
    c: &mut relate::Connection,
    unfiltered: &str,
    filtered: &str,
    q: &Value,
    g: &Value,
    step: usize,
    k: i64,
) {
    let un = super::values::params(&[("q", q.clone()), ("k", Value::Int(k))]);
    let got = answer(c, unfiltered, &un);
    let want = declined_answer(c, unfiltered, &un);
    assert!(
        answers_agree_within_bound(&got, &want),
        "unfiltered step={step} k={k}: {got:?} vs {want:?}"
    );
    let fi = super::values::params(&[("q", q.clone()), ("k", Value::Int(k)), ("g", g.clone())]);
    let got = answer(c, filtered, &fi);
    let want = declined_answer(c, filtered, &fi);
    assert!(
        answers_agree_within_bound(&got, &want),
        "filtered step={step} k={k}: {got:?} vs {want:?}"
    );
}

/// ADR-0842: the largest difference between the companion's exact rerank
/// score and the f32-accumulated bulk-scan score (the aarch64 f16-query
/// bound; the f32 path is within 1e-5).
pub const SCAN_SCORE_BOUND: f64 = 1e-4;

/// One score pair agrees within [`SCAN_SCORE_BOUND`] — the score half of the
/// ADR-0842 differential oracle.
pub fn score_within_bound(a_bits: u64, b_bits: u64) -> bool {
    (f64::from_bits(a_bits) - f64::from_bits(b_bits)).abs() <= SCAN_SCORE_BOUND
}

/// Two `(id, score bits)` answers agree when they cover the same id set and
/// every id's score is within [`SCAN_SCORE_BOUND`]. The order is not compared:
/// ADR-0842 permits reordering of candidates whose scores differ by less than
/// the bound (the companion's exact score vs the sweep's bounded one).
pub fn answers_agree_within_bound(a: &[(i64, u64)], b: &[(i64, u64)]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let left: std::collections::BTreeMap<i64, u64> = a.iter().copied().collect();
    let right: std::collections::BTreeMap<i64, u64> = b.iter().copied().collect();
    left.len() == right.len()
        && left
            .iter()
            .all(|(id, &sa)| right.get(id).is_some_and(|&sb| score_within_bound(sa, sb)))
}
