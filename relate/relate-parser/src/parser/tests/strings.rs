use super::*;

#[test]
fn test_parse_is_normalized_default_form() {
    let stmt = parse("RETURN s IS NORMALIZED AS r").unwrap();
    match &stmt.clauses[0] {
        Clause::Return(r) => match &r.items[0].expr.kind {
            ExprKind::IsNormalized(isn) => {
                assert_eq!(isn.form, None);
                assert!(!isn.negated);
            }
            other => panic!("expected IsNormalized, got {other:?}"),
        },
        _ => panic!("expected return"),
    }
}

#[test]
fn test_parse_is_not_explicit_form_normalized() {
    let stmt = parse("RETURN s IS NOT NFD NORMALIZED AS r").unwrap();
    match &stmt.clauses[0] {
        Clause::Return(r) => match &r.items[0].expr.kind {
            ExprKind::IsNormalized(isn) => {
                assert_eq!(isn.form.as_deref(), Some("NFD"));
                assert!(isn.negated);
            }
            other => panic!("expected IsNormalized, got {other:?}"),
        },
        _ => panic!("expected return"),
    }
}

#[test]
fn test_parse_is_normalized_case_insensitive() {
    let stmt = parse("RETURN s is nfc normalized AS r").unwrap();
    match &stmt.clauses[0] {
        Clause::Return(r) => match &r.items[0].expr.kind {
            ExprKind::IsNormalized(isn) => assert_eq!(isn.form.as_deref(), Some("NFC")),
            other => panic!("expected IsNormalized, got {other:?}"),
        },
        _ => panic!("expected return"),
    }
}

#[test]
fn test_parse_normalize_one_and_two_arg_forms() {
    let stmt = parse("RETURN normalize('a'), normalize('a', NFKD)").unwrap();
    let Clause::Return(r) = &stmt.clauses[0] else {
        panic!("expected return");
    };
    let ExprKind::FunctionCall(fc) = &r.items[0].expr.kind else {
        panic!("expected FunctionCall, got {:?}", r.items[0].expr);
    };
    assert_eq!(fc.args.len(), 1);
    let ExprKind::FunctionCall(fc) = &r.items[1].expr.kind else {
        panic!("expected FunctionCall, got {:?}", r.items[1].expr);
    };
    assert_eq!(fc.args.len(), 2);
    let ExprKind::Literal(LiteralValue::String(s)) = &fc.args[1].kind else {
        panic!("expected keyword literal, got {:?}", fc.args[1]);
    };
    assert_eq!(s, "NFKD");
}

#[test]
fn test_parse_normalize_rejects_quoted_string_form() {
    assert!(parse("RETURN normalize('a', 'NFC')").is_err());
}

#[test]
fn test_parse_normalize_rejects_bad_arg_count() {
    assert!(parse("RETURN normalize()").is_err());
    assert!(parse("RETURN normalize('a', NFC, NFD)").is_err());
}

#[test]
fn test_parse_trim_special_forms() {
    // The `TRIM` special forms and the function name/arity each resolves
    // to: plain, `BOTH FROM` / `FROM`, `charstr FROM`, `LEADING` and
    // `TRAILING`.
    let cases = [
        ("RETURN trim(' hello ')", "trim", 1),
        ("RETURN trim(BOTH FROM ' hello ')", "trim", 1),
        ("RETURN trim(FROM ' hello ')", "trim", 1),
        ("RETURN trim('h' FROM \"hhhhhellohhh\")", "trim", 2),
        (
            "RETURN trim(LEADING 'h' FROM \"hhhhhellohhh\")",
            "trim_leading",
            2,
        ),
        (
            "RETURN trim(TRAILING FROM \"hhhhhellohhh\")",
            "trim_trailing",
            1,
        ),
    ];
    for (query, expected_name, expected_args) in cases {
        let stmt = parse(query).unwrap_or_else(|e| panic!("{query:?} must parse: {e}"));
        match &stmt.clauses[0] {
            Clause::Return(r) => match &r.items[0].expr.kind {
                ExprKind::FunctionCall(fc) => {
                    assert_eq!(fc.name, expected_name, "{query:?}");
                    assert_eq!(fc.args.len(), expected_args, "{query:?}");
                }
                other => panic!("{query:?}: expected FunctionCall, got {other:?}"),
            },
            other => panic!("{query:?}: expected return, got {other:?}"),
        }
    }
}

#[test]
fn test_parse_trim_keywords_case_insensitive() {
    let stmt = parse("RETURN TRIM(both 'h' from \"hhh\")").unwrap();
    match &stmt.clauses[0] {
        Clause::Return(r) => match &r.items[0].expr.kind {
            ExprKind::FunctionCall(fc) => {
                assert_eq!(fc.name, "trim");
                assert_eq!(fc.args.len(), 2);
            }
            other => panic!("expected FunctionCall, got {other:?}"),
        },
        _ => panic!("expected return"),
    }
}

#[test]
fn test_parse_ltrim_rejects_from_syntax() {
    // Unlike TRIM, the multi-character trim functions do not support the
    // LEADING/TRAILING/BOTH ... FROM syntax (CIP-149).
    assert!(parse("RETURN ltrim(BOTH 'x' FROM 'hello')").is_err());
}

#[test]
fn test_parse_string_match() {
    let stmt = parse("RETURN 'hello' STARTS WITH 'he'").unwrap();
    match &stmt.clauses[0] {
        Clause::Return(r) => match &r.items[0].expr.kind {
            ExprKind::StringMatch(s) => assert_eq!(s.op, "STARTS WITH"),
            _ => panic!("expected string match"),
        },
        _ => panic!("expected return"),
    }
}

#[test]
fn test_parse_contains() {
    let stmt = parse("RETURN 'hello' CONTAINS 'ell'").unwrap();
    match &stmt.clauses[0] {
        Clause::Return(r) => match &r.items[0].expr.kind {
            ExprKind::StringMatch(s) => assert_eq!(s.op, "CONTAINS"),
            _ => panic!("expected string match"),
        },
        _ => panic!("expected return"),
    }
}

#[test]
fn test_parse_ends_with() {
    let stmt = parse("RETURN 'hello' ENDS WITH 'lo'").unwrap();
    match &stmt.clauses[0] {
        Clause::Return(r) => match &r.items[0].expr.kind {
            ExprKind::StringMatch(s) => assert_eq!(s.op, "ENDS WITH"),
            _ => panic!("expected string match"),
        },
        _ => panic!("expected return"),
    }
}

#[test]
fn test_interp_body_unbalanced_closer_does_not_panic() {
    // A mismatched closer with nothing open used to underflow the depth
    // counter (`attempt to subtract with overflow` in debug builds).
    for q in [
        "RETURN s'{)}' AS r",
        "RETURN s'{(}' AS r",
        "RETURN s'{]}' AS r",
    ] {
        assert!(parse(q).is_err(), "expected a clean parse error for {q:?}");
    }
}

#[test]
fn test_interp_unmatched_closing_brace_is_an_error() {
    for q in [
        r#"RETURN s"{1}}" AS r"#,
        "RETURN s'}' AS r",
        "RETURN s'a}b{1}' AS r",
        "RETURN s'{1}}{2}' AS r",
    ] {
        let err = parse(q).expect_err(q);
        assert!(err.to_string().contains("unmatched }"), "{q:?}: {err}");
    }

    let parts = interp_parts(r"RETURN s'a\}b{1}\}' AS r");
    assert_eq!(parts.len(), 3);
    assert!(matches!(&parts[0], InterpPart::Text(t) if t == "a}b"));
    assert!(matches!(parts[1], InterpPart::Interp(_)));
    assert!(matches!(&parts[2], InterpPart::Text(t) if t == "}"));
}

#[test]
fn test_interp_embed_escaped_quote_kept_raw() {
    // Escapes inside `{...}` reach the embed's re-parse verbatim, so a
    // quoted string carrying an escaped quote is not corrupted.
    let stmt = parse(r#"RETURN s'{coalesce('a\'b','c')}' AS r"#).unwrap();
    let Clause::Return(r) = &stmt.clauses[0] else {
        panic!("expected Return");
    };
    let ExprKind::StringInterp(parts) = &r.items[0].expr.kind else {
        panic!("expected StringInterp, got {:?}", r.items[0].expr);
    };
    assert_eq!(parts.len(), 1);
    assert!(matches!(parts[0], InterpPart::Interp(_)));

    // `\{` / `\}` inside an embed still parse (unknown escape).
    assert!(parse(r#"RETURN s'{coalesce('x\{y','z')}' AS r"#).is_ok());
}

#[test]
fn test_interp_escaped_backslash_before_embed() {
    // `\\` before `{` is an escaped backslash then an embed, not an
    // escaped literal brace.
    let parts = interp_parts(r"RETURN s'\\{1}' AS r");
    assert_eq!(parts.len(), 2);
    assert!(matches!(&parts[0], InterpPart::Text(t) if t == "\\"));
    assert!(matches!(parts[1], InterpPart::Interp(_)));

    // `\{` is a literal brace: one text part, no embed.
    let parts = interp_parts(r"RETURN s'\{1\}' AS r");
    assert_eq!(parts.len(), 1);
    assert!(matches!(&parts[0], InterpPart::Text(t) if t == "{1}"));

    // A doubled backslash between text and an embed decodes once.
    let parts = interp_parts(r"RETURN s'a\\b{1}' AS r");
    assert_eq!(parts.len(), 2);
    assert!(matches!(&parts[0], InterpPart::Text(t) if t == "a\\b"));
    assert!(matches!(parts[1], InterpPart::Interp(_)));

    // Standard escapes still resolve in text.
    let parts = interp_parts(r"RETURN s'a\nb' AS r");
    assert_eq!(parts.len(), 1);
    assert!(matches!(&parts[0], InterpPart::Text(t) if t == "a\nb"));

    // The control escapes decode here exactly as in a plain string literal.
    let parts = interp_parts(r"RETURN s'a\r\b\f' AS r");
    assert_eq!(parts.len(), 1);
    assert!(matches!(&parts[0], InterpPart::Text(t) if t == "a\r\u{8}\u{c}"));
}

#[test]
fn test_interp_lone_surrogate_escape_is_the_replacement_character() {
    // ADR-0865: a lone UTF-16 surrogate escape is U+FFFD, as in a plain
    // string literal; its malformed siblings still fail.
    for (q, want) in [
        (r"RETURN s'a\uD800b' AS r", "a\u{FFFD}b"),
        (r"RETURN s'\uDC00' AS r", "\u{FFFD}"),
        (r"RETURN s'\uDE00\uD83D' AS r", "\u{FFFD}\u{FFFD}"),
    ] {
        let parts = interp_parts(q);
        assert_eq!(parts.len(), 1, "{q}");
        assert!(matches!(&parts[0], InterpPart::Text(t) if t == want), "{q}");
    }
    let err = parse(r"RETURN s'\uD8' AS r").expect_err("a short window");
    assert!(err.to_string().contains("invalid unicode escape"), "{err}");
    // A valid pair and a BMP escape still decode.
    let parts = interp_parts(r"RETURN s'\uD83D\uDE00\u0041' AS r");
    assert!(matches!(&parts[0], InterpPart::Text(t) if t == "\u{1F600}A"));
}

#[test]
fn test_interp_backtick_name_in_embed() {
    // A backtick-quoted identifier inside an embed is inert: the `}` in
    // `` `a}b` `` does not close the embed.
    assert!(parse(r#"RETURN s'{`a}b`}' AS r"#).is_ok());
    // The `'` in `` `x'y` `` does not open an inner string.
    assert!(parse(r#"RETURN s'{`x'y`}' AS r"#).is_ok());
}

#[test]
fn test_interp_embed_inherits_caller_preview_gates() {
    // An embed is sub-parsed under the caller's ParseOptions, not the
    // floor: the obfuscated-literal `******` inside `{...}` fails on the
    // floor (six Star tokens, no expression) and parses under the gate
    // (one ObfuscatedLiteral -- the dummy `false`).
    let q = r"RETURN s'{******}' AS r";
    assert!(parse_with_options(q, crate::lexer::ParseOptions::default()).is_err());

    let on = crate::lexer::ParseOptions {
        obfuscated_literals: true,
        ..crate::lexer::ParseOptions::default()
    };
    let stmt = parse_with_options(q, on).unwrap();
    let Clause::Return(r) = &stmt.clauses[0] else {
        panic!("expected Return");
    };
    let ExprKind::StringInterp(parts) = &r.items[0].expr.kind else {
        panic!("expected StringInterp, got {:?}", r.items[0].expr);
    };
    assert_eq!(parts.len(), 1);
    assert!(matches!(
        &parts[0],
        InterpPart::Interp(boxed) if matches!(boxed.kind, ExprKind::Literal(LiteralValue::Bool(false)))
    ));
}

#[test]
fn test_parse_trim_comma_specification_forms() {
    // The comma spelling of the GQL trim specification:
    // `trim(trimSpecification [, trimCharacterString], input)`,
    // TrimFunctionsAcceptance's `trim('leading', 'x', s)` and
    // `trim('TRAILING', s)` forms. The specification is an ordinary
    // expression, so the call lowers to the internal `trim_spec`.
    let cases = [
        ("RETURN trim('leading', 'x', s)", 3),
        ("RETURN trim('TRAILING', s)", 2),
        ("RETURN trim(null, 'x', 'xxxhelloxxx')", 3),
    ];
    for (query, expected_args) in cases {
        let stmt = parse(query).unwrap_or_else(|e| panic!("{query:?} must parse: {e}"));
        match &stmt.clauses[0] {
            Clause::Return(r) => match &r.items[0].expr.kind {
                ExprKind::FunctionCall(fc) => {
                    assert_eq!(fc.name, "trim_spec", "{query:?}");
                    assert_eq!(fc.args.len(), expected_args, "{query:?}");
                }
                other => panic!("{query:?}: expected FunctionCall, got {other:?}"),
            },
            other => panic!("{query:?}: expected return, got {other:?}"),
        }
    }
}

/// An empty or blank embed is a typed syntax error, not a panic: the embed's
/// sub-parse of no text used to reach a cursor past an empty token stream.
#[test]
fn an_empty_interpolation_embed_is_a_syntax_error() {
    for q in [
        r#"RETURN s"{}" AS r"#,
        "RETURN s'{}' AS r",
        r#"RETURN s"a {} b" AS r"#,
        r#"RETURN s"{ }" AS r"#,
        "RETURN s'{\n}' AS r",
        r#"RETURN COUNT { RETURN s"{}" } AS r"#,
    ] {
        let err = parse(q).expect_err(q);
        assert!(
            err.to_string().contains("interpolated string"),
            "{q:?}: {err}"
        );
    }
    assert!(parse(r#"RETURN s"{1}" AS r"#).is_ok());
}
