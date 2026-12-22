use relate_core::{integer_args, ErrorKind};
use relate_names::FunctionName;

use super::super::convert::bi_tostring;
use super::*;
use crate::graph::Graph;
use relate_model::VectorCoords;

/// The type rejection's two pins: the typed `InvalidArgumentType` variant
/// and the site's authored detail text.
fn assert_type_rejection(err: &Error, detail: &str) {
    assert!(matches!(err, Error::InvalidArgumentType(_)), "{err}");
    assert_eq!(
        err.to_string(),
        Error::invalid_argument_type(detail).to_string()
    );
}

#[test]
fn string_interp_concatenates_every_coerced_part() {
    let g = Graph::default();
    let graph = ExecGraph::read(&g);
    let interp = |vals: Vec<Value>| bi_string_interp(&graph, "string.interp", vals);
    let s = |v: &str| Value::String(v.into());

    assert_eq!(
        interp(vec![
            s("n="),
            Value::Int(1),
            s(", s="),
            s("añ😀"),
            s(", f="),
            Value::Float(2.0),
            s(", "),
            Value::Bool(true),
        ])
        .unwrap(),
        s("n=1, s=añ😀, f=2.0, true")
    );
    assert_eq!(interp(vec![]).unwrap(), s(""));
    assert_eq!(interp(vec![s("a"), Value::Null]).unwrap(), Value::Null);
    assert!(interp(vec![s("a"), Value::List(vec![Value::Int(1)].into())]).is_err());
}

/// ADR-0936: an interpolated FLOAT, and a POINT's coordinates, read the
/// same Java `Double.toString` text `toString()` gives.
#[test]
fn string_interp_renders_floats_and_points_as_to_string_does() {
    use relate_core::PointValue;
    let g = Graph::default();
    let graph = ExecGraph::read(&g);
    let interp = |vals: Vec<Value>| bi_string_interp(&graph, "string.interp", vals);
    let to_string = |v: Value| bi_tostring(&graph, "toString", vec![v]).unwrap();
    let s = |v: &str| Value::String(v.into());

    for (f, expected) in [
        (1.0e7, "1.0E7"),
        (1.0e20, "1.0E20"),
        (1.0e-5, "1.0E-5"),
        (1.0e-4, "1.0E-4"),
        (-1.0e7, "-1.0E7"),
        (9_999_999.0, "9999999.0"),
        (0.001, "0.001"),
        (-0.0, "-0.0"),
        (0.0, "0.0"),
        (f64::NAN, "NaN"),
        (f64::INFINITY, "Infinity"),
        (f64::NEG_INFINITY, "-Infinity"),
    ] {
        assert_eq!(interp(vec![Value::Float(f)]).unwrap(), s(expected), "{f}");
        assert_eq!(
            interp(vec![s("<"), Value::Float(f), s(">")]).unwrap(),
            s(&format!("<{expected}>"))
        );
        assert_eq!(to_string(Value::Float(f)), s(expected));
    }

    for (point, expected) in [
        (
            PointValue::cartesian_2d(1.0, 1.0e20),
            "point({x: 1.0, y: 1.0E20, crs: 'cartesian'})",
        ),
        (
            PointValue::cartesian_3d(-1.0e7, 2.0, 1.0e-5),
            "point({x: -1.0E7, y: 2.0, z: 1.0E-5, crs: 'cartesian-3d'})",
        ),
        (
            PointValue::wgs84_2d(1.0e-5, 2.5),
            "point({x: 1.0E-5, y: 2.5, crs: 'wgs-84'})",
        ),
        (
            PointValue::wgs84_3d(1.5, 2.5, 1.0e7),
            "point({x: 1.5, y: 2.5, z: 1.0E7, crs: 'wgs-84-3d'})",
        ),
    ] {
        let v = Value::point(point);
        assert_eq!(interp(vec![v.clone()]).unwrap(), s(expected));
        assert_eq!(to_string(v), s(expected));
    }
}

#[test]
fn string_interp_renders_every_scalar_kind_in_order() {
    use relate_core::{PointValue, Temporal, VectorCoordKind};
    let g = Graph::default();
    let graph = ExecGraph::read(&g);
    let interp = |vals: Vec<Value>| bi_string_interp(&graph, "string.interp", vals);
    let s = |v: &str| Value::String(v.into());
    let uuid = Value::Uuid(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
    let date = Value::temporal(Temporal::Date(
        chrono::NaiveDate::from_ymd_opt(2024, 2, 29).unwrap(),
    ));
    let point = Value::point(PointValue::cartesian_2d(1.5, -2.0));
    let vector = Value::vector(VectorCoordKind::Int64, VectorCoords::from_int(vec![1, 2]));

    // Each part renders as its toString() form.
    let parts = vec![
        Value::Int(-42),
        s("|"),
        Value::Float(0.5),
        s("|"),
        Value::Bool(false),
        s("|ñ|"),
        uuid.clone(),
        s("|"),
        date.clone(),
        s("|"),
        point.clone(),
        s("|"),
        vector.clone(),
    ];
    let expected = "-42|0.5|false|ñ|01234567-89ab-cdef-0123-456789abcdef|2024-02-29|\
                    point({x: 1.5, y: -2.0, crs: 'cartesian'})|vector([1, 2], 2, INTEGER64)";
    assert_eq!(interp(parts).unwrap(), s(expected));
    assert_eq!(
        interp(vec![uuid.clone()]).unwrap(),
        s("01234567-89ab-cdef-0123-456789abcdef")
    );
    assert_eq!(interp(vec![date]).unwrap(), s("2024-02-29"));

    // A lone non-STRING part renders on its own.
    assert_eq!(interp(vec![Value::Int(7)]).unwrap(), s("7"));
    assert_eq!(interp(vec![Value::Null]).unwrap(), Value::Null);
    // The first null or uncoercible part, in order, decides the result.
    let list = Value::List(vec![Value::Int(1)].into());
    assert_eq!(
        interp(vec![s("a"), Value::Null, list.clone()]).unwrap(),
        Value::Null
    );
    let err = interp(vec![s("a"), list.clone(), Value::Null]).unwrap_err();
    assert!(
        err.to_string().contains("cannot coerce value to STRING"),
        "{err}"
    );
    assert!(interp(vec![Value::Map(Default::default())]).is_err());
}

/// Five characters of 1, 2, 4, 1 and 2 bytes: positions count
/// characters, so a byte-indexed cut would split a code point.
const MB: &str = "añ😀bç";

/// Typed equality, not just the rendered text: the variant, its kind and
/// its detail are all pinned, so `ArgumentValue` cannot collapse into a
/// bare `Semantic` behind an identical rendering.
fn assert_number_out_of_range(err: Error, detail: &str) {
    assert_eq!(
        err,
        Error::argument_value_kind(ErrorKind::NumberOutOfRange, detail)
    );
}

#[test]
fn substring_counts_characters_and_clamps_at_the_boundaries() {
    let g = Graph::default();
    let graph = ExecGraph::read(&g);
    let s = |v: &str| Value::String(v.into());
    let int = Value::Int;
    let sub = |vals: Vec<Value>| bi_substring(&graph, "substring", vals).unwrap();

    assert_eq!(sub(vec![s(MB), int(0)]), s(MB));
    assert_eq!(sub(vec![s(MB), int(0), int(2)]), s("añ"));
    assert_eq!(sub(vec![s(MB), int(1), int(2)]), s("ñ😀"));
    assert_eq!(sub(vec![s(MB), int(2)]), s("😀bç"));
    assert_eq!(sub(vec![s(MB), int(4), int(1)]), s("ç"));
    // A length beyond the end stops at the end.
    assert_eq!(sub(vec![s(MB), int(0), int(99)]), s(MB));
    assert_eq!(sub(vec![s(MB), int(3), int(i64::from(i32::MAX))]), s("bç"));
    assert_eq!(
        sub(vec![
            s(MB),
            int(i64::from(i32::MAX)),
            int(i64::from(i32::MAX))
        ]),
        s("")
    );
    // A zero length, or a start at or past the end, is empty.
    assert_eq!(sub(vec![s(MB), int(0), int(0)]), s(""));
    assert_eq!(sub(vec![s(MB), int(2), int(0)]), s(""));
    assert_eq!(sub(vec![s(MB), int(5)]), s(""));
    assert_eq!(sub(vec![s(MB), int(9), int(2)]), s(""));
    assert_eq!(sub(vec![s(""), int(0), int(1)]), s(""));
    // ADR-0175: a negative or beyond-int32 position is NumberOutOfRange;
    // a float truncates.
    let assert_oor = |vals: Vec<Value>, detail: &str| {
        assert_number_out_of_range(bi_substring(&graph, "substring", vals).unwrap_err(), detail);
    };
    assert_oor(vec![s(MB), int(-3), int(2)], "substring() start");
    assert_oor(vec![s(MB), int(1), int(-1)], "substring() length");
    assert_oor(vec![s(MB), int(i64::MAX)], "substring() start");
    assert_eq!(
        sub(vec![s(MB), Value::Float(1.0), Value::Float(1.0)]),
        s("ñ")
    );
    // A null start or length nulls the call, before the sibling's range
    // check (live Neo4j 2026.10.1: both `substring('HELLO', null, 2^40)` and
    // `substring('HELLO', -1, null)` are null, never a range error).
    assert_eq!(sub(vec![s(MB), Value::Null, Value::Null]), Value::Null);
    assert_eq!(sub(vec![s(MB), Value::Null]), Value::Null);
    assert_eq!(sub(vec![s(MB), Value::Null, int(1)]), Value::Null);
    assert_eq!(sub(vec![s(MB), int(0), Value::Null]), Value::Null);
    assert_eq!(
        sub(vec![s(MB), Value::Null, int(3708444074355087135)]),
        Value::Null
    );
    assert_eq!(sub(vec![s(MB), int(-1), Value::Null]), Value::Null);
    // The string argument's type check still runs before the null guard.
    assert_eq!(
        bi_substring(&graph, "substring", vec![int(1), Value::Null])
            .unwrap_err()
            .to_string(),
        Error::ty("substring() needs a string").to_string()
    );
    // Null input is null; any other non-string input is an error.
    assert_eq!(sub(vec![Value::Null, int(1)]), Value::Null);
    assert_eq!(sub(vec![]), Value::Null);
    assert_eq!(
        bi_substring(&graph, "substring", vec![int(1), int(0)])
            .unwrap_err()
            .to_string(),
        Error::ty("substring() needs a string").to_string()
    );
}

/// A *present* non-numeric start/length is the call's own type rejection,
/// never the absent-argument default (live Neo4j 2026.10.1:
/// `substring('abcdef','x')` is a type mismatch, not `'abcdef'`).
#[test]
fn substring_rejects_non_numeric_start_and_length() {
    let g = Graph::default();
    let graph = ExecGraph::read(&g);
    let s = |v: &str| Value::String(v.into());
    let int = Value::Int;
    let sub = |vals: Vec<Value>| bi_substring(&graph, "substring", vals);

    // A missing start keeps the documented default.
    assert_eq!(sub(vec![s(MB)]).unwrap(), s(MB));
    for (vals, site) in [
        (vec![s(MB), s("x")], &integer_args::SUBSTRING_START),
        (vec![s(MB), int(0), s("x")], &integer_args::SUBSTRING_LENGTH),
        (
            vec![s(MB), Value::Bool(true)],
            &integer_args::SUBSTRING_START,
        ),
        (
            vec![s(MB), Value::List(vec![int(1)].into())],
            &integer_args::SUBSTRING_START,
        ),
        (
            vec![s(MB), int(0), Value::Map(Default::default())],
            &integer_args::SUBSTRING_LENGTH,
        ),
    ] {
        let err = sub(vals).unwrap_err();
        assert_type_rejection(&err, site.type_error);
    }
}

#[test]
fn left_and_right_count_characters_and_clamp_at_the_boundaries() {
    let g = Graph::default();
    let graph = ExecGraph::read(&g);
    let s = |v: &str| Value::String(v.into());
    let int = Value::Int;
    let left = |vals: Vec<Value>| bi_left(&graph, "left", vals);
    let right = |vals: Vec<Value>| bi_right(&graph, "right", vals);

    assert_eq!(left(vec![s(MB), int(3)]).unwrap(), s("añ😀"));
    assert_eq!(right(vec![s(MB), int(3)]).unwrap(), s("😀bç"));
    assert_eq!(left(vec![s(MB), int(1)]).unwrap(), s("a"));
    assert_eq!(right(vec![s(MB), int(1)]).unwrap(), s("ç"));
    // A length beyond the end is the whole string.
    assert_eq!(left(vec![s(MB), int(5)]).unwrap(), s(MB));
    assert_eq!(right(vec![s(MB), int(99)]).unwrap(), s(MB));
    assert_eq!(left(vec![s(MB), int(i64::from(i32::MAX))]).unwrap(), s(MB));
    assert_eq!(right(vec![s(MB), int(i64::from(i32::MAX))]).unwrap(), s(MB));
    // A zero or missing length is empty; a null one nulls the call.
    for n in [vec![int(0)], vec![]] {
        let mut vals = vec![s(MB)];
        vals.extend(n);
        assert_eq!(left(vals.clone()).unwrap(), s(""));
        assert_eq!(right(vals).unwrap(), s(""));
    }
    // Live Neo4j 2026.10.1: left('HELLO', null) is null, and the null wins
    // over the sibling argument's range error (`left(null, -1)` is null).
    assert_eq!(left(vec![s(MB), Value::Null]).unwrap(), Value::Null);
    assert_eq!(right(vec![s(MB), Value::Null]).unwrap(), Value::Null);
    assert_eq!(left(vec![Value::Null, int(-2)]).unwrap(), Value::Null);
    assert_eq!(
        right(vec![Value::Null, int(i64::MAX)]).unwrap(),
        Value::Null
    );
    // ADR-0175: a negative or beyond-int32 length is NumberOutOfRange.
    for n in [int(-2), int(i64::MAX)] {
        assert_number_out_of_range(left(vec![s(MB), n.clone()]).unwrap_err(), "left() length");
        assert_number_out_of_range(right(vec![s(MB), n]).unwrap_err(), "right() length");
    }
    assert_eq!(left(vec![s(""), int(2)]).unwrap(), s(""));
    assert_eq!(right(vec![s(""), int(2)]).unwrap(), s(""));
    // Null input is null; any other non-string input is an error.
    assert_eq!(left(vec![Value::Null, int(2)]).unwrap(), Value::Null);
    assert_eq!(right(vec![Value::Null, int(2)]).unwrap(), Value::Null);
    let ty = Error::ty("expected string argument").to_string();
    assert_eq!(left(vec![int(1), int(2)]).unwrap_err().to_string(), ty);
    assert_eq!(right(vec![int(1), int(2)]).unwrap_err().to_string(), ty);
}

/// A *present* non-numeric length is the type rejection (live Neo4j
/// 2026.10.1: `left('abcdef','x')` is a type mismatch), never the
/// missing-length default.
#[test]
fn left_and_right_reject_non_numeric_length() {
    let g = Graph::default();
    let graph = ExecGraph::read(&g);
    let s = |v: &str| Value::String(v.into());

    let left = bi_left(&graph, "left", vec![s(MB), s("x")]).unwrap_err();
    assert_type_rejection(&left, integer_args::LEFT_LENGTH.type_error);
    let right = bi_right(&graph, "right", vec![s(MB), s("x")]).unwrap_err();
    assert_type_rejection(&right, integer_args::RIGHT_LENGTH.type_error);
}

/// Neo4j counts code points, not bytes: `string.indexOf('a😀b','b')` is 2
/// even though `b` starts at byte 5. The byte-offset result was the
/// supplementary-character family's remaining split/indexOf asymmetry.
#[test]
fn string_indexof_counts_characters_not_bytes() {
    let g = Graph::default();
    let graph = ExecGraph::read(&g);
    let s = |v: &str| Value::String(v.into());
    let index_of = |input: &str, needle: &str| {
        bi_string_indexof(&graph, "string.indexOf", vec![s(input), s(needle)]).unwrap()
    };
    assert_eq!(index_of("a😀b", "b"), Value::Int(2));
    assert_eq!(index_of("𐀀x", "x"), Value::Int(1));
    assert_eq!(index_of("Hello world", " "), Value::Int(5));
    assert_eq!(index_of("hello", "lo"), Value::Int(3));
    // No match keeps the -1 sentinel; an empty needle sits at character 0.
    assert_eq!(index_of("hello", "a"), Value::Int(-1));
    assert_eq!(index_of("", ""), Value::Int(0));
}

/// Neo4j evaluates `string.regexReplace` with Java `Matcher.replaceAll`
/// syntax, so the replacement's escapes are Java's: `\$` is a literal
/// dollar while `$n`/`${name}` stay group references (the regex crate's
/// own syntax treats `\$` as a backslash plus an empty group reference
/// and produced `\$b` for the `'a$b'` scenario). The REL8-1061 deviation:
/// a reference — numbered or named — to an existing group that did not
/// participate expands to the empty string, not Java's literal `null`.
#[test]
fn regex_replace_expands_java_style_replacements() {
    let g = Graph::default();
    let graph = ExecGraph::read(&g);
    let s = |v: &str| Value::String(v.into());
    let replace = |input: &str, pattern: &str, replacement: &str| {
        bi_string_regexreplace(
            &graph,
            "string.regexReplace",
            vec![s(input), s(pattern), s(replacement)],
        )
    };
    assert_eq!(replace("a$b", "a", "\\$X").unwrap(), s("$X$b"));
    assert_eq!(
        replace("hello world", "(\\w+) (\\w+)", "$2 $1").unwrap(),
        s("world hello")
    );
    assert_eq!(
        replace("hello", "(?<word>l+)", "${word}${word}").unwrap(),
        s("hellllo")
    );
    // An escaped backslash is one literal backslash (`\` has no other
    // meaning outside a group reference).
    assert_eq!(replace("a", "a", "\\\\").unwrap(), s("\\"));
    // A group that exists — by number or by name — but did not
    // participate in this match expands to an empty string.
    assert_eq!(replace("abc", "(a)|(x)", "$2").unwrap(), s("bc"));
    assert_eq!(replace("abc", "(?<a>a)|(?<x>x)", "${x}").unwrap(), s("bc"));
}

/// The Java-dialect constructs the engines had to learn (ADR-0763):
/// lookaround and backreference patterns now compile for
/// `string.regexReplace` too — on the backtracking engine — and
/// `\R`/`\Q…\E` translate onto whichever engine serves the pattern.
/// Every expected string is the reference engine's `replaceAll`
/// answer.
#[test]
fn regex_replace_accepts_javas_lookaround_backrefs_r_and_q() {
    let g = Graph::default();
    let graph = ExecGraph::read(&g);
    let s = |v: &str| Value::String(v.into());
    let replace = |input: &str, pattern: &str, replacement: &str| {
        bi_string_regexreplace(
            &graph,
            "string.regexReplace",
            vec![s(input), s(pattern), s(replacement)],
        )
    };
    // A backreference capture feeds `$1` (the reference engine answers
    // `"x[aaa]y"` for this one).
    assert_eq!(replace("xaaay", r"(a+)", "[$1]").unwrap(), s("x[aaa]y"));
    // A lookbehind capture, on the backtracking engine: the reference
    // engine answers `"xa[a]cy"`.
    assert_eq!(
        replace("xabcy", r"(?<=(a))b", "[$1]").unwrap(),
        s("xa[a]cy")
    );
    // A lookahead, with the replaced span chosen by it — the reference
    // engine's own answers.
    assert_eq!(replace("a1b2", r"\d(?=b)", "-").unwrap(), s("a-b2"));
    assert_eq!(replace("a1b2", r"(?=b).", "!").unwrap(), s("a1!2"));
    // A negative lookahead leaves the earlier run alone.
    assert_eq!(replace("aab", r"a(?!a)", "-").unwrap(), s("a-b"));
    // `\Q…\E` is a literal quote: the reference engine replaces the
    // literal `.*` only.
    assert_eq!(replace("x.*y.*", r"\Q.*\E", "!").unwrap(), s("x!y!"));
    // `\R` matches the linebreak pair as one unit.
    assert_eq!(replace("a\r\nb\rc", r"\R", "|").unwrap(), s("a|b|c"));
    // The class-internal escapes Java refuses stay refused here too.
    let error = replace("ab", r"(?=a)[\R]", "-").unwrap_err();
    assert!(error.to_string().contains("InvalidRegex"));
    let error = replace("ab", r"(a)[\1]", "-").unwrap_err();
    assert!(error.to_string().contains("InvalidRegex"));
    // A named backreference pattern, with the name addressed in the
    // replacement (the reference engine answers `"[a]"`).
    assert_eq!(replace("aa", r"(?<n>a)\k<n>", "[${n}]").unwrap(), s("[a]"));
}

/// The rejection taxonomy: every malformed reference is its own branch,
/// asserted by its reason text so the branches cannot swap without
/// failing.
#[test]
fn regex_replace_rejects_bad_group_references() {
    let g = Graph::default();
    let graph = ExecGraph::read(&g);
    let s = |v: &str| Value::String(v.into());
    let replace = |pattern: &str, replacement: &str| {
        bi_string_regexreplace(
            &graph,
            "string.regexReplace",
            vec![s("abc"), s(pattern), s(replacement)],
        )
    };
    for (pattern, replacement, reason) in [
        ("b", "$x", "illegal group reference"),
        ("b", "$", "illegal group reference"),
        ("b", "a\\", "character to be escaped is missing"),
        ("b", "${name", "named capturing group is missing"),
        ("(?<a>a)", "${b}", "no group with name b"),
        ("(a)|(x)", "$3", "no group 3"),
        ("b", "$99999999999999999999", "capturing group too large"),
    ] {
        let error = replace(pattern, replacement).unwrap_err();
        // The shape, then the reason: a rejection that changes channel
        // fails even if its text happens to match.
        assert!(
            matches!(error, Error::Type(_)),
            "{replacement:?} must reject with the type class: {error}"
        );
        assert!(
            error.to_string().contains(reason),
            "{replacement:?} must reject with {reason:?}: {error}"
        );
    }
}

/// Neo4j's list-of-delimiters `split` (`StringValue.split(List<String>)`):
/// a delimiter equal to the whole input yields two empty parts, an empty
/// delimiter splits per character after the other delimiters are removed,
/// and otherwise the input is cut at the earliest delimiter occurrence.
/// The old regex-alternation split produced `['','a','𐀀','']` for
/// `split('a𐀀b', ['b',''])`.
#[test]
fn split_by_a_delimiter_list_matches_neo4j() {
    let g = Graph::default();
    let graph = ExecGraph::read(&g);
    let s = |v: &str| Value::String(v.into());
    let list = |parts: Vec<&str>| Value::List(parts.into_iter().map(s).collect::<Vec<_>>().into());
    let split = |source: &str, delimiters: &[&str]| {
        bi_split(&graph, "split", vec![s(source), list(delimiters.to_vec())]).unwrap()
    };
    // An empty delimiter wins: the others are removed first, then the
    // remainder is split per character.
    assert_eq!(split("a𐀀b", &["b", ""]), list(vec!["a", "𐀀"]));
    // A delimiter equal to the whole input yields two empty parts.
    assert_eq!(split("b", &["b", ""]), list(vec!["", ""]));
    assert_eq!(split("ab", &["ab"]), list(vec!["", ""]));
    // Otherwise the earliest delimiter occurrence cuts, keeping empties.
    assert_eq!(split("a,b;c", &[",", ";"]), list(vec!["a", "b", "c"]));
    assert_eq!(split(",a", &[","]), list(vec!["", "a"]));
    // An empty delimiter list leaves the input whole.
    assert_eq!(split("ab", &[]), list(vec!["ab"]));
}

/// The list-of-delimiters split scans the input once: every position a part
/// consumes is never examined again. Re-running `find` on the remaining tail
/// per delimiter re-scanned the whole tail for every emitted part, making
/// `split(repeat('a', n), ['a', 'b'])` quadratic — this 100 000 character
/// input (one empty part per character) stays a single pass.
#[test]
fn split_by_a_delimiter_list_scans_a_long_input_once() {
    let g = Graph::default();
    let graph = ExecGraph::read(&g);
    let source = "a".repeat(100_000);
    let delimiters = Value::List(vec![Value::String("a".into()), Value::String("b".into())].into());
    let result = bi_split(
        &graph,
        "split",
        vec![Value::String(source.into()), delimiters],
    )
    .expect("the split must complete");
    let Value::List(parts) = result else {
        panic!("split returns a list");
    };
    assert_eq!(parts.len(), 100_001);
    assert!(parts
        .iter()
        .all(|part| matches!(part, Value::String(text) if text.is_empty())));
}

#[test]
fn split_on_the_empty_delimiter_yields_each_character() {
    let g = Graph::default();
    let graph = ExecGraph::read(&g);
    let s = |v: &str| Value::String(v.into());
    assert_eq!(
        bi_split(&graph, "split", vec![s("añ😀b"), s("")]).unwrap(),
        Value::List(vec![s("a"), s("ñ"), s("😀"), s("b")].into())
    );
    // The ASCII counterpart: one part per character.
    assert_eq!(
        bi_split(&graph, "split", vec![s("abc"), s("")]).unwrap(),
        Value::List(vec![s("a"), s("b"), s("c")].into())
    );
}

/// An empty input is one empty part, whatever the separator shape —
/// Neo4j's split has the explicit branch, and it answers before the
/// separators are decoded, so `split('', '')` is `['']` (not `[]`), the
/// list shapes agree (`split('', [''])`, `split('', [null])`), a wrongly
/// typed separator is never examined, and only a null separator stays
/// null: it is checked before the branch.
#[test]
fn split_on_the_empty_input_is_one_empty_part_whatever_the_separator() {
    let g = Graph::default();
    let graph = ExecGraph::read(&g);
    let s = |v: &str| Value::String(v.into());
    let one_empty = || Value::List(vec![s("")].into());
    let cases: Vec<(&str, Value)> = vec![
        ("an empty separator", s("")),
        ("a non-empty separator", s("a")),
        ("an empty-delimiter list", Value::List(vec![s("")].into())),
        ("an empty list", Value::List(Vec::new().into())),
        (
            "a list whose null element is never reached",
            Value::List(vec![Value::Null].into()),
        ),
        ("a wrongly typed separator, never examined", Value::Int(5)),
    ];
    for (label, separator) in cases {
        assert_eq!(
            bi_split(&graph, "split", vec![s(""), separator]).unwrap(),
            one_empty(),
            "{label}"
        );
    }
    // A null separator is null before the empty-input branch fires.
    assert_eq!(
        bi_split(&graph, "split", vec![s(""), Value::Null]).unwrap(),
        Value::Null
    );
}

/// Any argument count other than two is the canonical 42I13, decided by the
/// row's `ARITY_EXACTLY_TWO` contract before the implementation runs — the
/// implementation indexes `vals[0]`/`vals[1]` directly, so the dispatch
/// layer is the sole owner of the count.
#[test]
fn split_with_the_wrong_argument_count_is_an_arity_error() {
    use std::collections::BTreeMap;

    use relate_ir::Expr;

    use crate::eval::{function, Row};

    let g = Graph::default();
    let graph = ExecGraph::read(&g);
    let string = |value: &str| Expr::String(value.to_string());
    let cases: Vec<(&str, Vec<Expr>)> = vec![
        ("no arguments", vec![]),
        ("missing delimiter", vec![string("a,b")]),
        (
            "extra argument",
            vec![string("a,b"), string(","), string("x")],
        ),
    ];
    for (label, args) in cases {
        let err = function(
            &graph,
            &Row::new(),
            &BTreeMap::new(),
            &FunctionName::from_name("split"),
            false,
            &args,
        )
        .expect_err(label);
        assert!(
            err.to_string().contains("InvalidNumberOfArguments"),
            "{label}: expected the canonical arity error, got {err}"
        );
    }
}

mod charges;
