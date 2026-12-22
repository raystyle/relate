//! Statement-shape and statement-deadline fixtures shared by the
//! planning-cancellation tests (ADR-0979) and the nesting-cap tables
//! (ADR-0257): the nested-subquery statement builder, a bounded wait for a
//! statement deadline to fire, and a token whose deadline has already
//! passed. One copy for the engine's integration tests, its lib tests and
//! the connection's plan-only unit tests.

use std::time::{Duration, Instant};

use relate_core::CancelToken;

/// The subquery expression a nested statement repeats.
#[derive(Clone, Copy, Debug)]
pub enum Subquery {
    Exists,
    Count,
    Collect,
}

impl Subquery {
    fn opener(self) -> &'static str {
        match self {
            Self::Exists => "EXISTS { RETURN ",
            Self::Count => "COUNT { RETURN ",
            Self::Collect => "COLLECT { RETURN ",
        }
    }
}

/// `RETURN <subquery>… 1 …}` with `subquery` nested `depth` deep.
pub fn nested(subquery: Subquery, depth: usize) -> String {
    format!(
        "RETURN {}1{}",
        subquery.opener().repeat(depth),
        " }".repeat(depth)
    )
}

/// A statement of `EXISTS` subqueries nested `depth` deep.
pub fn nested_exists(depth: usize) -> String {
    nested(Subquery::Exists, depth)
}

/// Wait for `token`'s statement deadline to fire: the timer's own event,
/// never a measured duration, bounded by [`crate::LEG_BUDGET`] so a deadline
/// that never fires fails the test instead of hanging it.
pub fn wait_timed_out(token: &CancelToken, what: &str) {
    let give_up = Instant::now() + crate::LEG_BUDGET;
    while !token.timed_out() {
        assert!(Instant::now() < give_up, "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A token whose statement deadline has already passed.
pub fn expired_token() -> CancelToken {
    let token = CancelToken::new();
    let _armed = relate_core::deadline::arm(&token, Some(Duration::from_millis(1)));
    wait_timed_out(&token, "the deadline fires");
    token
}
