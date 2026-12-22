//! Synthetic checks of the flatness detector and of the list ratchet. Pure:
//! no store, no measurement window. Plain functions, not `#[test]`s: this
//! binary holds one test because a sibling test thread would allocate
//! inside a measurement window, so the one test calls these first.
//!
//! The predicate under test is `net(8n) <= net(n) * 1.5 + 64 KiB`, where
//! 8n - n = 14,000 rows. A flat-by-the-predicate growth of `g` bytes per
//! extra row from a base of `b` bytes needs `b + 14,000 g <= 1.5 b + 65,536`,
//! so `g <= (0.5 b + 65,536) / 14,000`: at most 4.68 B/row from a zero base,
//! 4.79 B/row from 3,000 B. Growth under that is invisible BY DESIGN (the
//! blind spot); above it the case is detected.

use crate::corpus::{cases, BASE, EIGHT_X, EXTRA_ROWS};
use crate::corpus::{CaseId, Owner};
use crate::flatness::{
    budget_violations, check_list, violations, Budget, KnownNotFlat, KNOWN_NOT_FLAT,
};
use crate::report::{flat_net, growths, Growth, Measurement, FLAT_SLACK_BYTES};
use crate::vocabulary::ClauseKind;
use crate::vocabulary::Role;

fn growth(case: CaseId, net_base: u64, net_8x: u64) -> Growth {
    Growth {
        case,
        role: Role::NonBreaker,
        net_base,
        net_8x,
        meter_base: 0,
        meter_8x: 0,
        count_base: 0,
        count_8x: 0,
        bytes_base: 0,
        bytes_8x: 0,
    }
}

fn measurement(scale: usize, real_plain: u64, baseline: u64) -> Measurement {
    Measurement {
        case: CaseId::UnwindStream,
        owner: Owner::Clause(ClauseKind::Unwind),
        role: Role::NonBreaker,
        scale,
        statement: String::new(),
        real_plain_bytes: real_plain,
        alloc_count: 0,
        alloc_bytes: 0,
        real_profile_bytes: real_plain,
        baseline_bytes: baseline,
        meter_peak_bytes: 0,
    }
}

/// Every group of checks, in order; a failing assertion names its group.
pub fn run() {
    check_flat_boundary();
    check_clamp();
    check_blind_spot();
    check_budget();
    check_ratchet();
    check_list_shape();
}

fn check_flat_boundary() {
    // A flat pair, and a shrinking one.
    assert!(flat_net(170_085, 170_192));
    assert!(flat_net(3_286, 2_646));
    // The boundary is inclusive: 1.5 * 10,000 + 65,536 = 80,536.
    assert!(flat_net(10_000, 80_536));
    assert!(!flat_net(10_000, 80_537));
    // Zero base: only the 64 KiB term remains.
    assert!(flat_net(0, FLAT_SLACK_BYTES));
    assert!(!flat_net(0, FLAT_SLACK_BYTES + 1));
    // Materialising: net grows 8x.
    assert!(!flat_net(170_085, 8 * 170_085));
    // The record's verdict is the predicate behind the role gate.
    assert_eq!(growth(CaseId::UnwindStream, 0, 1 << 20).flat(), Some(false));
}

fn check_clamp() {
    // A plain run below the baseline nets zero, and a zero base has no
    // growth ratio.
    let rows = [
        measurement(BASE, 100, 11_348),
        measurement(EIGHT_X, 11_348 + 64, 11_348),
    ];
    let g = growths(&rows);
    assert_eq!((g[0].net_base, g[0].net_8x), (0, 64));
    assert_eq!(g[0].flat(), Some(true));
    assert_eq!(g[0].growth_real(), None);
}

fn check_blind_spot() {
    // 4 B per extra row from a 3,000 B base adds 56,000 B and is not
    // detected; 6 B per row adds 84,000 B and is.
    assert!(flat_net(3_000, 3_000 + 4 * EXTRA_ROWS));
    assert!(!flat_net(3_000, 3_000 + 6 * EXTRA_ROWS));
    // Its exact edge from a zero base: 4 B/row is invisible, 5 B/row is not.
    assert!(flat_net(0, 4 * EXTRA_ROWS));
    assert!(!flat_net(0, 5 * EXTRA_ROWS));
}

fn check_budget() {
    let budget = Budget {
        case: CaseId::UnwindStream,
        peak_slack_bytes: 1_000,
        count_per_row_milli: 2_000,
        bytes_per_row_milli: 100_000,
        reason: "synthetic",
    };
    let at = |net_8x, count_8x, bytes_8x| Growth {
        net_base: 10_000,
        net_8x,
        count_base: 100,
        count_8x,
        bytes_base: 1_000,
        bytes_8x,
        ..growth(CaseId::UnwindStream, 0, 0)
    };
    // 14,000 extra rows at 2 allocations and 100 bytes each: 28,000 and
    // 1,400,000 on top of the base. Exactly at a limit is within the budget;
    // one past any is not.
    let (count_max, bytes_max) = (100 + 28_000, 1_000 + 1_400_000);
    assert!(budget_violations(&at(11_000, count_max, bytes_max), &budget).is_empty());
    for (g, what) in [
        (at(11_001, count_max, bytes_max), "net peak bytes"),
        (at(11_000, count_max + 1, bytes_max), "allocation count"),
        (at(11_000, count_max, bytes_max + 1), "allocated bytes"),
    ] {
        let found = budget_violations(&g, &budget);
        assert_eq!(found.len(), 1, "{what}");
        assert!(found[0].contains(what) && found[0].contains("regression"));
    }
    // An unlisted NonBreaker with no budget is told to get one.
    let missing = violations(&[growth(CaseId::TopKSmall, 0, 0)], &[]);
    assert_eq!(missing.len(), 1);
    assert!(missing[0].contains("no budget"));
}

fn check_ratchet() {
    let list = [KnownNotFlat {
        case: CaseId::LimitWindow,
        ticket: "REL8-1",
        reason: "synthetic",
    }];
    assert!(violations(
        &[
            growth(CaseId::UnwindStream, 100, 100),
            growth(CaseId::LimitWindow, 100, 1_000_000)
        ],
        &list
    )
    .is_empty());
    let fixed = violations(&[growth(CaseId::LimitWindow, 100, 100)], &list);
    assert_eq!(fixed.len(), 1);
    assert!(fixed[0].contains("Remove its entry") && fixed[0].contains("REL8-1"));
    let regressed = violations(&[growth(CaseId::UnwindStream, 100, 1_000_000)], &list);
    assert_eq!(regressed.len(), 1);
    assert!(regressed[0].contains("regression"));
    // Breakers are never judged, and ExpandCount is excluded.
    let mut breaker = growth(CaseId::Collect, 100, 1_000_000);
    breaker.role = Role::Breaker;
    assert!(violations(&[breaker], &list).is_empty());
    assert!(violations(&[growth(CaseId::ExpandCount, 0, 1_000_000)], &list).is_empty());
}

fn check_list_shape() {
    let corpus = cases();
    assert_eq!(check_list(KNOWN_NOT_FLAT, &corpus), Vec::<String>::new());
    let entry = |case, ticket| KnownNotFlat {
        case,
        ticket,
        reason: "synthetic",
    };
    let refused = |entries: &[KnownNotFlat], needle: &str| {
        let found = check_list(entries, &corpus);
        assert!(
            found.iter().any(|m| m.contains(needle)),
            "{needle:?} not in {found:?}"
        );
    };
    refused(&[entry(CaseId::Collect, "REL8-1")], "not a NonBreaker");
    refused(
        &[
            entry(CaseId::LimitWindow, "REL8-1"),
            entry(CaseId::LimitWindow, "REL8-2"),
        ],
        "listed twice",
    );
    refused(&[entry(CaseId::LimitWindow, "LABS-1")], "REL8-<digits>");
    refused(&[entry(CaseId::LimitWindow, "REL8-")], "REL8-<digits>");
    refused(&[entry(CaseId::ExpandCount, "REL8-1")], "needs exactly one");
}
