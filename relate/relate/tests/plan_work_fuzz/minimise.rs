//! The minimiser: a failing statement shrunk to a short one that fails the
//! same way, ready to paste as a replay row (`corpus/<name>.cypher`).
//!
//! Two moves, repeated until neither shrinks the statement or the budget
//! ends: delta debugging over the statement's units (words, single
//! characters, whitespace runs), and unwrapping a balanced `{ ... }` group
//! (dropped whole, or replaced by its body). A candidate is kept only if it
//! still fails with the same verdict, so a candidate that no longer parses is
//! dropped, never mistaken for a smaller reproduction. The result is a pure
//! function of the statement, the predicate and the budget.

use crate::oracle::{measure, Limits, Outcome, Verdict};

/// Predicate evaluations one minimisation may spend. A run that hits it
/// returns the smallest statement found so far.
pub const DEFAULT_BUDGET: usize = 3000;

/// The pieces a statement is cut into: a run of word characters, a run of
/// whitespace, or one other character. Concatenated they are the statement.
fn units(text: &str) -> Vec<&str> {
    let class = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            1
        } else if c.is_whitespace() {
            2
        } else {
            0
        }
    };
    let mut out = Vec::new();
    let mut start = 0;
    let mut prev: Option<(usize, char)> = None;
    for (at, c) in text.char_indices() {
        if let Some((_, p)) = prev {
            if class(c) == 0 || class(c) != class(p) {
                out.push(&text[start..at]);
                start = at;
            }
        }
        prev = Some((at, c));
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// The statement with the balanced `{ ... }` groups of `text` each tried as
/// a drop and as an unwrap: `(open, close)` byte offsets of every group.
fn groups(text: &str) -> Vec<(usize, usize)> {
    let mut open = Vec::new();
    let mut out = Vec::new();
    for (at, c) in text.char_indices() {
        match c {
            '{' => open.push(at),
            '}' => {
                if let Some(start) = open.pop() {
                    out.push((start, at));
                }
            }
            _ => {}
        }
    }
    out.sort();
    out
}

struct Search<'a, F: FnMut(&str) -> bool> {
    fails: &'a mut F,
    left: usize,
}

impl<F: FnMut(&str) -> bool> Search<'_, F> {
    /// Whether `candidate` still fails; spends one evaluation.
    fn keeps(&mut self, candidate: &str) -> bool {
        if self.left == 0 {
            return false;
        }
        self.left -= 1;
        (self.fails)(candidate)
    }

    /// One delta-debugging pass over the units. Returns the shrunk text.
    fn ddmin(&mut self, text: &str) -> String {
        let mut parts: Vec<String> = units(text).into_iter().map(str::to_owned).collect();
        let mut chunk = parts.len().div_ceil(2).max(1);
        loop {
            let mut start = 0;
            while start < parts.len() && self.left > 0 {
                let end = (start + chunk).min(parts.len());
                let candidate: String = parts[..start]
                    .iter()
                    .chain(&parts[end..])
                    .map(String::as_str)
                    .collect();
                if self.keeps(&candidate) {
                    parts.drain(start..end);
                } else {
                    start = end;
                }
            }
            if chunk == 1 || self.left == 0 {
                break;
            }
            chunk = chunk.div_ceil(2);
        }
        parts.concat()
    }

    /// Try every `{ ... }` group of `text` dropped, then unwrapped.
    fn unwrap_groups(&mut self, text: &str) -> String {
        let mut text = text.to_owned();
        let mut at = 0;
        while let Some(&(open, close)) = groups(&text).get(at) {
            let dropped = format!("{}{}", &text[..open], &text[close + 1..]);
            let unwrapped = format!(
                "{}{}{}",
                &text[..open],
                &text[open + 1..close],
                &text[close + 1..]
            );
            if self.keeps(&dropped) {
                text = dropped;
            } else if self.keeps(&unwrapped) {
                text = unwrapped;
            } else {
                at += 1;
            }
        }
        text
    }
}

/// Shrink `text` while `fails` holds, within `budget` evaluations. `fails`
/// must hold for `text` itself.
pub fn shrink_by(text: &str, budget: usize, mut fails: impl FnMut(&str) -> bool) -> String {
    let mut search = Search {
        fails: &mut fails,
        left: budget,
    };
    let mut best = text.to_owned();
    while search.left > 0 {
        let unwrapped = search.unwrap_groups(&best);
        let next = search.ddmin(&unwrapped);
        if next.len() >= best.len() {
            break;
        }
        best = next;
    }
    best
}

/// Shrink a failing `text` against the oracle: the result fails with the same
/// verdict as `text` did.
pub fn shrink(conn: &mut relate::Connection, text: &str, verdict: Verdict) -> String {
    shrink_by(text, DEFAULT_BUDGET, |candidate| {
        measure(conn, candidate).verdict() == verdict
    })
}

/// Words and punctuation of `text`: its size in tokens.
pub fn token_count(text: &str) -> usize {
    units(text)
        .iter()
        .filter(|unit| !unit.chars().all(char::is_whitespace))
        .count()
}

/// The minimiser's own checks, run from the one test that owns the
/// process-global allocation counters (a sibling `#[test]` would allocate
/// inside a measurement window).
pub fn self_check() {
    mod checks {
        use super::*;

        pub(super) fn units_concatenate_to_the_statement() {
            for text in ["", "a", "RETURN  1 + x_2;", "MATCH (n) {  }", "é ü{}"] {
                assert_eq!(units(text).concat(), text);
            }
        }

        pub(super) fn a_failure_buried_in_noise_shrinks_to_its_core() {
            let text =
                "MATCH (a)-[:R]->(b) WHERE b.x = 1 RETURN EXISTS { MATCH (c) RETURN 1 } AS e, a, b";
            let mut calls = 0;
            let small = shrink_by(text, 500, |s| {
                calls += 1;
                s.contains("EXISTS")
            });
            assert_eq!(small, "EXISTS");
            assert!(calls < 500);
        }

        pub(super) fn nesting_is_unwrapped_to_the_depth_the_failure_needs() {
            let text = "RETURN EXISTS { RETURN EXISTS { RETURN EXISTS { RETURN 1 } } }";
            // fails while at least two EXISTS remain
            let small = shrink_by(text, 500, |s| s.matches("EXISTS").count() >= 2);
            assert_eq!(small.matches("EXISTS").count(), 2);
            assert!(small.len() < text.len() / 2, "{small}");
        }

        pub(super) fn a_candidate_that_stops_failing_is_never_kept() {
            let text = "a b c d";
            // Fails only for the exact text and one smaller form.
            let small = shrink_by(text, 100, |s| s == text || s == "b c d");
            assert_eq!(small, "b c d");
        }

        pub(super) fn the_budget_bounds_the_work() {
            let text = "x ".repeat(200);
            let mut calls = 0;
            let _ = shrink_by(&text, 25, |_| {
                calls += 1;
                true
            });
            assert!(calls <= 25, "{calls}");
        }

        pub(super) fn the_result_is_a_function_of_the_input() {
            let text = "WITH 1 AS a RETURN EXISTS { RETURN a } AS e";
            let run = || shrink_by(text, 300, |s| s.contains("EXISTS") && s.contains('a'));
            assert_eq!(run(), run());
        }
    }
    checks::units_concatenate_to_the_statement();
    checks::a_failure_buried_in_noise_shrinks_to_its_core();
    checks::nesting_is_unwrapped_to_the_depth_the_failure_needs();
    checks::a_candidate_that_stops_failing_is_never_kept();
    checks::the_budget_bounds_the_work();
    checks::the_result_is_a_function_of_the_input();
}

/// The oracle plumbing: shrinking against a live connection keeps the verdict
/// of the statement it was given and never grows it. (Every statement the
/// smoke generates is within the bound, so this runs the real predicate on a
/// passing one; a failing one is the nightly's.)
pub fn self_check_against_the_oracle(conn: &mut relate::Connection) {
    let text = "MATCH (n) WHERE EXISTS { MATCH (n)-[:R]->() RETURN 1 } RETURN n";
    let verdict = measure(conn, text).verdict();
    let small = shrink(conn, text, verdict);
    assert!(small.len() <= text.len());
    assert_eq!(measure(conn, &small).verdict(), verdict);
}

/// One real finding through the whole path: under a lowered allocation budget
/// (a parameter of this check, not a global) the first generated statement
/// that plans over it is shrunk, and the shrunk statement still plans over
/// that budget and is at most `MAX_TOKENS` tokens.
pub fn self_check_a_real_finding(conn: &mut relate::Connection) {
    const LOWERED: Limits = Limits {
        allocs: crate::oracle::Budget {
            per_byte: 0,
            fixed: 800,
        },
        walk: crate::oracle::WALK,
    };
    // The shrink is 1-minimal, not globally smallest: it stops where every
    // remaining piece is needed to stay over the budget.
    const MAX_TOKENS: usize = 45;
    let text = (0..2000)
        .map(|index| crate::generator::input(11, index))
        .find(|text| {
            let m = measure(conn, text);
            m.outcome == Outcome::Planned
                && m.verdict_under(&LOWERED) == Verdict::OverBound
                && token_count(text) > MAX_TOKENS + 20
        })
        .expect("a generated statement that plans over the lowered budget");
    let small = shrink_by(&text, DEFAULT_BUDGET, |candidate| {
        let m = measure(conn, candidate);
        m.outcome == Outcome::Planned && m.verdict_under(&LOWERED) == Verdict::OverBound
    });
    let m = measure(conn, &small);
    println!(
        "plan-work-fuzz minimiser: {} tokens -> {} tokens: {small}",
        token_count(&text),
        token_count(&small)
    );
    assert_eq!(m.outcome, Outcome::Planned, "{small}");
    assert_eq!(m.verdict_under(&LOWERED), Verdict::OverBound, "{small}");
    assert!(token_count(&small) <= MAX_TOKENS, "{small}");
    assert!(token_count(&small) < token_count(&text), "{small}");
}
