use super::super::fixtures::{
    compact, comparison, fold_base_node, mixed_node, node, or_node, predicated, row_bound, seeking,
};
use super::*;
use relate_planner::best_priced_seek;

/// The one plan-tree walk the file's end-to-end assertions share:
/// an operator match whose details carry the needle (the empty needle
/// matches any details), depth-first over the children.
fn has_op_with_needle(plan: &crate::PlanNode, op: &str, needle: &str) -> bool {
    fn walk(node: &crate::PlanNode, op: &str, needle: &str) -> bool {
        if node.operator == op && node.details.contains(needle) {
            return true;
        }
        node.children.iter().any(|c| walk(c, op, needle))
    }
    walk(plan, op, needle)
}

/// The anchored-equality point read (ADR-0486): the folded map's
/// indexed pair narrates `NodeIndexSeek`, the line naming the index
/// and the predicate with the bound as spelled, the count the
/// equality hit count.
#[test]
fn the_indexed_point_read_narrates_node_index_seek() {
    let stats = seeking(
        &[("Person", 2)],
        &[("Person", "name", 1)],
        &[],
        BTreeMap::new(),
    );
    let person = predicated(Some("n"), "Person", "name", Expr::String("Ada".into()));
    let patterns = [compact(vec![person], Vec::new())];
    let seek = index_seek(&patterns, None, &stats).expect("the indexed point read seeks");
    assert_eq!(seek.operator, "NodeIndexSeek");
    assert_eq!(seek.line, "RANGE INDEX n:Person(name) WHERE name = 'Ada'");
    assert_eq!(seek.rows, Some(1));
    // An anonymous point read names no variable in the line.
    let anon = predicated(None, "Person", "name", Expr::Int(7));
    let anon_patterns = [compact(vec![anon], Vec::new())];
    let seek = index_seek(&anon_patterns, None, &stats).expect("the pair is indexed");
    assert_eq!(
        seek.line, "RANGE INDEX :Person(name) WHERE name = 7",
        "an anonymous start element names no variable"
    );
}

/// The v1 comparison window (ADR-0486): a servable comparison
/// conjunct narrates `NodeIndexSeekByRange` with the mirrored op and
/// the bound as spelled — `$param` for a parameter, the literal's
/// text otherwise — and the minimum count across servable conjuncts.
#[test]
fn the_range_window_narrates_node_index_seek_by_range() {
    let stats = seeking(
        &[("User", 10)],
        &[],
        &[("User", "age", 5), ("User", "score", 8)],
        BTreeMap::from([("p".to_string(), crate::Value::Int(3))]),
    );
    let patterns = [compact(vec![node(Some("n"), &["User"])], Vec::new())];
    // `n.age > 5`: the property-side op, the literal's text.
    let where_age = comparison("n", "age", BinaryOp::Gt, Expr::Int(5));
    let seek = index_seek(&patterns, Some(&where_age), &stats)
        .expect("the range-indexed comparison seeks");
    assert_eq!(seek.operator, "NodeIndexSeekByRange");
    assert_eq!(seek.line, "RANGE INDEX n:User(age) WHERE age > 5");
    assert_eq!(seek.rows, Some(5));
    // `5 > n.age` mirrors: the property-side op the seek serves.
    let flipped = Expr::Binary {
        op: BinaryOp::Gt,
        left: Box::new(Expr::Int(5)),
        right: Box::new(Expr::Property {
            key_id: Default::default(),
            expr: Box::new(Expr::Variable(SmallName::from_name("n"))),
            key: SmallName::from_name("age"),
        }),
    };
    let seek = index_seek(&patterns, Some(&flipped), &stats)
        .expect("the operand-oriented recognizer mirrors the op");
    assert_eq!(
        seek.line, "RANGE INDEX n:User(age) WHERE age < 5",
        "a right-side property spells the mirrored op"
    );
    // A parameter bound spells `$name`, never the resolved value.
    let parameterized = comparison("n", "age", BinaryOp::Gte, Expr::Parameter("p".into()));
    let seek = index_seek(&patterns, Some(&parameterized), &stats)
        .expect("a parameterized bound prices through the stats");
    assert_eq!(seek.line, "RANGE INDEX n:User(age) WHERE age >= $p");
    // Two servable conjuncts: the minimum count names the operator.
    let both = Expr::Binary {
        op: BinaryOp::And,
        left: Box::new(comparison("n", "age", BinaryOp::Gt, Expr::Int(5))),
        right: Box::new(comparison("n", "score", BinaryOp::Lt, Expr::Int(90))),
    };
    let seek = index_seek(&patterns, Some(&both), &stats).expect("both conjuncts serve");
    assert_eq!(seek.rows, Some(5), "the tighter window names the operator");
    assert_eq!(seek.line, "RANGE INDEX n:User(age) WHERE age > 5");
}

/// The point read outranks the window when both sit on the start
/// element (ADR-0486): a point lookup is the degenerate tightest
/// window on the same index.
#[test]
fn an_indexed_equality_outranks_an_indexed_comparison() {
    let stats = seeking(
        &[("User", 10)],
        &[("User", "age", 1)],
        &[("User", "score", 4)],
        BTreeMap::new(),
    );
    let start = predicated(Some("n"), "User", "age", Expr::Int(5));
    let patterns = [compact(vec![start], Vec::new())];
    let where_score = comparison("n", "score", BinaryOp::Gt, Expr::Int(1));
    let seek =
        index_seek(&patterns, Some(&where_score), &stats).expect("both predicates are indexed");
    assert_eq!(seek.operator, "NodeIndexSeek");
    assert_eq!(seek.line, "RANGE INDEX n:User(age) WHERE age = 5");
}

/// ADR-0486's fallbacks: every unseekable shape answers `None` and
/// keeps today's fused narration — an unindexed pair, a two-label
/// node, a multi-pattern clause, a bound the stats cannot resolve.
#[test]
fn unseekable_starts_keep_the_fused_narration() {
    let stats = seeking(
        &[("User", 10), ("Person", 2)],
        &[("Person", "name", 1)],
        &[("User", "age", 5)],
        BTreeMap::new(),
    );
    // An unindexed pair: the equality declines, the comparison's
    // property is unindexed.
    let unindexed = [compact(
        vec![predicated(
            Some("n"),
            "User",
            "name",
            Expr::String("Ada".into()),
        )],
        Vec::new(),
    )];
    let where_name = comparison("n", "name", BinaryOp::Gt, Expr::String("A".into()));
    assert!(index_seek(&unindexed, Some(&where_name), &stats).is_none());
    // A two-label node: `single_scan_label` declines.
    let mut two_labels = node(Some("n"), &["User", "Person"]);
    two_labels.properties = Some(Expr::Map(vec![(
        "name".to_string(),
        Expr::String("Ada".into()),
    )]));
    let two = [compact(vec![two_labels], Vec::new())];
    assert!(index_seek(&two, None, &stats).is_none());
    // A multi-pattern clause: the `[single]` gate declines.
    let multi = vec![
        compact(vec![node(Some("n"), &["User"])], Vec::new()),
        compact(vec![node(Some("m"), &["Person"])], Vec::new()),
    ];
    let where_age = comparison("n", "age", BinaryOp::Gt, Expr::Int(5));
    assert!(index_seek(&multi, Some(&where_age), &stats).is_none());
    // A bound the stats cannot resolve (a function call): the
    // window declines with it.
    let call = comparison(
        "n",
        "age",
        BinaryOp::Gt,
        Expr::Function {
            name: "toInteger".into(),
            distinct: false,
            args: vec![Expr::String("100".into())],
        },
    );
    let user = [compact(vec![node(Some("n"), &["User"])], Vec::new())];
    assert!(index_seek(&user, Some(&call), &stats).is_none());
}

/// A pick whose op sits outside the seek domain declines the
/// narration (ADR-0486's fallbacks): the recognizer gates the
/// four comparison ops and the point read's fold passes `Eq`, so
/// no live pick carries another op — but a future level (the
/// deferred `IN`) could hand one over, and the narration then
/// answers `None` — the `bound_text` decline's pattern, never a
/// panic on the plan render — while end to end the same op in
/// the WHERE clause keeps the fused narration.
#[test]
fn a_pick_with_an_op_outside_the_seek_domain_declines() {
    let stats = seeking(&[("User", 10)], &[], &[("User", "age", 5)], BTreeMap::new());
    let where_age = comparison("n", "age", BinaryOp::Gt, Expr::Int(5));
    let user = [compact(vec![node(Some("n"), &["User"])], Vec::new())];
    // The pick the fixtures form, its op widened outside the
    // domain — the shape a deferred level would hand the
    // narration.
    let mut priced = best_priced_seek(
        &user[0].nodes[0],
        where_conjuncts_of(Some(&where_age)),
        &stats,
    )
    .expect("the window pick forms");
    priced.pick.op = BinaryOp::In;
    assert!(seek_narration(
        user[0].nodes[0]
            .variable
            .as_ref()
            .map(|v| v.to_string())
            .as_deref(),
        priced
    )
    .is_none());
    // End to end, an op outside the domain in the WHERE clause
    // keeps the fused narration.
    let neq = comparison("n", "age", BinaryOp::Neq, Expr::Int(5));
    assert!(index_seek(&user, Some(&neq), &stats).is_none());
}

/// A row-bound reference — `n.id` on the bound's side, the LABS-1083
/// repro's `m.id = n.id` shape — for the WHERE-conjunct fixtures.
/// LABS-1083: an equality predicate whose bound the stats cannot
/// price — a per-row expression — on a range-indexed pair narrates
/// `NodeByLabelSeek` (the funnel keys it one bound row at a time),
/// the line naming the serving index with no `WHERE` clause (the
/// bound is per-row), and no count (nothing prices a per-row bound),
/// in both spellings: the WHERE conjunct the fold leaves in place
/// and the pattern's own property map.
#[test]
fn the_per_row_keyed_lookup_narrates_node_by_label_seek() {
    let stats = seeking(&[("Model", 4)], &[], &[], BTreeMap::new()).indexed(&[("Model", "id")]);
    let patterns = [compact(vec![node(Some("m"), &["Model"])], Vec::new())];
    let where_eq = comparison("m", "id", BinaryOp::Eq, row_bound("n", "id"));
    let seek = index_seek(&patterns, Some(&where_eq), &stats)
        .expect("the row-bound equality on an indexed pair keys");
    assert_eq!(seek.operator, "NodeByLabelSeek");
    assert_eq!(seek.line, "RANGE INDEX m:Model(id)");
    assert_eq!(
        seek.rows, None,
        "a per-row bound has no pre-execution count"
    );
    // The pattern-map spelling: `MATCH (m:Model {id: n.id})`.
    let map_bound = predicated(Some("m"), "Model", "id", row_bound("n", "id"));
    let map_patterns = [compact(vec![map_bound], Vec::new())];
    let seek = index_seek(&map_patterns, None, &stats)
        .expect("the row-bound map entry on an indexed pair keys");
    assert_eq!(seek.line, "RANGE INDEX m:Model(id)");
    // The counted estimate keeps the fused path: the keyed lookup
    // narrates without pricing, so the label count stays the hint.
    let estimate = super::super::estimate::match_estimate(&map_patterns, None, &stats)
        .expect("the label count prices the keyed lookup's start");
    assert_eq!(estimate.rows, 4);
    // An unindexed pair keeps the fused narration — the plan never
    // claims a seek the funnel would decline.
    let unindexed = seeking(&[("Model", 4)], &[], &[], BTreeMap::new());
    assert!(index_seek(&patterns, Some(&where_eq), &unindexed).is_none());
}

/// LABS-1083: the disjunction fold's per-arm union narrates
/// `NodeByLabelSeek` with one target per arm — every arm's pair
/// indexed — and one unindexed arm declines the whole narration,
/// keeping the fused `NodeByLabelScan`.
#[test]
fn the_disjunction_union_narrates_node_by_label_seek_per_arm() {
    let stats = seeking(&[("Model", 4), ("Source", 6)], &[], &[], BTreeMap::new())
        .indexed(&[("Model", "id"), ("Source", "id")]);
    let patterns = [compact(
        vec![or_node(Some("p"), &["Model", "Source"])],
        Vec::new(),
    )];
    let where_eq = comparison("p", "id", BinaryOp::Eq, row_bound("n", "id"));
    let seek = index_seek(&patterns, Some(&where_eq), &stats).expect("every arm's pair is indexed");
    assert_eq!(seek.operator, "NodeByLabelSeek");
    assert_eq!(seek.line, "RANGE INDEX p:Model(id), p:Source(id)");
    assert_eq!(seek.rows, None);
    // One unindexed arm declines the union — the funnel's
    // every-arm-served rule, mirrored by the narration.
    let one_arm = seeking(&[("Model", 4), ("Source", 6)], &[], &[], BTreeMap::new())
        .indexed(&[("Model", "id")]);
    assert!(index_seek(&patterns, Some(&where_eq), &one_arm).is_none());
}

/// A mixed base narrates the seek its positive base keys: the counted
/// point read and window spell the exact shape's lines, the mixed-base
/// classification ([`mixed_base`], the render site's `WHERE filter`
/// input — the entry itself pinned byte-identical in `clause`'s suite)
/// marking the mixed rows while an exact shape and a fold's per-arm
/// serve carry none.
#[test]
fn the_mixed_base_narrates_the_counted_seek_with_its_residual() {
    let stats = seeking(
        &[("Cell", 40)],
        &[("Cell", "id", 1)],
        &[("Cell", "score", 5)],
        BTreeMap::new(),
    );
    let mixed = [compact(
        vec![mixed_node(Some("c"), "Cell", "Symbol")],
        Vec::new(),
    )];
    // The pattern map's spelling: `MATCH (c:Cell&!Symbol {id: 7})`.
    let mut mapped = mixed_node(Some("c"), "Cell", "Symbol");
    mapped.properties = Some(Expr::Map(vec![("id".to_string(), Expr::Int(7))]));
    let map_patterns = [compact(vec![mapped], Vec::new())];
    let seek = index_seek(&map_patterns, None, &stats).expect("the base's indexed pair seeks");
    assert_eq!(seek.operator, "NodeIndexSeek");
    assert_eq!(seek.line, "RANGE INDEX c:Cell(id) WHERE id = 7");
    assert_eq!(seek.rows, Some(1));
    assert!(
        mixed_base(&map_patterns[0].nodes[0]),
        "the negation narrows the seek's answer"
    );
    // The WHERE conjunct's spelling narrates the same seek.
    let where_id = comparison("c", "id", BinaryOp::Eq, Expr::Int(7));
    let seek = index_seek(&mixed, Some(&where_id), &stats).expect("the conjunct's pair seeks");
    assert_eq!(seek.line, "RANGE INDEX c:Cell(id) WHERE id = 7");
    assert!(mixed_base(&mixed[0].nodes[0]));
    // A range window keys the base the same way.
    let where_score = comparison("c", "score", BinaryOp::Gt, Expr::Int(5));
    let seek = index_seek(&mixed, Some(&where_score), &stats).expect("the window's pair seeks");
    assert_eq!(seek.operator, "NodeIndexSeekByRange");
    assert_eq!(seek.line, "RANGE INDEX c:Cell(score) WHERE score > 5");
    assert!(mixed_base(&mixed[0].nodes[0]));
    // The exact shape and the fold's per-arm serve carry no
    // residual: the list serves the requirement, the arms the union.
    let exact = [compact(
        vec![predicated(Some("n"), "Cell", "id", Expr::Int(7))],
        Vec::new(),
    )];
    index_seek(&exact, None, &stats).expect("the exact point read seeks");
    assert!(!mixed_base(&exact[0].nodes[0]));
    let mut folded = fold_base_node(Some("p"), "Cell", &["A", "B"]);
    folded.properties = Some(Expr::Map(vec![("id".to_string(), Expr::Int(7))]));
    let fold = [compact(vec![folded], Vec::new())];
    let seek = index_seek(&fold, None, &stats).expect("the fold's base keys the point read");
    assert_eq!(seek.line, "RANGE INDEX p:Cell(id) WHERE id = 7");
    assert!(!mixed_base(&fold[0].nodes[0]));
}

/// A mixed base keys the per-row lookup the exact shape's way: the
/// base's indexed pair narrates `NodeByLabelSeek` with no count (a
/// per-row bound prices nothing) and the mixed-base classification
/// set, in both spellings — the WHERE conjunct and the pattern map; an
/// unindexed base pair keeps the fused narration.
#[test]
fn the_mixed_base_keys_the_per_row_lookup_with_its_residual() {
    let stats = seeking(&[("Model", 4)], &[], &[], BTreeMap::new()).indexed(&[("Model", "id")]);
    let mixed = [compact(
        vec![mixed_node(Some("m"), "Model", "Symbol")],
        Vec::new(),
    )];
    let where_eq = comparison("m", "id", BinaryOp::Eq, row_bound("n", "id"));
    let seek = index_seek(&mixed, Some(&where_eq), &stats)
        .expect("the base's indexed pair keys the row-bound equality");
    assert_eq!(seek.operator, "NodeByLabelSeek");
    assert_eq!(seek.line, "RANGE INDEX m:Model(id)");
    assert_eq!(seek.rows, None);
    assert!(mixed_base(&mixed[0].nodes[0]));
    // The pattern map's spelling: `MATCH (m:Model&!Symbol {id: n.id})`.
    let mut mapped = mixed_node(Some("m"), "Model", "Symbol");
    mapped.properties = Some(Expr::Map(vec![("id".to_string(), row_bound("n", "id"))]));
    let map_patterns = [compact(vec![mapped], Vec::new())];
    let seek = index_seek(&map_patterns, None, &stats).expect("the map's row-bound entry keys");
    assert_eq!(seek.operator, "NodeByLabelSeek");
    assert_eq!(seek.line, "RANGE INDEX m:Model(id)");
    assert!(mixed_base(&map_patterns[0].nodes[0]));
    // An unindexed base pair keeps the fused narration — the plan
    // never claims a seek the funnel would decline.
    let unindexed = seeking(&[("Model", 4)], &[], &[], BTreeMap::new());
    assert!(index_seek(&mixed, Some(&where_eq), &unindexed).is_none());
}

/// Row-derived `IN` and comparison predicates (`<`, `<=`, `>`, `>=`)
/// narrate `NodeByLabelSeek` and `NodeIndexSeekByRange` when every arm
/// has a serving RANGE index, and decline when unindexed or when the
/// bound reads a variable introduced by the clause's own patterns.
#[test]
fn row_derived_in_and_range_comparisons_narrate_index_seeks() {
    let stats = seeking(&[("Item", 10)], &[], &[], BTreeMap::new())
        .indexed(&[("Item", "id"), ("Item", "score")]);
    let patterns = [compact(vec![node(Some("n"), &["Item"])], Vec::new())];

    // `WHERE n.id IN xs` -> NodeByLabelSeek.
    let where_in = comparison(
        "n",
        "id",
        BinaryOp::In,
        Expr::Variable(SmallName::from_name("xs")),
    );
    let seek = index_seek(&patterns, Some(&where_in), &stats)
        .expect("row-derived IN on an indexed pair narrates");
    assert_eq!(seek.operator, "NodeByLabelSeek");
    assert_eq!(seek.line, "RANGE INDEX n:Item(id)");
    assert_eq!(seek.rows, None);

    // `WHERE n.score > a.min_score` -> NodeIndexSeekByRange.
    let where_gt = comparison("n", "score", BinaryOp::Gt, row_bound("a", "min_score"));
    let seek = index_seek(&patterns, Some(&where_gt), &stats)
        .expect("row-derived comparison on an indexed pair narrates");
    assert_eq!(seek.operator, "NodeIndexSeekByRange");
    assert_eq!(seek.line, "RANGE INDEX n:Item(score)");
    assert_eq!(seek.rows, None);

    // Mirrored `WHERE a.min_score < n.score` -> NodeIndexSeekByRange.
    let mirrored = Expr::Binary {
        op: BinaryOp::Lt,
        left: Box::new(row_bound("a", "min_score")),
        right: Box::new(row_bound("n", "score")),
    };
    let seek = index_seek(&patterns, Some(&mirrored), &stats)
        .expect("mirrored row-derived comparison narrates");
    assert_eq!(seek.operator, "NodeIndexSeekByRange");
    assert_eq!(seek.line, "RANGE INDEX n:Item(score)");

    // Same-clause variable on the bound side declines.
    let self_ref = comparison("n", "score", BinaryOp::Gt, row_bound("n", "other"));
    assert!(index_seek(&patterns, Some(&self_ref), &stats).is_none());

    // Unindexed pair declines.
    let unindexed = seeking(&[("Item", 10)], &[], &[], BTreeMap::new());
    assert!(index_seek(&patterns, Some(&where_in), &unindexed).is_none());
    assert!(index_seek(&patterns, Some(&where_gt), &unindexed).is_none());
}

/// End-to-end `EXPLAIN` / `PROFILE` plan-shape assertions for
/// row-derived equality, `IN`, and range comparisons.
#[test]
fn explain_and_profile_narrate_row_derived_index_seeks() {
    let db = crate::Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    conn.execute("CREATE INDEX l_id FOR (n:L) ON (n.id)")
        .unwrap();
    conn.execute("CREATE INDEX l_score FOR (n:L) ON (n.score)")
        .unwrap();
    conn.execute("CREATE (:L {id: 1, score: 10}), (:L {id: 2, score: 20}), (:A {min_score: 15})")
        .unwrap();

    let has_op =
        |plan: &crate::PlanNode, op: &str, needle: &str| has_op_with_needle(plan, op, needle);

    // 1. UNWIND ... MATCH (n:L {id: x})
    let res = conn
        .query("EXPLAIN UNWIND [1, 2] AS x MATCH (n:L {id: x}) RETURN n.id")
        .unwrap();
    let plan = &res.plan.as_ref().expect("EXPLAIN produces a plan").root;
    assert!(
        has_op(plan, "NodeByLabelSeek", "RANGE INDEX n:L(id)"),
        "expected NodeByLabelSeek for UNWIND equality, got: {plan:#?}"
    );

    // 2. UNWIND ... WHERE n.id IN xs
    let res = conn
        .query("PROFILE UNWIND [[1, 2]] AS xs MATCH (n:L) WHERE n.id IN xs RETURN n.id")
        .unwrap();
    let plan = &res.plan.as_ref().expect("PROFILE produces a plan").root;
    assert!(
        has_op(plan, "NodeByLabelSeek", "RANGE INDEX n:L(id)"),
        "expected NodeByLabelSeek for row-derived IN, got: {plan:#?}"
    );

    // 3. MATCH (a:A) MATCH (n:L) WHERE n.score > a.min_score
    let res = conn
        .query("EXPLAIN MATCH (a:A) MATCH (n:L) WHERE n.score > a.min_score RETURN n.id")
        .unwrap();
    let plan = &res.plan.as_ref().expect("EXPLAIN produces a plan").root;
    assert!(
        has_op(plan, "NodeIndexSeekByRange", "RANGE INDEX n:L(score)"),
        "expected NodeIndexSeekByRange for row-derived range comparison, got: {plan:#?}"
    );
}

/// ADR-0493 crossover regression: a wide literal or parameter range
/// window declined by `counted_seek` must NOT fall through to
/// `keyed_label_seek` and falsely narrate `NodeIndexSeekByRange` — it
/// keeps `NodeByLabelScan`, while a row-derived bound on the same
/// indexed property still narrates `NodeIndexSeekByRange`.
#[test]
fn crossover_declined_literal_or_param_range_keeps_label_scan() {
    let db = crate::Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    conn.execute("CREATE INDEX l_score FOR (n:L) ON (n.score)")
        .unwrap();
    conn.execute("UNWIND range(1, 500) AS i CREATE (:L {score: i})")
        .unwrap();

    let has_op = |plan: &crate::PlanNode, op: &str| -> bool { has_op_with_needle(plan, op, "") };

    // Wide literal window (490/500 rows > 256 floor and >= 25% crossover): stays NodeByLabelScan.
    let res = conn
        .query("EXPLAIN MATCH (n:L) WHERE n.score > 10 RETURN n.score")
        .unwrap();
    let plan = &res.plan.as_ref().expect("EXPLAIN produces a plan").root;
    assert!(
        has_op(plan, "NodeByLabelScan"),
        "wide literal range must keep NodeByLabelScan, got: {plan:#?}"
    );
    assert!(
        !has_op(plan, "NodeIndexSeekByRange"),
        "wide literal range must not narrate NodeIndexSeekByRange, got: {plan:#?}"
    );

    // Wide parameter window (490/500 rows): stays NodeByLabelScan.
    let params = BTreeMap::from([("min_s".to_string(), crate::Value::Int(10))]);
    let res = conn
        .query_with_params(
            "EXPLAIN MATCH (n:L) WHERE n.score > $min_s RETURN n.score",
            params,
        )
        .unwrap();
    let plan = &res.plan.as_ref().expect("EXPLAIN produces a plan").root;
    assert!(
        has_op(plan, "NodeByLabelScan"),
        "wide parameter range must keep NodeByLabelScan, got: {plan:#?}"
    );
    assert!(
        !has_op(plan, "NodeIndexSeekByRange"),
        "wide parameter range must not narrate NodeIndexSeekByRange, got: {plan:#?}"
    );

    // Row-derived UNWIND bound on the same indexed property: narrates NodeIndexSeekByRange.
    let res = conn
        .query("EXPLAIN UNWIND [495] AS min_s MATCH (n:L) WHERE n.score > min_s RETURN n.score")
        .unwrap();
    let plan = &res.plan.as_ref().expect("EXPLAIN produces a plan").root;
    assert!(
        has_op(plan, "NodeIndexSeekByRange"),
        "row-derived UNWIND range must narrate NodeIndexSeekByRange, got: {plan:#?}"
    );
}

/// ADR-0838: a POINT-indexed spatial window narrates the RANGE seek's
/// operator with a `POINT INDEX …` line and its own count; a RANGE
/// pick wins when both apply; no POINT index, or a non-window
/// conjunct, declines.
#[test]
fn a_point_window_narrates_a_point_index_seek() {
    let patterns = [compact(vec![node(Some("c"), &["City"])], Vec::new())];
    let near = Expr::Function {
        name: "point.distance".into(),
        distinct: false,
        args: vec![
            Expr::Variable(SmallName::from_name("c")),
            Expr::Variable(SmallName::from_name("origin")),
        ],
    };
    let stats = seeking(&[("City", 100)], &[], &[], BTreeMap::new())
        .with_spatial(&[("City", "location", 4)]);
    let seek = index_seek(&patterns, Some(&near), &stats).expect("the POINT window seeks");
    assert_eq!(seek.operator, "NodeIndexSeekByRange");
    assert_eq!(
        seek.line,
        "POINT INDEX c:City(location) WHERE point.distance(c, origin)"
    );
    assert_eq!(seek.rows, Some(4));
    // A RANGE pick on the same start outranks the window.
    let ranged = seeking(&[("City", 100)], &[], &[("City", "id", 9)], BTreeMap::new())
        .with_spatial(&[("City", "location", 4)]);
    let both = Expr::Binary {
        op: BinaryOp::And,
        left: Box::new(comparison("c", "id", BinaryOp::Lt, Expr::Int(5))),
        right: Box::new(near.clone()),
    };
    let seek = index_seek(&patterns, Some(&both), &ranged).expect("both serve");
    assert!(
        seek.line.starts_with("RANGE INDEX c:City(id)"),
        "a RANGE pick outranks the POINT window"
    );
    // No POINT index: today's fused narration.
    let bare = seeking(&[("City", 100)], &[], &[], BTreeMap::new());
    assert!(index_seek(&patterns, Some(&near), &bare).is_none());
}

/// ADR-0902: a string start narrates the index its predicate is served
/// from — `STARTS WITH` the RANGE operator, `CONTAINS` and `ENDS WITH`
/// their own TEXT operators — priced at the index's count; a predicate
/// the pair's index kind does not serve, or a RANGE pick on the same
/// start, keeps the other narration.
#[test]
fn a_string_start_narrates_the_index_that_serves_it() {
    use relate_executor::{StringIndex, StringStart};
    let patterns = [compact(vec![node(Some("n"), &["P"])], Vec::new())];
    let string = |op: BinaryOp, needle: &str| Expr::Binary {
        op,
        left: Box::new(Expr::Property {
            expr: Box::new(Expr::Variable(SmallName::from_name("n"))),
            key: SmallName::from_name("name"),
            key_id: Default::default(),
        }),
        right: Box::new(Expr::String(needle.into())),
    };
    let stats = seeking(&[("P", 100)], &[], &[], BTreeMap::new()).with_strings(&[
        ("P", "name", StringStart::Prefix, StringIndex::Range, 7),
        ("P", "name", StringStart::Contains, StringIndex::Text, 5),
        ("P", "name", StringStart::EndsWith, StringIndex::Text, 3),
    ]);
    for (op, operator, line, rows) in [
        (
            BinaryOp::StartsWith,
            "NodeIndexSeekByRange",
            "RANGE INDEX n:P(name) WHERE n.name STARTS WITH 'x'",
            7,
        ),
        (
            BinaryOp::Contains,
            "NodeIndexContainsScan",
            "TEXT INDEX n:P(name) WHERE n.name CONTAINS 'x'",
            5,
        ),
        (
            BinaryOp::EndsWith,
            "NodeIndexEndsWithScan",
            "TEXT INDEX n:P(name) WHERE n.name ENDS WITH 'x'",
            3,
        ),
    ] {
        let seek = index_seek(&patterns, Some(&string(op, "x")), &stats)
            .unwrap_or_else(|| panic!("{operator} narrates"));
        assert_eq!(seek.operator, operator);
        assert_eq!(seek.line, line);
        assert_eq!(seek.rows, Some(rows));
    }
    // An index kind that does not serve the predicate keeps the scan.
    let only_text = seeking(&[("P", 100)], &[], &[], BTreeMap::new()).with_strings(&[(
        "P",
        "name",
        StringStart::Contains,
        StringIndex::Text,
        5,
    )]);
    assert!(index_seek(
        &patterns,
        Some(&string(BinaryOp::EndsWith, "x")),
        &only_text
    )
    .is_none());
    assert!(index_seek(
        &patterns,
        Some(&string(BinaryOp::StartsWith, "x")),
        &only_text
    )
    .is_none());
    // A prefix on a TEXT-only pair is served from the trigrams: the range
    // operator, the TEXT index named.
    let text_prefix = seeking(&[("P", 100)], &[], &[], BTreeMap::new()).with_strings(&[(
        "P",
        "name",
        StringStart::Prefix,
        StringIndex::Text,
        6,
    )]);
    let seek = index_seek(
        &patterns,
        Some(&string(BinaryOp::StartsWith, "x")),
        &text_prefix,
    )
    .expect("the TEXT index serves the prefix");
    assert_eq!(seek.operator, "NodeIndexSeekByRange");
    assert_eq!(
        seek.line,
        "TEXT INDEX n:P(name) WHERE n.name STARTS WITH 'x'"
    );
    // The smallest candidate set across conjuncts names the start.
    let both = Expr::Binary {
        op: BinaryOp::And,
        left: Box::new(string(BinaryOp::Contains, "x")),
        right: Box::new(string(BinaryOp::EndsWith, "y")),
    };
    let seek = index_seek(&patterns, Some(&both), &stats).expect("both serve");
    assert_eq!(seek.operator, "NodeIndexEndsWithScan");
    // A RANGE pick on the same start outranks the string start.
    let ranged = seeking(&[("P", 100)], &[], &[("P", "age", 9)], BTreeMap::new())
        .with_strings(&[("P", "name", StringStart::Contains, StringIndex::Text, 5)]);
    let mixed = Expr::Binary {
        op: BinaryOp::And,
        left: Box::new(comparison("n", "age", BinaryOp::Lt, Expr::Int(5))),
        right: Box::new(string(BinaryOp::Contains, "x")),
    };
    let seek = index_seek(&patterns, Some(&mixed), &ranged).expect("both serve");
    assert!(seek.line.starts_with("RANGE INDEX n:P(age)"));
}

/// A `WHERE` of equality conjuncts on `var`, one per `(prop)` in order, each
/// bound to a per-row expression.
fn row_bound_conjuncts(var: &str, props: &[&str]) -> Expr {
    props
        .iter()
        .map(|prop| comparison(var, prop, BinaryOp::Eq, row_bound("n", prop)))
        .reduce(|left, right| Expr::Binary {
            op: BinaryOp::And,
            left: Box::new(left),
            right: Box::new(right),
        })
        .expect("at least one conjunct")
}

/// A complete key names the indexes the lookup reads: a composite index the
/// keys cover is one `(a, b)` target, separate single-property indexes are
/// each named and joined by `INTERSECT`, in sorted key order whichever way
/// the predicate was spelled (ADR-0942).
#[test]
fn a_complete_key_names_the_indexes_it_reads() {
    let patterns = [compact(vec![node(Some("m"), &["Model"])], Vec::new())];
    let base = || seeking(&[("Model", 4)], &[], &[], BTreeMap::new());
    let composite = base().indexed_composite("Model", &["a", "b"]);
    let singles = base().indexed(&[("Model", "a"), ("Model", "b")]);
    for (stats, want) in [
        (&composite, "RANGE INDEX m:Model(a, b)"),
        (&singles, "RANGE INDEX m:Model(a) INTERSECT m:Model(b)"),
    ] {
        for order in [["a", "b"], ["b", "a"]] {
            let where_clause = row_bound_conjuncts("m", &order);
            let seek = index_seek(&patterns, Some(&where_clause), stats)
                .expect("a complete key on served pairs keys");
            assert_eq!(seek.operator, "NodeByLabelSeek");
            assert_eq!(seek.line, want, "{order:?}");
        }
    }
    // A composite index plus a separate index for a third key: the composite
    // takes its two keys whole, the single index the rest.
    let mixed = base()
        .indexed_composite("Model", &["a", "b"])
        .indexed(&[("Model", "c")]);
    let where_clause = row_bound_conjuncts("m", &["a", "b", "c"]);
    let seek = index_seek(&patterns, Some(&where_clause), &mixed).expect("every key served");
    assert_eq!(seek.line, "RANGE INDEX m:Model(a, b) INTERSECT m:Model(c)");
}

/// A key no index serves on the arm declines the narration rather than
/// naming a partial set of indexes: the plan never claims a seek it cannot
/// name.
#[test]
fn a_complete_key_with_an_unserved_key_declines_the_composite_line() {
    let patterns = [compact(vec![node(Some("m"), &["Model"])], Vec::new())];
    let stats = seeking(&[("Model", 4)], &[], &[], BTreeMap::new()).indexed(&[("Model", "a")]);
    let where_clause = row_bound_conjuncts("m", &["a", "b"]);
    // `a` alone still keys (its own single-key candidate); the two-key
    // candidate is not admitted, so no line names `b`.
    let seek = index_seek(&patterns, Some(&where_clause), &stats).expect("the served key keys");
    assert_eq!(seek.line, "RANGE INDEX m:Model(a)");
}
