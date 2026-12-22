//! The traversal-depth admission limit (ADR-0466, ADR-0843).
//!
//! Explicit variable-length hop bounds (`*1..N`, `*..N`, `{1,N}`) on general
//! path-enumeration queries are bounded at statement admission to protect
//! against accidental exponential traversal work. Every walk engine in Relate
//! runs on an explicit heap stack (ADR-0758), so native stack overflow is no
//! longer a hazard; trail-or-stricter shortest-path selectors and
//! `shortestPath()` / `allShortestPaths()` expressions are exempt because they
//! run on the iterative BFS shortest-route engine (ADR-0843).
//!
//! The limit protects the process from a query that asks for excessive
//! traversal work, not a database capability limit: raising it up to
//! [`MAX_TRAVERSAL_DEPTH_CEILING`] is a deliberate opt-in.

use crate::{Error, Result};

/// Hops an explicit traversal bound may ask for without opting in
/// (`--max-traversal-depth` / `RELATE_MAX_TRAVERSAL_DEPTH`).
pub const MAX_TRAVERSAL_DEPTH: u32 = 500;

/// The largest `--max-traversal-depth` value an open accepts (ADR-0843).
pub const MAX_TRAVERSAL_DEPTH_CEILING: u32 = 10_000;

/// Validate a caller-supplied traversal depth. `name` is the flag or
/// variable the caller read it from, so the error is self-explaining.
pub fn require_traversal_depth(name: &str, n: u32) -> Result<u32> {
    if (1..=MAX_TRAVERSAL_DEPTH_CEILING).contains(&n) {
        Ok(n)
    } else {
        Err(Error::semantic(format!(
            "invalid {name}: must be between 1 and {MAX_TRAVERSAL_DEPTH_CEILING}"
        )))
    }
}

/// The user-facing rejection for a query whose explicit hop bound asks for
/// more than the admission limit. `limit` is the resolved admission limit
/// the query ran against; the wording states what the limit protects, that
/// it is not a database limit, and how far it can be raised
/// ([`MAX_TRAVERSAL_DEPTH_CEILING`]). A bound above the ceiling is
/// admitted by no setting, so that message offers only lowering the bound
/// to the resolved limit as the remedy.
pub fn traversal_depth_exceeded_message(requested: u32, limit: u32) -> String {
    let ceiling = MAX_TRAVERSAL_DEPTH_CEILING;
    let preamble = format!(
        "This query allows paths up to {} hops. This is a safety limit protecting \
         against excessive traversal (not a database limit)",
        group_thousands(requested)
    );
    if requested > ceiling {
        // No setting admits this bound: the only remedy is a smaller one.
        format!(
            "{preamble}. The maximum traversal-depth limit is {ceiling}, \
             so lower the path bound to {limit} or less."
        )
    } else {
        format!(
            "{preamble} — lower the path bound, or raise the traversal-depth \
             limit (up to {ceiling})."
        )
    }
}

/// `1000000` -> `1,000,000`.
fn group_thousands(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_limits_accept_the_range_and_reject_zero_and_over_ceiling() {
        assert_eq!(
            require_traversal_depth("--max-traversal-depth", 1).unwrap(),
            1
        );
        assert_eq!(
            require_traversal_depth("--max-traversal-depth", MAX_TRAVERSAL_DEPTH_CEILING).unwrap(),
            MAX_TRAVERSAL_DEPTH_CEILING
        );
        for bad in [0, MAX_TRAVERSAL_DEPTH_CEILING + 1] {
            let error = require_traversal_depth("--max-traversal-depth", bad).unwrap_err();
            assert_eq!(
                error.to_string(),
                "semantic error: invalid --max-traversal-depth: must be between 1 and 10000"
            );
        }
        assert_eq!(MAX_TRAVERSAL_DEPTH, 500);
    }

    #[test]
    fn message_names_the_bound_and_ceiling_without_naming_a_cli_flag() {
        let message = traversal_depth_exceeded_message(600, MAX_TRAVERSAL_DEPTH);
        assert_eq!(
            message,
            "This query allows paths up to 600 hops. This is a safety limit \
             protecting against excessive traversal (not a database limit) — lower the \
             path bound, or raise the traversal-depth limit (up to 10000)."
        );
        assert!(!message.contains("--max-traversal-depth"));
        // Above the ceiling no setting admits the query: raising the limit is not offered.
        let message = traversal_depth_exceeded_message(1_000_000, MAX_TRAVERSAL_DEPTH);
        assert_eq!(
            message,
            "This query allows paths up to 1,000,000 hops. This is a safety limit \
             protecting against excessive traversal (not a database limit). \
             The maximum traversal-depth limit is 10000, so lower the path bound \
             to 500 or less."
        );
        assert!(!message.contains("--max-traversal-depth"));
    }

    #[test]
    fn group_thousands_inserts_commas() {
        assert_eq!(group_thousands(500), "500");
        assert_eq!(group_thousands(1_000), "1,000");
        assert_eq!(group_thousands(1_000_000), "1,000,000");
    }
}
