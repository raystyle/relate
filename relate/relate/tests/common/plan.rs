//! The plan-tree probe family: the shared accessor for a statement's
//! plan tree, the one metric unpack, and the one `walk` descent with
//! every probe a policy over it — a first match, a projection, a
//! collect, a fold. One helper family per file, one public path
//! (`common::plan::…`, the `common::store` precedent); the module's
//! `pub fn`s are the member list.

/// The prefix a plan's MATCH detail line spells its strategy under
/// (`strategy: <name>`) — the one home of the probes' needle.
pub const STRATEGY_PREFIX: &str = "strategy: ";

/// The strategy name a MATCH detail line carries, `None` for any other node.
pub fn strategy_of(node: &relate::PlanNode) -> Option<&str> {
    node.details
        .rsplit_once(STRATEGY_PREFIX)
        .map(|(_, name)| name)
}

/// The plan tree an `EXPLAIN`/`PROFILE` statement stamps on its result —
/// the shared guarded accessor: the per-test files never re-spell
/// `plan_root().expect(…)`.
pub fn plan(result: &relate::QueryResult) -> &relate::PlanNode {
    result
        .plan_root()
        .expect("an EXPLAIN/PROFILE statement stamps its plan tree")
}

/// The clause metrics a node recorded, if it stamped any — the one
/// metric unpack every metric-reading probe in this family routes
/// through (`rung`, `tree_metric`, and the per-node metric predicates
/// the plan-shape tests ask), never an inline `metrics.as_ref()` chain.
pub fn metrics(node: &relate::PlanNode) -> Option<&relate::ClauseMetrics> {
    node.metrics.as_ref()
}

/// One PROFILE operator's peak working set: the loud reader for a node the
/// caller already knows a PROFILE statement stamped [`metrics`] on.
pub fn operator_peak_working_set(node: &relate::PlanNode) -> u64 {
    metrics(node)
        .expect("a PROFILE operator stamps clause metrics")
        .peak_working_set_bytes
}

/// Which children a descent visits: every child, or only the executed
/// children [`relate::PlanNode::executed_children`] admits.
#[derive(Clone, Copy)]
enum ChildScope {
    All,
    Executed,
}

/// The one descent: visits `node` and its descendants under `scope`
/// pre-order, `f` returning `false` to stop the walk. Every query in this
/// family is a policy over this walk — the queries below are the three
/// protocols (first match, collect, fold) and every future probe adds a
/// policy, never a recursion.
fn walk_scope<'a>(
    node: &'a relate::PlanNode,
    scope: ChildScope,
    f: &mut impl FnMut(&'a relate::PlanNode) -> bool,
) -> bool {
    if !f(node) {
        return false;
    }
    match scope {
        ChildScope::All => node
            .children
            .iter()
            .all(|child| walk_scope(child, scope, f)),
        ChildScope::Executed => node
            .executed_children()
            .all(|child| walk_scope(child, scope, f)),
    }
}

fn walk<'a>(node: &'a relate::PlanNode, f: &mut impl FnMut(&'a relate::PlanNode) -> bool) -> bool {
    walk_scope(node, ChildScope::All, f)
}

fn find_map_node_scope<'a, T>(
    node: &'a relate::PlanNode,
    scope: ChildScope,
    of: impl Fn(&'a relate::PlanNode) -> Option<T>,
) -> Option<T> {
    let mut found = None;
    // The projection runs once per visited node: `walk_scope` stops the
    // moment this returns `false`, so a hit ends the descent.
    walk_scope(node, scope, &mut |node: &'a relate::PlanNode| {
        found = of(node);
        found.is_none()
    });
    found
}

fn find_node_scope<'a>(
    node: &'a relate::PlanNode,
    scope: ChildScope,
    predicate: impl Fn(&relate::PlanNode) -> bool,
) -> Option<&'a relate::PlanNode> {
    find_map_node_scope(node, scope, |node: &'a relate::PlanNode| {
        predicate(node).then_some(node)
    })
}

/// The first (pre-order) node satisfying `predicate` — first-match
/// over [`find_node_scope`], the projection twin's `bool` spelling: `find_node`
/// by operator name, `served` by its rung metric.
pub fn find_node_where(
    node: &relate::PlanNode,
    predicate: impl Fn(&relate::PlanNode) -> bool,
) -> Option<&relate::PlanNode> {
    find_node_scope(node, ChildScope::All, predicate)
}

/// The first (pre-order) executed node satisfying `predicate` — the
/// [`relate::PlanNode::executed_children`] twin of [`find_node_where`],
/// skipping display-only breakdown children and batched subquery bodies.
pub fn find_executed_node_where(
    node: &relate::PlanNode,
    predicate: impl Fn(&relate::PlanNode) -> bool,
) -> Option<&relate::PlanNode> {
    find_node_scope(node, ChildScope::Executed, predicate)
}

/// The first (pre-order) projection a node's `of` yields — the
/// projection-taking probe every first-match read descends through
/// (`find_node_where` and `find_executed_node_where` are its `bool`
/// spellings over [`find_map_node_scope`]): the projection runs once
/// per matching node, never twice, and may capture — no `Copy` bound,
/// the walk's closure borrows it.
pub fn find_map_node<'a, T>(
    node: &'a relate::PlanNode,
    of: impl Fn(&'a relate::PlanNode) -> Option<T>,
) -> Option<T> {
    find_map_node_scope(node, ChildScope::All, of)
}

/// The first node with the given operator name, pre-order — the shared
/// fixture for pinning an affected operator in a plan tree (ADR-0359:
/// the engine emits the tree only, so assertions target operators, not
/// rendered lines); a predicate over [`find_node_where`].
pub fn find_node<'a>(node: &'a relate::PlanNode, operator: &str) -> Option<&'a relate::PlanNode> {
    find_node_where(node, |node| node.operator == operator)
}

/// The first executed node with the given operator name, pre-order — the
/// [`relate::PlanNode::executed_children`] twin of [`find_node`], skipping
/// display-only breakdown children and batched subquery bodies.
pub fn find_executed_node<'a>(
    node: &'a relate::PlanNode,
    operator: &str,
) -> Option<&'a relate::PlanNode> {
    find_executed_node_where(node, |node| node.operator == operator)
}

/// Neither population scan — `NodeByLabelScan` nor `AllNodesScan` —
/// anywhere in the tree: the scan-free half of a plan-shape pin (a
/// keyed population's test asserts its seek operator once through
/// [`find_node`] and this, never re-spelling both absent scans per
/// test). `context` names the statement for the failure message.
pub fn assert_scan_free(tree: &relate::PlanNode, context: &str) {
    assert!(
        find_node_where(tree, |node| matches!(
            node.operator.as_str(),
            "NodeByLabelScan" | "AllNodesScan"
        ))
        .is_none(),
        "{context}: no scan narrated anywhere: {tree:?}"
    );
}

/// Assert a PROFILE result plans the fulltext `SEARCH` operator (the same
/// needle every fulltext suite spells), so a statement that silently stopped
/// searching fails loudly. `context` names the statement for the message.
pub fn assert_searches(result: &relate::QueryResult, context: &str) {
    assert!(
        find_node_where(plan(result), |n| n.details.contains(", SEARCH")).is_some(),
        "expected SEARCH operator in PROFILE plan ({context})"
    );
}

fn collect_scope<'a>(
    node: &'a relate::PlanNode,
    scope: ChildScope,
    predicate: impl Fn(&relate::PlanNode) -> bool,
) -> Vec<&'a relate::PlanNode> {
    let mut collected = Vec::new();
    walk_scope(node, scope, &mut |node: &'a relate::PlanNode| {
        if predicate(node) {
            collected.push(node);
        }
        true
    });
    collected
}

/// Every node satisfying `predicate`, pre-order — collect over
/// [`walk_scope`], the predicate-taking twin of [`find_node_where`] the
/// family's module doc promises: a new collect probe adds a predicate,
/// never another recursion.
pub fn find_nodes_where(
    node: &relate::PlanNode,
    predicate: impl Fn(&relate::PlanNode) -> bool,
) -> Vec<&relate::PlanNode> {
    collect_scope(node, ChildScope::All, predicate)
}

/// Every executed node satisfying `predicate`, pre-order — the
/// [`relate::PlanNode::executed_children`] twin of [`find_nodes_where`],
/// skipping display-only breakdown children and batched subquery bodies.
pub fn find_executed_nodes_where(
    node: &relate::PlanNode,
    predicate: impl Fn(&relate::PlanNode) -> bool,
) -> Vec<&relate::PlanNode> {
    collect_scope(node, ChildScope::Executed, predicate)
}

/// Every node with the given operator name, pre-order — the shared
/// fixture for counting a statement's occurrences of an operator;
/// [`find_nodes_where`] by operator name.
pub fn find_nodes<'a>(node: &'a relate::PlanNode, operator: &str) -> Vec<&'a relate::PlanNode> {
    find_nodes_where(node, |node| node.operator == operator)
}

/// The operator whose metrics record a rung, at any depth — the clause
/// a kernel or the walker served: [`find_node_where`] over the rung
/// fact. The one rung probe; the value every caller wants is
/// [`rung`].
pub fn served(node: &relate::PlanNode) -> Option<&relate::PlanNode> {
    find_node_where(node, |node| rung(node).is_some())
}

/// The rung a clause's operator recorded — the typed reader every
/// PROFILE plan-shape assertion reads, never an unpacked metric chain.
pub fn rung(node: &relate::PlanNode) -> Option<relate::KernelRung> {
    metrics(node).and_then(|m| m.kernel)
}

/// One plan-tree metric, folded: `of` over every node's stamped
/// metrics, summed — a whole statement's store work, for shapes too
/// small to pin per operator. An unstamped node (a never-executed arm)
/// contributes zero: it did no work.
pub fn tree_metric(node: &relate::PlanNode, of: impl Fn(&relate::ClauseMetrics) -> u64) -> u64 {
    let mut total = 0;
    walk(node, &mut |node| {
        total += metrics(node).map_or(0, &of);
        true
    });
    total
}

/// The vector-scan counters summed over every operator — the vector suites'
/// one read of the PROFILE vector-scan path (ADR-0705, ADR-0424), in the
/// product's own named type so a new counter cannot be silently dropped here.
pub fn vector_scans(result: &relate::QueryResult) -> relate::VectorScanCounters {
    let mut total = relate::VectorScanCounters::default();
    walk(plan(result), &mut |node| {
        if let Some(m) = metrics(node) {
            total += m.vector_scan;
        }
        true
    });
    total
}

/// The operator carrying the vector-scan group — the node a path probe and
/// a wire-arg read share.
pub fn vector_scanning_node(result: &relate::QueryResult) -> &relate::PlanNode {
    find_node_where(plan(result), |node| {
        metrics(node).is_some_and(|m| m.vector_scan.ran())
    })
    .expect("an operator reports the vector scan")
}

/// The operator carrying the fulltext-scan group — the one operator that
/// owns it.
pub fn fulltext_scanning_node(result: &relate::QueryResult) -> &relate::PlanNode {
    find_node_where(plan(result), |node| {
        metrics(node).is_some_and(|m| m.fulltext_scan.ran())
    })
    .expect("an operator reports the fulltext scan")
}

/// The fulltext-scan counters of a PROFILE result.
pub fn fulltext_scan(result: &relate::QueryResult) -> relate::FulltextScanCounters {
    metrics(fulltext_scanning_node(result))
        .unwrap()
        .fulltext_scan
}

/// The operator carrying the `COMBINE` clause's per-source records
/// (ADR-0897 §9) — the node a source-record probe and a wire-arg read
/// share.
pub fn combining_node(result: &relate::QueryResult) -> &relate::PlanNode {
    find_node_where(plan(result), |node| {
        metrics(node).is_some_and(|m| m.combine.ran())
    })
    .expect("an operator reports the COMBINE profile")
}

/// The COMBINE profile of the plan's combining operator.
pub fn combine_profile(result: &relate::QueryResult) -> &relate::CombineProfile {
    &metrics(combining_node(result))
        .expect("the combining operator carries metrics")
        .combine
}

/// The `combine` object the `relate.plan/v1` document carries under the
/// combining operator's `actual`, at any depth.
pub fn plan_wire_combine(result: &relate::QueryResult) -> serde_json::Value {
    plan_wire_group(result, "combine")
}

/// Assert a sequence of spellings all landed on the same operator: the first
/// node fills `first`, every later one must match it. The one first-vs-rest
/// fold the vector path suites share.
pub fn assert_one_operator(first: &mut Option<String>, node: &relate::PlanNode) {
    match first {
        None => *first = Some(node.operator.clone()),
        Some(operator) => assert_eq!(operator, &node.operator, "one operator, every spelling"),
    }
}

/// Collect every operator name in `root` in pre-order across its full depth.
pub fn operators(root: &relate::PlanNode) -> Vec<&str> {
    find_nodes_where(root, |_| true)
        .into_iter()
        .map(|node| node.operator.as_str())
        .collect()
}

/// Assert two plan trees have identical operator sequences in pre-order across
/// their full depth.
pub fn assert_same_shape(a: &relate::PlanNode, b: &relate::PlanNode) {
    assert_eq!(operators(a), operators(b));
}

/// The `vector_scan` group the `relate.plan/v1` document carries under a
/// served operator's `actual`, at any depth.
pub fn plan_wire_vector_scan(result: &relate::QueryResult) -> serde_json::Value {
    plan_wire_group(result, "vector_scan")
}

/// The `fulltext_scan` group the `relate.plan/v1` document carries under a
/// fulltext operator's `actual`, at any depth.
pub fn plan_wire_fulltext_scan(result: &relate::QueryResult) -> serde_json::Value {
    plan_wire_group(result, "fulltext_scan")
}

/// The first `actual.<key>` group of the `relate.plan/v1` document, found
/// by one descent — the reader every wire-group accessor shares.
fn plan_wire_group(result: &relate::QueryResult, key: &str) -> serde_json::Value {
    fn group(doc: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        let own = doc["actual"].get(key).cloned();
        own.or_else(|| {
            doc["children"]
                .as_array()?
                .iter()
                .find_map(|child| group(child, key))
        })
    }
    let doc = relate::plan_wire_json(result).unwrap().expect("a plan");
    group(&doc["root"], key).unwrap_or_else(|| panic!("a served operator names its {key} group"))
}

/// One root arg out of a plan's wire value map, the one unpack both wire
/// accessors share: the `args` map entry, cloned out — `None` when absent.
fn root_arg(wire: relate::Value, key: &str) -> Option<relate::Value> {
    let relate::Value::Map(map) = wire else {
        panic!("the plan wire value is a map");
    };
    let Some(relate::Value::Map(args)) = map.get(relate_model::wire::plan_keys::ARGS) else {
        panic!("args is a map");
    };
    args.get(key).cloned()
}

/// One wire arg of the given plan node, spelled once for the plan-metric
/// suites that read serialized args: the node's serialized `args` map
/// entry, cloned out — `None` when the producer emitted no such key.
pub fn wire_arg(node: &relate::PlanNode, key: &str) -> Option<relate::Value> {
    root_arg(node.to_value(), key)
}

/// One root arg of the plan's Neo4j-shaped wire value (`to_neo4j_value`,
/// the shape Bolt serves, carrying `version` and `string-representation`
/// that the `to_value` shape omits), cloned out — `None` when absent.
pub fn neo4j_wire_arg(node: &relate::PlanNode, key: &str) -> Option<relate::Value> {
    root_arg(node.to_neo4j_value("Query\nPlan:"), key)
}

/// The shared plan-shape assertion of the packed-property suites: `PROFILE`
/// `query` and require that it does not decline to the walker and that its
/// `NodeByLabelScan` chain stays batched on `NodeBytecode`.
pub fn assert_batched_label_scan(
    c: &mut relate::Connection,
    query: &str,
    params: &std::collections::BTreeMap<String, relate::Value>,
) {
    let result = c
        .query_with_params(&format!("PROFILE {query}"), params.clone())
        .unwrap();
    let tree = plan(&result);
    assert!(
        served(tree).is_none(),
        "{query}: must not decline to the walker: {tree:?}"
    );
    let scan = find_node(tree, "NodeByLabelScan")
        .unwrap_or_else(|| panic!("{query}: expected NodeByLabelScan: {tree:?}"));
    assert_eq!(
        wire_arg(scan, relate_model::wire::plan_keys::BATCHED),
        Some(relate::Value::Bool(true)),
        "{query}: scan/filter chain must stay batched on NodeBytecode"
    );
}
