//! The ADR-0463 charge and cancellation pins for the string
//! builtins, in their own file beside the value-semantics tests so
//! each expectation vocabulary keeps one home. Every string builtin
//! charges its projected allocation before producing it: these pins
//! hold each site to that — the typed capacity refusal at a configured
//! cap, the per-part header bounds, the cancellation stop inside a
//! scan, and the lookaround amplification guard (ADR-0763).

use super::*;

/// The typed refusal shape every charge pin in this file asserts: the
/// expression-allocation capacity error at the configured limit,
/// returning the `used` figure the refusal carries (the running total
/// at the refusal — the mid-call pins read it back).
fn refuses_at(error: Error, limit: u64) -> u64 {
    match error {
        Error::Capacity {
            used,
            limit: found,
            kind: relate_core::CapacityKind::Expression,
            ..
        } => {
            assert_eq!(found, limit);
            used
        }
        error => panic!("expected the expression capacity refusal at limit {limit}, got {error}"),
    }
}

/// ADR-0463 round 2: the `regexReplace` pre-bound covers empty-matching
/// patterns and empty inputs, header included. A cap of 36 bytes makes
/// both incidences refuse on the payload term, not the header alone:
/// the header (16) stays under it, the empty input's header-plus-
/// payload bound (16 + 1*21 = 37) is just over, and the empty
/// pattern's (16 + 2*21 = 58) well over — where the old
/// `input.len() * (replacement.len()+1)` bound charged 0 for an empty
/// pattern or empty input and would have let the allocation through.
#[test]
fn regex_replace_bound_covers_empty_pattern_and_empty_input() {
    let mut g = Graph::default();
    g.configure_expression_memory_limit(Some(36));
    let graph = ExecGraph::read(&g);
    let s = |v: &str| Value::String(v.into());
    let replacement = "01234567890123456789"; // 20 bytes
    for (label, input, pattern) in [
        // Empty pattern on a one-byte input: (1+1) * (20+1) = 42 > 10.
        ("the empty-pattern bound must refuse", "x", ""),
        // Empty input: (0+1) * (20+1) = 21 > 10 (the old bound charged 0).
        ("the empty-input bound must refuse", "", "x"),
    ] {
        let error = bi_string_regexreplace(
            &graph,
            "string.regexReplace",
            vec![s(input), s(pattern), s(replacement)],
        )
        .expect_err(label);
        refuses_at(error, 36);
    }
}

/// ADR-0463 + ADR-0763: a lookaround capture can hold text its match
/// does not span, so `$1` can amplify past the call's pre-bound — a
/// zero-width match over a ten-character input emits 10+9+…+1 = 55
/// bytes where the pre-bound charges the 16-byte result header plus
/// (10+1) * (2+1) = 33 payload bytes, 49 in all. Each match charges
/// its actual emission, so a 50-byte cap — above the pre-bound, below
/// the 55-byte full emission — refuses mid-call, and the refusal's
/// `used` (the running emission total) proves it is the retained
/// charge that refused, not the pre-bound drifting back up to the cap.
#[test]
fn regex_replace_charges_lookaround_amplification_per_match() {
    let mut g = Graph::default();
    g.configure_expression_memory_limit(Some(50));
    let graph = ExecGraph::read(&g);
    let s = |v: &str| Value::String(v.into());
    let error = bi_string_regexreplace(
        &graph,
        "string.regexReplace",
        vec![s(&"a".repeat(10)), s(r"(?=(a+))"), s("$1")],
    )
    .expect_err("the amplified emission must refuse mid-call");
    let used = refuses_at(error, 50);
    assert!(
        used > 49,
        "the refusal must be the mid-call retained charge (used {used}), not the pre-bound"
    );
}

/// S1 (availability, ADR-0763): the replace loop polls the statement's
/// cancel token directly before every match — a backtracking pattern's
/// one attempt costs long-loop time, and the loop's own row cadence
/// cannot be relied on between attempts — so a cancelled statement
/// refuses before the first match runs.
#[test]
fn a_cancelled_replace_stops_before_the_first_match() {
    let g = Graph::default();
    let token = relate_core::CancelToken::new();
    token.cancel();
    let graph = ExecGraph::read(&g).with_cancel(Some(&token));
    let s = |v: &str| Value::String(v.into());
    let error = bi_string_regexreplace(
        &graph,
        "string.regexReplace",
        vec![s("aaaaaaaaaa"), s(r"(?:(a+)(?=\1))+"), s("-")],
    )
    .expect_err("the replace must observe the cancelled statement");
    assert!(
        matches!(error, Error::Cancelled),
        "expected the cancellation error, got {error}"
    );
}

/// `split`'s bound charges every part's own `Arc<str>` header: with a cap
/// sized to the payload alone, a wide split refuses — the bound the
/// reviewer's finding asked for (parts × header + payload + buffer).
#[test]
fn split_bound_charges_every_parts_string_header() {
    let mut g = Graph::default();
    // 100 bytes: enough for the payload+buffer figure of a 60-byte source
    // (~60 + 61 slots x 24 = ~1.5 KB would refuse at any small cap, so use a
    // cap just above the payload-free bound but below the per-part-header
    // total). The empty delimiter yields one part per character.
    g.configure_expression_memory_limit(Some(1_500));
    let graph = ExecGraph::read(&g);
    let source = "x".repeat(60);
    let err = super::bi_split(
        &graph,
        "split",
        vec![Value::String(source.into()), Value::String("".into())],
    )
    .expect_err("the per-part headers must push the split over the cap");
    assert!(
        matches!(err, Error::Capacity { .. }),
        "expected a typed capacity refusal, got {err}"
    );
}

/// S1/X1 (availability): the delimiter scan tests every delimiter byte at
/// every source position — O(source × Σ delimiter lengths) — so the bound
/// charges that. With a cap that comfortably fits the payload and a short
/// delimiter, a list of long delimiters is refused instead of pinning a
/// core in an uncharged per-position scan.
#[test]
fn split_bound_charges_the_delimiter_scan() {
    let mut g = Graph::default();
    g.configure_expression_memory_limit(Some(12_000));
    let graph = ExecGraph::read(&g);
    let source = "x".repeat(100);
    let s = |v: &str| Value::String(v.into());
    // Control: the payload plus a 2-byte delimiter fits.
    bi_split(&graph, "split", vec![s(&source), s("d0")])
        .expect("the payload with one short delimiter must fit");
    // A 100 × 8-byte delimiter list adds 100 × 800 scan bytes over the same
    // payload.
    let delimiters: Vec<Value> = (0..100).map(|i| s(&format!("d{i:07}"))).collect();
    let err = bi_split(
        &graph,
        "split",
        vec![s(&source), Value::List(delimiters.into())],
    )
    .expect_err("the delimiter byte scan must be charged");
    assert!(
        matches!(err, Error::Capacity { .. }),
        "expected a typed capacity refusal, got {err}"
    );
}

/// S1 (availability): the delimiter scan samples the statement's
/// cancellation token per examined position, so a cancelled statement stops
/// inside the split instead of finishing the scan.
#[test]
fn a_cancelled_split_stops_inside_the_scan() {
    let g = Graph::default();
    let token = relate_core::CancelToken::new();
    token.cancel();
    let graph = ExecGraph::read(&g).with_cancel(Some(&token));
    // More positions than the cancellation sampling window (1024).
    let source = "a".repeat(2_048);
    let err = bi_split(
        &graph,
        "split",
        vec![Value::String(source.into()), Value::String(",".into())],
    )
    .expect_err("the split must observe the cancelled statement");
    assert!(
        matches!(err, Error::Cancelled),
        "expected the cancellation error, got {err}"
    );
}

/// With the statement budget already spent, even a tiny input is
/// refused with the typed capacity error — the pin that each site
/// charges at all (and before, not after, its allocation).
#[test]
fn expression_budget_refuses_string_builtin_allocations() {
    let mut g = Graph::default();
    g.configure_expression_memory_limit(Some(1));
    let graph = ExecGraph::read(&g);
    let s = |v: &str| Value::String(v.into());
    let cases: Vec<(&str, Result<Value>)> = vec![
        (
            "string.join",
            bi_string_join(
                &graph,
                "string.join",
                vec![Value::List(vec![s("ab"), s("cd")].into()), s(",")],
            ),
        ),
        (
            "replace",
            bi_replace(&graph, "replace", vec![s("aaaa"), s("a"), s("bb")]),
        ),
        ("split", bi_split(&graph, "split", vec![s("a,b,c"), s(",")])),
        (
            "string.regexReplace",
            bi_string_regexreplace(
                &graph,
                "string.regexReplace",
                vec![s("abc"), s("b"), s("xx")],
            ),
        ),
        (
            "string.interp",
            bi_string_interp(&graph, "string.interp", vec![s("a"), Value::Int(1)]),
        ),
    ];
    for (name, result) in cases {
        let error = result.expect_err(name);
        assert!(
            matches!(
                error,
                Error::Capacity {
                    limit: 1,
                    kind: relate_core::CapacityKind::Expression,
                    ..
                }
            ),
            "{name}: {error}"
        );
    }
}

/// ADR-0463 round 6 (security): Unicode normalization and case mapping can
/// expand their input several-fold, so they charge a conservative
/// `len × 12` bound through the seam before allocating. A 23 MB parameter —
/// well under the 256 MiB cap itself — crosses the bound (276 MB) and must
/// be refused typed, not handed to the allocator.
#[test]
fn unicode_expansion_charges_a_sound_bound_before_allocating() {
    const LEN: usize = 23_000_000;
    let g = Graph::default();
    let params = std::collections::BTreeMap::from([(
        "s".to_string(),
        Value::String("a".repeat(LEN).into()),
    )]);
    for query in [
        "RETURN normalize($s, NFKC) AS v",
        "RETURN toUpper($s) AS v",
        "RETURN toLower($s) AS v",
    ] {
        let error = crate::exec::test_support::try_exec_cypher_params(&g, query, &params)
            .err()
            .unwrap_or_else(|| panic!("{query} must be refused before allocating"));
        assert!(
            matches!(
                error,
                Error::Capacity {
                    limit,
                    kind: relate_core::CapacityKind::Expression,
                    ..
                } if limit == crate::memory::EXPRESSION_BUDGET_BYTES
            ),
            "{query}: {error}"
        );
    }
}
