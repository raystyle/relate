//! The corpus: synthetic Cypher, each statement shaped so one operator is
//! the retaining one and the answer is a single small row (the result never
//! dominates what is measured).
//!
//! `{n}` below is the scale: the node count of the fixture or the length of
//! the generated range.

use crate::vocabulary::{ClauseKind, Role};

/// Every case. A case is named here once and classified in `classify.rs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseId {
    UnwindStream,
    ScanFilter,
    ExpandCount,
    LimitWindow,
    UnwindMaterialized,
    GroupByInt,
    GroupByString,
    Distinct,
    CountDistinct,
    Collect,
    CollectNodes,
    Percentile,
    SortFull,
    TopKLarge,
    TopKSmall,
    HashJoin,
    OptionalMatch,
    VarLengthExpand,
    ShortestPath,
    PathCollect,
    SubqueryScalar,
    SubqueryCollect,
    InTransactions,
    UnionDistinct,
    CreateBulk,
    CreateRel,
    MergeBulk,
    SetProperty,
    RemoveProperty,
    DeleteDetach,
    ForeachCreate,
    IndexBuild,
    LoadCsv,
    ListComprehension,
    ReduceList,
    Quantifier,
    PatternComprehension,
}

/// What retains in a case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    /// A clause kind (the case's statement must contain one); its role is
    /// the one `classify` records for the case.
    Clause(ClauseKind),
    /// `UNION` arms (a plan-level retainer, not a clause): a breaker.
    UnionArms,
    /// An expression (no clause of its own), with its stated role.
    Expression(Role),
}

impl std::fmt::Display for Owner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Owner::Clause(kind) => write!(f, "{kind:?}"),
            Owner::UnionArms => f.write_str("UnionArms"),
            Owner::Expression(_) => f.write_str("Expression"),
        }
    }
}

/// The base fixture node count `n`.
pub const BASE: usize = 2_000;
/// The scales every case runs at: n, 4n, 8n and 16n. The flatness
/// comparison reads `BASE` and [`EIGHT_X`].
pub const SCALES: [usize; 4] = [BASE, BASE * 4, EIGHT_X, BASE * 16];
pub const EIGHT_X: usize = BASE * 8;
/// The rows between the two scales the flatness comparison reads.
pub const EXTRA_ROWS: u64 = (EIGHT_X - BASE) as u64;

/// The store a case runs against.
#[derive(Clone, Copy)]
pub enum Setup {
    /// The shared read-only graph of the scale (labels `P`, `Q`, chain `R`).
    Graph,
    /// A fresh store for a writer, seeded by one statement run before the
    /// window (or empty).
    Fresh(Option<fn(usize) -> String>),
    /// A fresh empty store and a CSV file of `n` rows beside it.
    Csv,
}

/// Render a case template at scale `n`; `csv` is the scale's CSV file name.
pub fn render(template: &str, n: usize, csv: &str) -> String {
    template
        .replace("{n}", &n.to_string())
        .replace("{last}", &(n - 1).to_string())
        .replace("{csv}", csv)
}

pub struct Case {
    pub id: CaseId,
    pub owner: Owner,
    pub setup: Setup,
    /// The statement with `{n}`, `{last}` (n - 1) and `{csv}` placeholders.
    pub template: &'static str,
}

/// The statements that build the shared graph at scale `n`.
pub fn graph_fixture(n: usize) -> [String; 4] {
    [
        format!(
            "UNWIND range(1, {n}) AS i CREATE (:P {{id: i, g: i % 100, s: 'name-' + toString(i)}})"
        ),
        format!("UNWIND range(1, {n}) AS i CREATE (:Q {{id: i}})"),
        "CREATE INDEX meter_p_id FOR (p:P) ON (p.id)".to_string(),
        format!(
            "UNWIND range(1, {n} - 1) AS i MATCH (a:P {{id: i}}), (b:P {{id: i + 1}}) \
             CREATE (a)-[:R]->(b)"
        ),
    ]
}

fn seed_p(n: usize) -> String {
    format!("UNWIND range(1, {n}) AS i CREATE (:P {{id: i, s: 'name-' + toString(i)}})")
}

use CaseId as C;
use ClauseKind as K;
use Owner::{Clause, Expression};
use Setup::{Csv, Fresh, Graph};

/// The corpus, in report order.
pub fn cases() -> Vec<Case> {
    vec![
        Case {
            id: C::UnwindStream,
            owner: Clause(K::Unwind),
            setup: Fresh(None),
            template: "UNWIND range(1, {n}) AS i RETURN count(i) AS c",
        },
        Case {
            id: C::ScanFilter,
            owner: Clause(K::Match),
            setup: Graph,
            template: "MATCH (p:P) WHERE p.g = 3 RETURN count(p.s) AS c",
        },
        Case {
            id: C::ExpandCount,
            owner: Clause(K::Match),
            setup: Graph,
            template: "MATCH (p:P)-[:R]->(m:P) RETURN count(m) AS c",
        },
        Case {
            id: C::LimitWindow,
            owner: Clause(K::With),
            setup: Graph,
            template: "MATCH (p:P) WITH p.s AS s LIMIT 10 RETURN count(s) AS c",
        },
        Case {
            id: C::UnwindMaterialized,
            owner: Clause(K::Unwind),
            setup: Fresh(None),
            template: "UNWIND range(1, {n}) AS i WITH collect(i) AS xs UNWIND xs AS x RETURN count(x) AS c",
        },
        Case {
            id: C::GroupByInt,
            owner: Clause(K::With),
            setup: Graph,
            template: "MATCH (p:P) WITH p.id AS k, count(*) AS c RETURN count(*) AS groups",
        },
        Case {
            id: C::GroupByString,
            owner: Clause(K::With),
            setup: Graph,
            template: "MATCH (p:P) WITH p.s AS k, count(*) AS c RETURN count(*) AS groups",
        },
        Case {
            id: C::Distinct,
            owner: Clause(K::With),
            setup: Graph,
            template: "MATCH (p:P) WITH DISTINCT p.s AS s RETURN count(*) AS c",
        },
        Case {
            id: C::CountDistinct,
            owner: Clause(K::Return),
            setup: Graph,
            template: "MATCH (p:P) RETURN count(DISTINCT p.s) AS c",
        },
        Case {
            id: C::Collect,
            owner: Clause(K::Return),
            setup: Graph,
            template: "MATCH (p:P) RETURN size(collect(p.s)) AS c",
        },
        Case {
            id: C::CollectNodes,
            owner: Clause(K::Return),
            setup: Graph,
            template: "MATCH (p:P) RETURN size(collect(p)) AS c",
        },
        Case {
            id: C::Percentile,
            owner: Clause(K::Return),
            setup: Graph,
            template: "MATCH (p:P) RETURN percentileDisc(p.id, 0.5) AS m",
        },
        Case {
            id: C::SortFull,
            owner: Clause(K::Return),
            setup: Graph,
            template: "MATCH (p:P) RETURN p.s AS s ORDER BY s SKIP {last}",
        },
        Case {
            id: C::TopKLarge,
            owner: Clause(K::Return),
            setup: Graph,
            template: "MATCH (p:P) RETURN p.s AS s ORDER BY s SKIP {last} LIMIT 1",
        },
        Case {
            id: C::TopKSmall,
            owner: Clause(K::Return),
            setup: Graph,
            template: "MATCH (p:P) WITH p.s AS s ORDER BY s LIMIT 10 RETURN count(*) AS c",
        },
        Case {
            id: C::HashJoin,
            owner: Clause(K::Match),
            setup: Graph,
            template: "MATCH (p:P), (q:Q) WHERE p.id = q.id RETURN count(*) AS c",
        },
        Case {
            id: C::OptionalMatch,
            owner: Clause(K::Match),
            setup: Graph,
            template: "MATCH (p:P) OPTIONAL MATCH (p)-[:R]->(m:P) RETURN count(m) AS c",
        },
        Case {
            id: C::VarLengthExpand,
            owner: Clause(K::Match),
            setup: Graph,
            template: "MATCH (p:P)-[:R*1..8]->(m) RETURN count(*) AS c",
        },
        Case {
            id: C::ShortestPath,
            owner: Clause(K::Match),
            setup: Graph,
            template: "MATCH (a:P {id: 1}), (b:P {id: {n}}) MATCH path = shortestPath((a)-[:R*]->(b)) RETURN length(path) AS len",
        },
        Case {
            id: C::PathCollect,
            owner: Clause(K::Match),
            setup: Graph,
            template: "MATCH path = (p:P)-[:R*1..4]->(m) RETURN size(collect(path)) AS c",
        },
        Case {
            id: C::SubqueryScalar,
            owner: Clause(K::CallSubquery),
            setup: Fresh(None),
            template: "UNWIND range(1, {n}) AS i CALL { WITH i RETURN i * 2 AS j } RETURN count(j) AS c",
        },
        Case {
            id: C::SubqueryCollect,
            owner: Clause(K::CallSubquery),
            setup: Graph,
            template: "CALL { MATCH (p:P) RETURN collect(p.id) AS ids } RETURN size(ids) AS c",
        },
        Case {
            id: C::InTransactions,
            owner: Clause(K::CallSubquery),
            setup: Fresh(None),
            template: "UNWIND range(1, {n}) AS i CALL { WITH i CREATE (:T {k: i}) } IN TRANSACTIONS OF 500 ROWS",
        },
        Case {
            id: C::UnionDistinct,
            owner: Owner::UnionArms,
            setup: Graph,
            template: "CALL { MATCH (p:P) RETURN p.s AS s UNION MATCH (q:P) RETURN q.s AS s } RETURN count(*) AS c",
        },
        Case {
            id: C::CreateBulk,
            owner: Clause(K::Create),
            setup: Fresh(None),
            template: "UNWIND range(1, {n}) AS i CREATE (:T {k: i, s: 'name-' + toString(i)})",
        },
        Case {
            id: C::CreateRel,
            owner: Clause(K::Create),
            setup: Fresh(None),
            template: "UNWIND range(1, {n}) AS i CREATE (:T {k: i})-[:E]->(:T {k: i})",
        },
        Case {
            id: C::MergeBulk,
            owner: Clause(K::Merge),
            setup: Fresh(None),
            template: "UNWIND range(1, {n}) AS i MERGE (:M {k: i})",
        },
        Case {
            id: C::SetProperty,
            owner: Clause(K::Set),
            setup: Fresh(Some(seed_p)),
            template: "MATCH (p:P) SET p.x = p.id",
        },
        Case {
            id: C::RemoveProperty,
            owner: Clause(K::Remove),
            setup: Fresh(Some(seed_p)),
            template: "MATCH (p:P) REMOVE p.s",
        },
        Case {
            id: C::DeleteDetach,
            owner: Clause(K::Delete),
            setup: Fresh(Some(seed_p)),
            template: "MATCH (p:P) DETACH DELETE p",
        },
        Case {
            id: C::ForeachCreate,
            owner: Clause(K::Foreach),
            setup: Fresh(None),
            template: "FOREACH (i IN range(1, {n}) | CREATE (:T {k: i}))",
        },
        Case {
            id: C::IndexBuild,
            owner: Clause(K::CreateIndex),
            setup: Fresh(Some(seed_p)),
            template: "CREATE INDEX meter_s FOR (p:P) ON (p.s)",
        },
        Case {
            id: C::LoadCsv,
            owner: Clause(K::LoadCsv),
            setup: Csv,
            template: "LOAD CSV WITH HEADERS FROM '{csv}' AS row RETURN count(row) AS c",
        },
        Case {
            id: C::ListComprehension,
            owner: Expression(Role::Breaker),
            setup: Fresh(None),
            template: "RETURN size([x IN range(1, {n}) | toString(x)]) AS c",
        },
        Case {
            id: C::ReduceList,
            owner: Expression(Role::Breaker),
            setup: Fresh(None),
            template: "RETURN size(reduce(acc = [], x IN range(1, {n}) | acc + [x])) AS c",
        },
        Case {
            id: C::Quantifier,
            owner: Expression(Role::NonBreaker),
            setup: Fresh(None),
            template: "RETURN all(x IN range(1, {n}) WHERE x > 0) AS ok",
        },
        Case {
            id: C::PatternComprehension,
            owner: Expression(Role::NonBreaker),
            setup: Graph,
            template: "MATCH (p:P) RETURN sum(size([(p)-[:R]->(m) | m.id])) AS c",
        },
    ]
}
