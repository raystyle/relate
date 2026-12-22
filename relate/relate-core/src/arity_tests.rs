//! The arity registry's pin tests: one contract per shared builtin, by
//! name — the reference's direction-split sentences for the exact rows,
//! and `format`/`vector`'s own single sentence.

use super::*;

/// One arity contract per shared builtin, by name: the front-end check, the
/// planner's table and the executor's dispatch read the same count and
/// text — the reference's direction-split sentences (probed 2026.10.2:
/// the canonical spelling however the user spelled the name).
#[test]
fn exact_arity_contracts_answer_the_directed_sentences() {
    for (name, count, contract, canonical) in [
        ("char_length", 1, CHAR_LENGTH_ARITY, "character_length"),
        ("character_length", 1, CHAR_LENGTH_ARITY, "character_length"),
        ("nullif", 2, NULLIF_ARITY, "nullIf"),
        ("keys", 1, KEYS_ARITY, "keys"),
        ("size", 1, SIZE_ARITY, "size"),
        ("tail", 1, TAIL_ARITY, "tail"),
        ("string.indexof", 2, STRING_INDEXOF_ARITY, "string.indexOf"),
        ("string.join", 2, STRING_JOIN_ARITY, "string.join"),
        (
            "string.regexreplace",
            3,
            STRING_REGEXREPLACE_ARITY,
            "string.regexReplace",
        ),
    ] {
        assert_eq!(builtin_arity(name), Some(contract), "{name}");
        assert_eq!((contract.min(), contract.max()), (count, count), "{name}");
        assert_eq!(contract.violation(count), None, "{name}");
        assert_eq!(
            contract.violation(count - 1),
            Some(format!("Insufficient parameters for function '{canonical}'").as_str()),
            "{name}"
        );
        assert_eq!(
            contract.violation(count + 1),
            Some(format!("Too many parameters for function '{canonical}'").as_str()),
            "{name}"
        );
    }
}

/// The range and single-sentence rows keep their own contracts: the one
/// sentence answers every rejected count.
#[test]
fn range_and_single_sentence_contracts_keep_their_own_text() {
    for (name, contract, accepted, rejected, sentence) in [
        (
            "format",
            FORMAT_ARITY,
            &[1, 2][..],
            &[0, 3][..],
            "format() requires one or two arguments",
        ),
        (
            "vector",
            VECTOR_ARITY,
            &[2, 3][..],
            &[1, 4][..],
            "vector() requires two or three arguments",
        ),
    ] {
        assert_eq!(builtin_arity(name), Some(contract), "{name}");
        for &count in accepted {
            assert_eq!(contract.violation(count), None, "{name} {count}");
        }
        for &count in rejected {
            assert_eq!(contract.violation(count), Some(sentence), "{name} {count}");
        }
    }
}

/// A name with no cross-layer contract resolves to none.
#[test]
fn a_name_without_a_shared_contract_resolves_to_none() {
    assert_eq!(builtin_arity("coalesce"), None);
}

/// The partition is pinned: the front's share is the direction-split/
/// signature shapes; the planner-owned rows are invisible to the front.
#[test]
fn the_front_scope_is_the_direction_split_family() {
    for name in [
        "char_length",
        "character_length",
        "nullif",
        "format",
        "keys",
        "size",
        "string.indexof",
        "string.join",
        "string.regexreplace",
        "tail",
        "vector",
    ] {
        assert!(crate::front_arity(name).is_some(), "{name}");
    }
    for name in ["lower", "tanh", "head", "length", "timestamp", "valuetype"] {
        assert_eq!(crate::front_arity(name), None, "{name}");
        assert!(builtin_arity(name).is_some(), "{name}");
    }
}

/// First-match lookup, so the table is sorted and unique.
#[test]
fn builtin_arities_are_sorted_and_unique() {
    // Strictly increasing in place: sorted, unique, no copy; the lookup
    // folds ASCII case, so the folded keys are unique too.
    let bad = BUILTIN_ARITIES.windows(2).find(|w| w[0].0 >= w[1].0);
    assert!(
        bad.is_none(),
        "BUILTIN_ARITIES must be strictly increasing (first-match lookup): {:?}",
        bad.map(|w| (w[0].0, w[1].0))
    );
    let mut folded = std::collections::BTreeSet::new();
    for (name, _, _) in BUILTIN_ARITIES {
        assert!(
            folded.insert(name.to_ascii_lowercase()),
            "BUILTIN_ARITIES key collides under the case-folded lookup: {name}"
        );
    }
}

/// The planner's former one-argument rows resolve here now (one table).
#[test]
fn the_former_planner_rows_resolve() {
    assert_eq!(
        builtin_arity("lower"),
        Some(ArityContract::exact(1, FUNCTION_REQUIRES_ONE_ARGUMENT))
    );
    assert_eq!(
        builtin_arity("timestamp"),
        Some(ArityContract::exact(0, "timestamp() takes no arguments"))
    );
}
