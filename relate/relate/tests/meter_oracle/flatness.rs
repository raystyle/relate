//! The flatness assertion: a NonBreaker must not retain in proportion to the
//! row count (ADR-0555: only declared breakers do).
//!
//! The oracle runs on one query thread, so a flat case's numbers repeat
//! exactly from run to run (docs/testing/memory-meter-oracle.md). Each
//! asserted case therefore carries a [`Budget`], tighter than the report's
//! 1.5x + 64 KiB predicate: net peak growth from `n` to `8n` is capped at a
//! small slack, and the allocation count and total allocated bytes at a
//! per-extra-row rate, taken from the measured numbers of both platforms (a
//! growth *factor* would stay near 8x whatever the per-row cost, so only a
//! rate catches one more allocation per row). A new NonBreaker with no budget fails until it gets one.
//!
//! Some NonBreakers are not flat today. They are listed in
//! [`KNOWN_NOT_FLAT`], each with its ticket, and the list is a ratchet that
//! only shrinks:
//!
//! - a listed case that measures flat FAILS the test: remove it from the
//!   list, in the PR that fixed it;
//! - an unlisted NonBreaker that is not flat FAILS the test: that is a new
//!   regression, not a reason to add a row;
//! - adding an entry is a regression, not a fix. A reviewer rejects a diff
//!   that grows [`KNOWN_NOT_FLAT`].
//!
//! [`check_list`] pins the list's own shape (no duplicates, no Breaker, a
//! well-formed ticket per row).

use crate::classify::role_of;
use crate::corpus::{Case, CaseId, EXTRA_ROWS};
use crate::report::Growth;
use crate::vocabulary::Role;

/// One NonBreaker that is known not to be flat.
pub struct KnownNotFlat {
    pub case: CaseId,
    /// The ticket that owns the fix, `REL8-<digits>`.
    pub ticket: &'static str,
    pub reason: &'static str,
}

/// The shrink-only list. Do not add to it.
pub const KNOWN_NOT_FLAT: &[KnownNotFlat] = &[
    KnownNotFlat {
        case: CaseId::LimitWindow,
        ticket: "REL8-3893",
        reason: "a label scan copies the id list before the window cuts it",
    },
    KnownNotFlat {
        case: CaseId::TopKSmall,
        ticket: "REL8-3893",
        reason: "a label scan copies the id list before the top-k heap sees it",
    },
    KnownNotFlat {
        case: CaseId::OptionalMatch,
        ticket: "REL8-3893",
        reason: "a label scan copies the id list before the optional match",
    },
    KnownNotFlat {
        case: CaseId::PatternComprehension,
        ticket: "REL8-3893",
        reason: "label-scan id copy; its meter term (grows 4.9x) is also unexplained",
    },
    KnownNotFlat {
        case: CaseId::VarLengthExpand,
        ticket: "REL8-3894",
        reason: "variable-length expansion retains in proportion to the paths reached",
    },
    KnownNotFlat {
        case: CaseId::Quantifier,
        ticket: "REL8-3895",
        reason: "the quantifier materialises its list before testing it",
    },
];

/// What a flat NonBreaker may grow by from `n` to `8n`.
pub struct Budget {
    pub case: CaseId,
    /// Net real peak growth allowed, in bytes: the measured drift between
    /// the two scales plus the difference between platforms, rounded up.
    pub peak_slack_bytes: u64,
    /// Allocations per extra row, times 1000:
    /// `count(8n) - count(n) <= (8n - n) * count_per_row_milli / 1000`.
    pub count_per_row_milli: u64,
    /// The same for the bytes requested in all.
    pub bytes_per_row_milli: u64,
    /// Why the factors are what they are.
    pub reason: &'static str,
}

/// The asserted flat NonBreakers. Never loosen a row to make a run pass.
const BUDGETS: &[Budget] = &[
    Budget {
        case: CaseId::UnwindStream,
        peak_slack_bytes: 8192,
        count_per_row_milli: 4100,
        bytes_per_row_milli: 300000,
        reason: "streams a generated list one row at a time: about 4 allocations and 300 bytes per row, peak flat",
    },
    Budget {
        case: CaseId::ScanFilter,
        peak_slack_bytes: 4096,
        count_per_row_milli: 20,
        bytes_per_row_milli: 700,
        reason: "a count over a filtered scan allocates per batch: well under one allocation per row",
    },
    Budget {
        case: CaseId::SubqueryScalar,
        peak_slack_bytes: 4096,
        count_per_row_milli: 56100,
        bytes_per_row_milli: 3500000,
        reason: "one scalar subquery run per row: about 56 allocations per row, peak flat",
    },
    Budget {
        case: CaseId::LoadCsv,
        peak_slack_bytes: 262144,
        count_per_row_milli: 16100,
        bytes_per_row_milli: 750000,
        reason: "about 16 allocations per row; the peak grows by about 230 KB with the input file, so the reader holds more of the file than one row (a finding, covered by the slack)",
    },
];

/// The messages for one growth outside its budget.
pub fn budget_violations(g: &Growth, b: &Budget) -> Vec<String> {
    let mut found = Vec::new();
    let mut over = |what: &str, base: u64, big: u64, allowance: u64| {
        let allowed = base + allowance;
        if big > allowed {
            found.push(format!(
                "{:?} is a NonBreaker and grew past its budget: {what} {base} at n, {big} \
                 at 8n, allowed {allowed}. This is a regression; fix the operator \
                 (ADR-0555). Do not loosen the budget or list the case.",
                g.case
            ));
        }
    };
    over("net peak bytes", g.net_base, g.net_8x, b.peak_slack_bytes);
    over(
        "allocation count",
        g.count_base,
        g.count_8x,
        EXTRA_ROWS * b.count_per_row_milli / 1000,
    );
    over(
        "allocated bytes",
        g.bytes_base,
        g.bytes_8x,
        EXTRA_ROWS * b.bytes_per_row_milli / 1000,
    );
    found
}

/// A NonBreaker the assertion does not read.
struct Excluded {
    case: CaseId,
    reason: &'static str,
}

/// NonBreakers the assertion does not read, with the reason.
const EXCLUDED: &[Excluded] = &[Excluded {
    case: CaseId::ExpandCount,
    // A plain run and a PROFILE run of this statement take different paths
    // (plain nets 0 bytes at every scale, PROFILE grows), so the plain
    // run's flat verdict says nothing about the operator: a harness artifact.
    reason: "plain and PROFILE runs take different paths; the plain net is 0 at every scale",
}];

fn ticket_is_well_formed(ticket: &str) -> bool {
    ticket
        .strip_prefix("REL8-")
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// The row that gives a NonBreaker its standing.
enum Home<'a> {
    Excluded,
    Listed(&'a KnownNotFlat),
    Budgeted(&'static Budget),
}

/// Every row that claims `case`, in precedence order: a well formed set of
/// tables gives each NonBreaker exactly one.
fn homes(case: CaseId, list: &[KnownNotFlat]) -> Vec<Home<'_>> {
    let excluded = EXCLUDED
        .iter()
        .filter(|e| e.case == case)
        .map(|_| Home::Excluded);
    let listed = list.iter().filter(|e| e.case == case).map(Home::Listed);
    let budgeted = BUDGETS
        .iter()
        .filter(|b| b.case == case)
        .map(Home::Budgeted);
    excluded.chain(listed).chain(budgeted).collect()
}

/// Every message for a growth that breaks the standing of its case; empty
/// when the corpus is where the list says it is.
pub fn violations(growths: &[Growth], list: &[KnownNotFlat]) -> Vec<String> {
    let mut found = Vec::new();
    for g in growths {
        // A Breaker has no verdict: it may grow.
        let Some(verdict) = g.flat() else { continue };
        match homes(g.case, list).first() {
            Some(Home::Excluded) => {}
            Some(Home::Listed(entry)) if verdict => found.push(format!(
                "{:?} now measures flat (net {} B at n, {} B at 8n): the fix for {} \
                 landed. Remove its entry from KNOWN_NOT_FLAT in \
                 meter_oracle/flatness.rs; the list may only shrink.",
                g.case, g.net_base, g.net_8x, entry.ticket
            )),
            Some(Home::Listed(_)) => {}
            Some(Home::Budgeted(budget)) => found.extend(budget_violations(g, budget)),
            None => found.push(format!(
                "{:?} is a NonBreaker with no budget, no exclusion and no \
                 KNOWN_NOT_FLAT row: give it a Budget from its measured numbers.",
                g.case
            )),
        }
    }
    found
}

/// One row of any table, as the row checks see it.
struct Row {
    case: CaseId,
    reason: &'static str,
}

/// The checks every table's rows share: a reason, one row per case, and a
/// case that is a NonBreaker of the corpus.
fn row_problems(table: &str, rows: &[Row], corpus: &[Case]) -> Vec<String> {
    let mut found = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let case = row.case;
        if row.reason.is_empty() {
            found.push(format!("{case:?} has a row in {table} without a reason"));
        }
        if rows[..i].iter().any(|prior| prior.case == case) {
            found.push(format!("{case:?} is listed twice in {table}"));
        }
        match corpus.iter().find(|c| c.id == case) {
            None => found.push(format!("{case:?} in {table} is not in the corpus")),
            Some(c) if role_of(c) != Role::NonBreaker => found.push(format!(
                "{case:?} in {table} is not a NonBreaker; only NonBreakers belong there"
            )),
            Some(_) => {}
        }
    }
    found
}

/// What only one table's rows must satisfy.
fn shape_problems(list: &[KnownNotFlat]) -> Vec<String> {
    let tickets = list
        .iter()
        .filter(|e| !ticket_is_well_formed(e.ticket))
        .map(|e| format!("{:?}: ticket {:?} is not REL8-<digits>", e.case, e.ticket));
    let rates = BUDGETS
        .iter()
        .filter(|b| b.count_per_row_milli == 0 || b.bytes_per_row_milli == 0)
        .map(|b| format!("{:?}: a zero per-row rate is not a budget", b.case));
    tickets.chain(rates).collect()
}

/// The tables' own invariants, against the corpus: every message for a
/// violation, empty when they are well formed.
pub fn check_list(list: &[KnownNotFlat], corpus: &[Case]) -> Vec<String> {
    let rows_of = |cases: &mut dyn Iterator<Item = (CaseId, &'static str)>| {
        cases
            .map(|(case, reason)| Row { case, reason })
            .collect::<Vec<_>>()
    };
    let mut found = row_problems(
        "EXCLUDED",
        &rows_of(&mut EXCLUDED.iter().map(|e| (e.case, e.reason))),
        corpus,
    );
    found.extend(row_problems(
        "KNOWN_NOT_FLAT",
        &rows_of(&mut list.iter().map(|e| (e.case, e.reason))),
        corpus,
    ));
    found.extend(row_problems(
        "BUDGETS",
        &rows_of(&mut BUDGETS.iter().map(|b| (b.case, b.reason))),
        corpus,
    ));
    found.extend(shape_problems(list));
    for case in corpus.iter().filter(|c| role_of(c) == Role::NonBreaker) {
        let n = homes(case.id, list).len();
        if n != 1 {
            found.push(format!(
                "{:?} is a NonBreaker with {n} of exclusion, list row and budget; it needs exactly one",
                case.id
            ));
        }
    }
    found
}
