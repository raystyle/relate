//! The ADR-0257 input caps as data: for every recursive construct the
//! parser guards, and for the query text size, the largest accepted
//! statement `N`, the statement that builds it at any count, and the value
//! it must return. One table, run by every layer that pins the caps at `N`
//! (accepted) and `N + 1` (refused): `Database` (`relate`'s
//! `tests/stack_caps.rs`) and the C ABI (`relate-ffi`'s `input_caps`
//! suite), so no layer carries a second copy of the constructs.
//!
//! The caps are parameters, not imports (`rows(max_query_bytes,
//! max_nesting_depth)`): the table sits below the parser in the dependency
//! order, and a layer passes the parser's own constants.

use relate_core::{PreviewFeature, Value};

use crate::planning_cancel::{nested as nested_subquery, Subquery};
use crate::values::wrapped_in_lists;

/// The caller stack every row runs on: 2 MiB, tokio's worker default and the
/// size ADR-0259's query worker exists to make irrelevant, so a row also
/// proves its cap fires before any stack is spent.
pub const CALLER_STACK_BYTES: usize = 2 * 1024 * 1024;

/// What a row's statement at `N` must return.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Any successful result.
    Any,
    /// One row, one column, the boolean `true`.
    True,
    /// One row, one column, the integer `1`.
    One,
    /// One row, one column, the integer `1` wrapped in `n` lists.
    OneWrappedInLists,
}

impl Answer {
    /// The value the answer names for a row's `n`; `None` for [`Self::Any`].
    pub fn value(self, n: usize) -> Option<Value> {
        match self {
            Self::Any => None,
            Self::True => Some(Value::Bool(true)),
            Self::One => Some(Value::Int(1)),
            Self::OneWrappedInLists => Some(wrapped_in_lists(Value::Int(1), n)),
        }
    }
}

/// One cap of the table.
pub struct InputCap {
    /// The construct whose count is the row's `n`, unique within the table.
    pub cap: &'static str,
    /// The largest accepted count of the construct.
    pub n: usize,
    /// The statement for a count of the construct.
    pub build: fn(usize) -> String,
    /// What `N` returns.
    pub answer: Answer,
    /// Statements run before the row's probes.
    pub setup: &'static [&'static str],
    /// The preview features the statement needs (ADR-0371); each layer
    /// opens its store with exactly these.
    pub preview: &'static [PreviewFeature],
}

impl InputCap {
    fn new(cap: &'static str, n: usize, build: fn(usize) -> String) -> Self {
        Self {
            cap,
            n,
            build,
            answer: Answer::Any,
            setup: &[],
            preview: &[],
        }
    }

    fn answering(self, answer: Answer) -> Self {
        Self { answer, ..self }
    }

    fn gated(self, preview: &'static [PreviewFeature]) -> Self {
        Self { preview, ..self }
    }

    fn with_setup(self, setup: &'static [&'static str]) -> Self {
        Self { setup, ..self }
    }
}

/// The table, under the parser's `max_query_bytes` and `max_nesting_depth`
/// (`MAX_QUERY_BYTES` and `MAX_NESTING_DEPTH`). The largest accepted count
/// of a nesting construct is `max_nesting_depth + 1` minus the levels that
/// sit at or above its first level: a parenthesised expression occupies 2
/// (the enclosing `RETURN` expression and its own first level), a label
/// chain inside a node pattern 1, a subpath 0 (the node pattern inside it
/// is not a level, so `N` is one above the cap), a `COMBINE` source 4.
pub fn rows(max_query_bytes: usize, max_nesting_depth: usize) -> Vec<InputCap> {
    let nested = |occupied_levels: usize| max_nesting_depth + 1 - occupied_levels;
    vec![
        InputCap::new("query text bytes (MAX_QUERY_BYTES)", max_query_bytes, |n| {
            let base = "RETURN 1";
            format!("{base}{}", " ".repeat(n - base.len()))
        }),
        InputCap::new("nesting: parenthesised expression", nested(2), |n| {
            format!("RETURN {}1{}", "(".repeat(n), ")".repeat(n))
        }),
        InputCap::new("nesting: NOT chain", nested(2), |n| {
            format!("RETURN {}true", "NOT ".repeat(n))
        }),
        InputCap::new("nesting: unary minus chain", nested(2), |n| {
            format!("RETURN {}1", "- ".repeat(n))
        }),
        InputCap::new("nesting: label `!` chain", nested(1), |n| {
            format!("MATCH (n:{}A) RETURN n", "!".repeat(n))
        }),
        InputCap::new("nesting: label parentheses", nested(1), |n| {
            format!("MATCH (n:{}A{}) RETURN n", "(".repeat(n), ")".repeat(n))
        }),
        InputCap::new("nesting: subpath pattern parentheses", nested(0), |n| {
            format!("MATCH {}a{} RETURN a", "(".repeat(n), ")".repeat(n))
        }),
        InputCap::new("nesting: FOREACH", nested(2), |n| {
            format!(
                "{}CREATE (:A){}",
                "FOREACH (x IN [1] | ".repeat(n),
                ")".repeat(n)
            )
        }),
        InputCap::new("nesting: value type (::LIST<...>)", nested(3), |n| {
            format!(
                "RETURN 1::{}INTEGER{} AS x",
                "LIST<".repeat(n),
                ">".repeat(n)
            )
        }),
        InputCap::new("nesting: braced single query", nested(2), |n| {
            format!("{}RETURN 1 AS x{}", "{ ".repeat(n), " }".repeat(n))
        }),
        InputCap::new("nesting: WHEN body", nested(2), |n| {
            format!(
                "{}RETURN 1 AS x{}",
                "WHEN true THEN { ".repeat(n),
                " }".repeat(n)
            )
        }),
        InputCap::new("nesting: CALL subquery", nested(2), |n| {
            format!(
                "{}RETURN 1 AS x{} RETURN x",
                "CALL { ".repeat(n),
                " }".repeat(n)
            )
        }),
        InputCap::new("nesting: list literal", nested(1), |n| {
            format!("RETURN {}1{}", "[".repeat(n), "]".repeat(n))
        }),
        InputCap::new("nesting: map literal", nested(2), |n| {
            format!("RETURN {}1{}", "{a:".repeat(n), "}".repeat(n))
        }),
        InputCap::new("nesting: CASE", nested(2), |n| {
            format!(
                "RETURN {}1{}",
                "CASE WHEN true THEN ".repeat(n),
                " END".repeat(n)
            )
        }),
        InputCap::new("nesting: function call", nested(2), |n| {
            format!("RETURN {}1{}", "abs(".repeat(n), ")".repeat(n))
        }),
        InputCap::new("nesting: UNION chain", nested(1), |n| {
            format!("RETURN 1 AS x{}", " UNION RETURN 1 AS x".repeat(n))
        }),
        InputCap::new("nesting: NEXT chain", nested(1), |n| {
            format!("RETURN 1 AS x{}", " NEXT RETURN x".repeat(n))
        }),
        InputCap::new("nesting: property chain", nested(1), |n| {
            format!("WITH {{a:null}} AS n RETURN n{}", ".a".repeat(n))
        }),
        InputCap::new("nesting: EXISTS subquery expression", nested(2), |n| {
            nested_subquery(Subquery::Exists, n)
        })
        .answering(Answer::True),
        InputCap::new("nesting: COUNT subquery expression", nested(2), |n| {
            nested_subquery(Subquery::Count, n)
        })
        .answering(Answer::One),
        InputCap::new("nesting: COLLECT subquery expression", nested(2), |n| {
            nested_subquery(Subquery::Collect, n)
        })
        .answering(Answer::OneWrappedInLists),
        InputCap::new("nesting: DEFINE PROCEDURE body", nested(2), |n| {
            format!(
                "{}RETURN 1 AS one{}",
                // One name per level: a callable name is defined once.
                (0..n)
                    .map(|level| format!("DEFINE PROCEDURE f{level}() {{ "))
                    .collect::<String>(),
                // A definition is followed by the query it serves, so every
                // level closes with one.
                " } RETURN 1 AS one".repeat(n)
            )
        })
        .answering(Answer::One)
        .gated(&[PreviewFeature::LocalCallables]),
        InputCap::new("nesting: COMBINE search source", nested(4), |n| {
            const SOURCE: &str = "VECTOR INDEX a FOR [1.0] LIMIT 10 WEIGHT 1.0";
            format!(
                "MATCH (node) SEARCH node IN ( {}COMBINE ( {SOURCE}, {SOURCE} ) USING WRRF{} ) \
                 RETURN count(node) AS found",
                "COMBINE ( ".repeat(n - 1),
                format!(" WEIGHT 1.0, {SOURCE} ) USING WRRF").repeat(n - 1)
            )
        })
        .answering(Answer::One)
        .gated(&[PreviewFeature::HybridSearch])
        // The one node every source finds: the sources name this index.
        .with_setup(&[
            "CREATE VECTOR INDEX a FOR (n:V) ON (n.e) OPTIONS {indexConfig: \
             {`vector.dimensions`: 1, `vector.similarity_function`: 'euclidean'}}",
            "CREATE (:V {e: [1.0]})",
        ]),
    ]
}
