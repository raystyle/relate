//! The work oracle: a statement's front-end work (parse, lower, bind, plan,
//! no execution) is bounded by an allocation count linear in its text.
//!
//! Allocation count, not wall-clock (runner speed) and not plan size (an
//! exponential walk can leave a linear plan): at one query thread the count
//! of one `EXPLAIN` is exact and repeatable.

use relate_test_support::counting_alloc::{allocs, reset_counts};
use std::panic::{catch_unwind, AssertUnwindSafe};

/// A linear budget: `per_byte` for every byte of statement text plus a
/// `fixed` part any statement may spend whatever its length.
#[derive(Clone, Copy)]
pub struct Budget {
    pub per_byte: u64,
    pub fixed: u64,
}

impl Budget {
    /// The most a statement of `len` bytes may spend.
    pub const fn of(self, len: usize) -> u64 {
        self.per_byte * len as u64 + self.fixed
    }
}

/// Allocations the front end may spend. Measured inputs sit at 14 per byte
/// at the 99.9th percentile; pathological ones at 1,100 to 167,000.
pub const ALLOCS: Budget = Budget {
    per_byte: 200,
    fixed: 50_000,
};

/// Walk visits (the shared IR walkers' node count, `fuzz-counters` builds
/// only) the front end may spend.
pub const WALK: Budget = Budget {
    per_byte: 40,
    fixed: 2_000,
};

/// The two budgets a verdict is judged under. [`Limits::DEFAULT`] is the
/// oracle; a test may pass lower ones to drive a real finding through the
/// tooling (the minimiser) without a global switch.
#[derive(Clone, Copy)]
pub struct Limits {
    pub allocs: Budget,
    pub walk: Budget,
}

impl Limits {
    /// The oracle's own budgets.
    pub const DEFAULT: Limits = Limits {
        allocs: ALLOCS,
        walk: WALK,
    };
}

/// The most allocations a statement of `len` bytes may spend.
pub fn bound(len: usize) -> u64 {
    ALLOCS.of(len)
}

/// The most walk visits a statement of `len` bytes may spend.
pub fn walk_bound(len: usize) -> u64 {
    WALK.of(len)
}

/// What the engine answered, not whether it was within bound.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    /// A plan came back.
    Planned,
    /// A typed query rejection came back (syntax, semantic, type, cap): fine.
    Rejected,
    /// The engine answered with an internal, storage or I/O failure: a
    /// statement the generator makes must never reach one.
    Failed,
    /// The engine panicked.
    Panicked,
}

impl Outcome {
    fn tag(self) -> u8 {
        match self {
            Outcome::Planned => 1,
            Outcome::Rejected => 2,
            Outcome::Panicked => 3,
            Outcome::Failed => 4,
        }
    }
}

#[cfg(feature = "fuzz-counters")]
use relate_ir::{reset_visits, visits};
#[cfg(not(feature = "fuzz-counters"))]
fn reset_visits() {}
#[cfg(not(feature = "fuzz-counters"))]
fn visits() -> u64 {
    0
}

/// One measured `EXPLAIN`.
#[derive(Clone, Copy, Debug)]
pub struct Measurement {
    pub len: usize,
    pub allocs: u64,
    /// Walk visits; always 0 without the `fuzz-counters` feature.
    pub visits: u64,
    pub outcome: Outcome,
}

/// The oracle's judgement of one measurement.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Within,
    OverBound,
    /// The shared walkers visited more nodes than the text length allows:
    /// work repeated without allocating (`fuzz-counters` builds only).
    OverWalk,
    Panicked,
    Failed,
}

impl Verdict {
    /// A byte standing for the verdict, folded into the run digest.
    pub fn tag(self) -> u8 {
        match self {
            Verdict::Within => 0,
            Verdict::OverBound => 1,
            Verdict::Panicked => 2,
            Verdict::Failed => 3,
            Verdict::OverWalk => 4,
        }
    }

    /// Whether this verdict is a finding.
    pub fn is_finding(self) -> bool {
        self != Verdict::Within
    }
}

/// Judge `allocs` spent by a statement of `len` bytes: the whole oracle,
/// apart from the measuring.
pub fn judge(len: usize, allocs: u64, visits: u64, outcome: Outcome) -> Verdict {
    judge_under(&Limits::DEFAULT, len, allocs, visits, outcome)
}

/// [`judge`] under `limits`.
pub fn judge_under(
    limits: &Limits,
    len: usize,
    allocs: u64,
    visits: u64,
    outcome: Outcome,
) -> Verdict {
    match outcome {
        Outcome::Panicked => Verdict::Panicked,
        Outcome::Failed => Verdict::Failed,
        Outcome::Planned | Outcome::Rejected if allocs > limits.allocs.of(len) => {
            Verdict::OverBound
        }
        Outcome::Planned | Outcome::Rejected if visits > limits.walk.of(len) => Verdict::OverWalk,
        Outcome::Planned | Outcome::Rejected => Verdict::Within,
    }
}

impl Measurement {
    pub fn verdict(&self) -> Verdict {
        self.verdict_under(&Limits::DEFAULT)
    }

    /// The verdict under `limits`.
    pub fn verdict_under(&self, limits: &Limits) -> Verdict {
        judge_under(limits, self.len, self.allocs, self.visits, self.outcome)
    }

    /// The outcome tag and verdict tag, for the digest.
    pub fn digest_bytes(&self) -> [u8; 2] {
        [self.outcome.tag(), self.verdict().tag()]
    }
}

/// `EXPLAIN` `statement` once and count the allocations of that one call.
/// The caller has warmed the connection up, so one-time lazy state is not
/// billed to the statement.
pub fn measure(conn: &mut relate::Connection, statement: &str) -> Measurement {
    let explain = format!("EXPLAIN {statement}");
    reset_counts();
    reset_visits();
    let result = catch_unwind(AssertUnwindSafe(|| conn.query(&explain).map(|_| ())));
    let spent = allocs();
    let visited = visits();
    let outcome = match result {
        Ok(Ok(())) => Outcome::Planned,
        Ok(Err(relate::Error::Internal(_) | relate::Error::Storage(_) | relate::Error::Io(_))) => {
            Outcome::Failed
        }
        Ok(Err(_)) => Outcome::Rejected,
        Err(_) => Outcome::Panicked,
    };
    Measurement {
        len: statement.len(),
        allocs: spent,
        visits: visited,
        outcome,
    }
}

/// Statements run once before any measuring, so lazily built engine state
/// is not charged to the first input.
const WARM_UP: &[&str] = &[
    "RETURN 1",
    "MATCH (n:L)-[:R]->(m) WHERE EXISTS { RETURN 1 } RETURN count(*)",
    "RETURN [x IN [1, 2] WHERE x > 1 | x] AS xs",
];

/// An in-memory connection, warmed up.
pub fn warm_connection() -> (relate::Database, relate::Connection) {
    let db = relate::Database::open(":memory:").expect("an in-memory store opens");
    let mut conn = db.connect().expect("a connection opens");
    for statement in WARM_UP {
        measure(&mut conn, statement);
    }
    (db, conn)
}

/// Fold `bytes` into a 64-bit FNV-1a hash.
pub fn fnv(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// FNV-1a's offset basis, the empty hash.
pub const FNV_BASIS: u64 = 0xcbf2_9ce4_8422_2325;

/// The canary: the oracle logic against synthetic allocation counts. A
/// check that cannot fail is no check; this fails the run if `judge` ever
/// passes a count over the bound, fails one under it, or lets a panic or an internal failure by.
pub fn canary() {
    const CANARY_LENS: [usize; 4] = [0, 1, 100, 4000];
    for len in CANARY_LENS {
        let limit = bound(len);
        assert_eq!(judge(len, limit, 0, Outcome::Planned), Verdict::Within);
        assert_eq!(
            judge(len, limit + 1, 0, Outcome::Planned),
            Verdict::OverBound
        );
        assert_eq!(
            judge(len, limit + 1, 0, Outcome::Rejected),
            Verdict::OverBound
        );
        assert_eq!(judge(len, 0, 0, Outcome::Rejected), Verdict::Within);
        assert_eq!(judge(len, 0, 0, Outcome::Panicked), Verdict::Panicked);
        assert_eq!(judge(len, 0, 0, Outcome::Failed), Verdict::Failed);
    }
    assert_eq!(bound(100), 200 * 100 + 50_000);
    for len in CANARY_LENS {
        let limit = walk_bound(len);
        assert_eq!(judge(len, 0, limit, Outcome::Planned), Verdict::Within);
        assert_eq!(
            judge(len, 0, limit + 1, Outcome::Planned),
            Verdict::OverWalk
        );
        assert_eq!(
            judge(len, 0, limit + 1, Outcome::Rejected),
            Verdict::OverWalk
        );
        // A count over the allocation bound is reported as that, first.
        assert_eq!(
            judge(len, bound(len) + 1, limit + 1, Outcome::Planned),
            Verdict::OverBound
        );
    }
}
