use super::*;

#[test]
fn executable_statements_drop_comment_only_pieces() {
    assert!(split_executable_statements("").is_empty());
    assert!(split_executable_statements("  \n ").is_empty());
    assert!(split_executable_statements("// just a note").is_empty());
    assert!(split_executable_statements("/* a */ // b\n  /* c */").is_empty());
    assert!(split_executable_statements("// a;\n/* b; */ ;").is_empty());
    assert_eq!(
        split_executable_statements("// load\nRETURN 1"),
        ["// load\nRETURN 1"]
    );
    assert_eq!(
        split_executable_statements("/* x */ MATCH (n) RETURN n"),
        ["/* x */ MATCH (n) RETURN n"]
    );
    assert_eq!(
        split_executable_statements("RETURN 1; // trailing note"),
        ["RETURN 1"]
    );
    assert_eq!(
        split_executable_statements("RETURN 1; /* between */; RETURN ';'"),
        ["RETURN 1", "RETURN ';'"]
    );
    assert_eq!(split_executable_statements("RETURN '' ;"), ["RETURN ''"]);
}

#[test]
fn test_split_statements_keeps_comment_only_pieces() {
    assert_eq!(
        split_statements("RETURN 1; // trailing note"),
        ["RETURN 1", "// trailing note"]
    );
}

#[test]
fn test_split_statements() {
    let stmts = split_statements("CREATE (:Person); MATCH (n) RETURN n;");
    assert_eq!(stmts.len(), 2);
    assert_eq!(stmts[0], "CREATE (:Person)");
    assert_eq!(stmts[1], "MATCH (n) RETURN n");
}

#[test]
fn test_split_statements_with_quotes() {
    let stmts = split_statements("CREATE (:Person {name: 'hello;world'}); RETURN 1;");
    assert_eq!(stmts.len(), 2);
    assert!(stmts[0].contains("hello;world"));
}

#[test]
fn test_split_statements_trailing() {
    let stmts = split_statements("RETURN 1");
    assert_eq!(stmts.len(), 1);
    assert_eq!(stmts[0], "RETURN 1");
}

#[test]
fn test_split_statements_semicolon_in_line_comment_not_split() {
    // The ';' inside the `//` comment must not split the statement.
    let stmts = split_statements("RETURN 1 // a ; b\n;\nRETURN 2;");
    assert_eq!(stmts.len(), 2, "got {stmts:?}");
    assert!(stmts[0].contains("RETURN 1"));
    assert!(stmts[1].contains("RETURN 2"));
}

#[test]
fn test_split_statements_semicolon_in_block_comment_not_split() {
    // Every ';' inside the `/* … */` block comment must be ignored.
    let stmts = split_statements("RETURN 1 /* a ; b ; c */ ; RETURN 2;");
    assert_eq!(stmts.len(), 2, "got {stmts:?}");
    assert!(stmts[0].contains("RETURN 1"));
    assert!(stmts[1].contains("RETURN 2"));
}

#[test]
fn test_split_statements_semicolon_in_double_quote_not_split() {
    let stmts = split_statements("RETURN \"a;b\" AS s; RETURN 2;");
    assert_eq!(stmts.len(), 2, "got {stmts:?}");
    assert!(stmts[0].contains("a;b"));
}

#[test]
fn test_split_statements_semicolon_in_backtick_not_split() {
    // Backtick-quoted identifiers can hold a ';' without splitting.
    let stmts = split_statements("MATCH (n) RETURN n.`odd;key` AS k; RETURN 2;");
    assert_eq!(stmts.len(), 2, "got {stmts:?}");
    assert!(stmts[0].contains("odd;key"));
}

#[test]
fn test_split_statements_escaped_backslash_before_quote() {
    // The literal string is 'a\\' — one backslash then the closing quote.
    // The old prev_char == '\\' check mis-read the closing quote as escaped,
    // swallowing the following ';'. It must split into two statements.
    let stmts = split_statements(r"CREATE (:X {p: 'a\\'}); RETURN 1;");
    assert_eq!(stmts.len(), 2, "got {stmts:?}");
    assert!(stmts[1].contains("RETURN 1"));
}

#[test]
fn test_split_statements_unterminated_block_comment_kept_whole() {
    // `/*/` is NOT a closed block comment (the opening `*` is not a closer);
    // the whole thing stays one (unterminated) fragment.
    let stmts = split_statements("RETURN 1 /*/ RETURN 2");
    assert_eq!(stmts.len(), 1, "got {stmts:?}");
}

#[test]
fn test_split_statements_comment_before_dot_command() {
    // Issue #7 regression: a `//` comment before a dot-command used to get
    // glued to it, so `.begin` was swallowed into the next Cypher statement
    // and surfaced as "parse error: unexpected token \".\"". The comment
    // line must be discarded and the dot-command split out on its own.
    let stmts = split_statements("// header\n.begin\nCREATE (:X);\n.commit\n");
    assert_eq!(
        stmts,
        vec![".begin", "CREATE (:X)", ".commit"],
        "got {stmts:?}"
    );

    // A blank line between the comment and the command must not change that
    // (whitespace never counts as pending, so the dot still starts fresh).
    let stmts = split_statements("// c\n\n.begin\n");
    assert_eq!(stmts, vec![".begin"], "got {stmts:?}");
}

#[test]
fn test_split_statements_block_comment_same_line_dot() {
    // A block comment on the same line before `.begin` is comment text (not
    // statement content), so the dot-command is still detected and the
    // comment dropped from the emitted statement.
    let stmts = split_statements("/* c */ .begin\n");
    assert_eq!(stmts, vec![".begin"], "got {stmts:?}");
}

#[test]
fn test_split_statements_dot_command_no_trailing_newline() {
    // A script whose final line is a dot-command with no trailing newline
    // still terminates, dropping any preceding comment text.
    let stmts = split_statements("// c\n.begin");
    assert_eq!(stmts, vec![".begin"], "got {stmts:?}");
    let stmts = split_statements(".begin");
    assert_eq!(stmts, vec![".begin"], "got {stmts:?}");
}

#[test]
fn test_split_statements_dot_continuation_after_pending_cypher() {
    // REGRESSION GUARD: a property access wrapped onto its own line
    // (`RETURN n\n.name`) must NOT be mis-split into a bogus `.name`
    // dot-command. The dot starts a dot-command only when nothing is
    // pending — a real statement boundary — so checking just that the
    // last line starts with '.' (the naive fix) would break this.
    let stmts = split_statements("RETURN n\n.name;");
    assert_eq!(stmts, vec!["RETURN n\n.name"], "got {stmts:?}");
    assert!(!input_is_complete("RETURN n\n.name"));
}

#[test]
fn test_split_statements_dot_command_with_semicolon_argument() {
    // PRE-EXISTING LIMITATION, pinned so a future change can't silently
    // alter it: a `;` inside a dot-command argument is treated as a
    // statement terminator (dot-commands may be `;`-terminated, e.g.
    // `.begin;`), so `.read a;b.cypher` splits into two. Deliberately
    // NOT fixed here.
    let stmts = split_statements(".read a;b.cypher\n");
    assert_eq!(stmts, vec![".read a", "b.cypher"], "got {stmts:?}");
}

#[test]
fn test_split_statements_dot_command_free_text_and_inline_comment() {
    assert_eq!(
        split_statements(".read /Users/o'neil/a.cypher\nRETURN 1;"),
        vec![".read /Users/o'neil/a.cypher", "RETURN 1"]
    );
    assert_eq!(
        split_statements(".begin // inline\nRETURN 1;"),
        vec![".begin // inline", "RETURN 1"]
    );
    assert_eq!(
        split_statements("// note\n.begin /* text\nRETURN 1;"),
        vec![".begin /* text", "RETURN 1"]
    );
    assert_eq!(
        split_executable_statements("// note\n.begin;"),
        vec![".begin"]
    );
}

#[test]
fn test_split_statements_escaped_double_quote_backtick_and_division() {
    assert_eq!(
        split_statements(r#"RETURN "a\\"; RETURN 2;"#),
        vec![r#"RETURN "a\\""#, "RETURN 2"]
    );
    assert_eq!(
        split_statements(r"RETURN n.`a\`; RETURN 2;"),
        vec![r"RETURN n.`a\`", "RETURN 2"]
    );
    assert_eq!(split_statements("RETURN 4 / 2;"), vec!["RETURN 4 / 2"]);
}

#[test]
fn test_input_is_complete_basic() {
    assert!(input_is_complete("RETURN 1;"));
    assert!(!input_is_complete("MATCH (n)"));
    assert!(input_is_complete(".help"));
    assert!(input_is_complete(""));
    assert!(input_is_complete("   "));
}

#[test]
fn test_input_is_complete_unterminated_string_multiline() {
    // A multi-line unterminated string is detected incomplete.
    assert!(!input_is_complete("RETURN 'abc"));
    assert!(!input_is_complete("RETURN 'abc\nstill open"));
    assert!(input_is_complete("RETURN 'closed';"));
}

#[test]
fn test_input_is_complete_semicolon_in_string_or_comment() {
    // A ';' inside a string does not complete the statement.
    assert!(!input_is_complete("RETURN 'a;b'"));
    // A ';' inside a line comment does not complete either.
    assert!(!input_is_complete("RETURN 1 // done;"));
    // An open block comment is incomplete; a closed one with a trailing ';'
    // is complete.
    assert!(!input_is_complete("RETURN 1 /* open"));
    assert!(input_is_complete("RETURN 1 /* closed */;"));
}

#[test]
fn test_input_is_complete_multi_statement_last_pending() {
    // First statement terminated, second still open -> incomplete.
    assert!(!input_is_complete("CREATE (:A); CREATE (:B"));
    assert!(input_is_complete("CREATE (:A); CREATE (:B);"));
}

#[test]
fn test_input_is_complete_comment_then_dot_command() {
    // A comment line then a dot-command is complete even with no trailing
    // newline: the command's newline terminator is implied at end-of-input.
    assert!(input_is_complete("// header\n.begin"));
    // ...but the trailing-dot-command rule must be checked AFTER the open
    // block comment: `RETURN 1 /* open\n.begin` has an open comment, so it
    // must stay incomplete rather than completing on the trailing `.begin`.
    assert!(!input_is_complete("RETURN 1 /* open\n.begin"));
}

#[test]
fn test_input_is_complete_dot_command_free_text_and_multiline_followups() {
    assert!(input_is_complete(".echo don't"));
    assert!(input_is_complete("// note\n.echo don't"));
    assert!(input_is_complete(".cmd // inline"));
    assert!(input_is_complete(".cmd /* text"));
    assert!(!input_is_complete(".help\nRETURN 1"));
    assert!(input_is_complete(".help\nRETURN 1;"));
}

#[test]
fn test_input_is_complete_trailing_comments_escapes_and_division() {
    assert!(input_is_complete("RETURN 1; // trailing"));
    assert!(!input_is_complete("RETURN 1; /* open"));
    assert!(!input_is_complete(r#"RETURN "unterminated\"#));
    assert!(!input_is_complete(r"RETURN 'unterminated\"));
    assert!(input_is_complete(r"RETURN n.`a\`;"));
    assert!(!input_is_complete("RETURN 4 /"));
    assert!(input_is_complete("RETURN 4 / 2;"));
}

#[test]
fn test_leading_bom_is_stripped_once_at_the_start() {
    // REL8-3054: Windows PowerShell prepends a UTF-8 BOM when piping a
    // script; a single leading one is input decoration, not content, and
    // never reaches a statement's text.
    let stmts = split_statements("\u{feff}CREATE (:A); RETURN 1");
    assert_eq!(stmts, vec!["CREATE (:A)", "RETURN 1"], "got {stmts:?}");
    // A BOM before a dot-command still leaves the command recognizable.
    assert_eq!(split_statements("\u{feff}.help\n"), vec![".help"]);
    // A BOM-only script holds nothing to execute, like a whitespace-only
    // one, and is complete.
    assert!(split_executable_statements("\u{feff}").is_empty());
    assert!(input_is_complete("\u{feff}"));
    assert!(input_is_complete("\u{feff}RETURN 1;"));
    assert!(!input_is_complete("\u{feff}MATCH (n)"));
    assert!(input_is_complete("\u{feff}.help"));
    // Exactly one is stripped: a doubled BOM leaves the second in the
    // statement text, for the parser to reject as InvalidUnicodeCharacter.
    assert_eq!(
        split_executable_statements("\u{feff}\u{feff}RETURN 1"),
        vec!["\u{feff}RETURN 1"]
    );
}

#[test]
fn test_bom_elsewhere_is_kept_verbatim() {
    // Not at the very start: after leading whitespace, mid-script (a
    // later statement), inside a string, inside a comment — all stay
    // verbatim (statements are whitespace-trimmed as usual, so the
    // BOM survives the trim as statement content); the parser rejects
    // the top-level ones as InvalidUnicodeCharacter.
    assert_eq!(
        split_statements(" \u{feff}RETURN 1"),
        vec!["\u{feff}RETURN 1"]
    );
    assert_eq!(
        split_statements("RETURN 1; \u{feff}RETURN 2"),
        vec!["RETURN 1", "\u{feff}RETURN 2"]
    );
    assert_eq!(
        split_statements("RETURN '\u{feff}' AS s"),
        vec!["RETURN '\u{feff}' AS s"]
    );
    assert_eq!(
        split_statements("// \u{feff}note\nRETURN 1;"),
        vec!["// \u{feff}note\nRETURN 1"]
    );
    assert!(!input_is_complete(" \u{feff}RETURN 1"));
}

#[test]
fn lex_state_transitions_and_unterminated_modes() {
    let top = LexState::Comment(CommentState::TopLevel);
    assert_eq!(
        scan("").fragment,
        TrailingFragment::Empty(CommentState::TopLevel)
    );
    assert_eq!(
        scan("RETURN 1 / 2;").fragment,
        TrailingFragment::Empty(CommentState::TopLevel)
    );
    assert_eq!(scan("RETURN 1 /").fragment, TrailingFragment::Cypher(top));

    assert_eq!(scan("RETURN 'a'").fragment, TrailingFragment::Cypher(top));
    assert_eq!(
        scan(r"RETURN 'a\'b'").fragment,
        TrailingFragment::Cypher(top)
    );
    assert_eq!(
        scan(r"RETURN 'a\\'").fragment,
        TrailingFragment::Cypher(top)
    );
    assert_eq!(
        scan("RETURN 'open").fragment,
        TrailingFragment::Cypher(LexState::Quoted(Quote::Single))
    );
    assert_eq!(
        scan(r"RETURN 'open\").fragment,
        TrailingFragment::Cypher(LexState::Quoted(Quote::Single))
    );
    assert_eq!(
        scan("RETURN '\"/*//`").fragment,
        TrailingFragment::Cypher(LexState::Quoted(Quote::Single))
    );

    assert_eq!(
        scan(r#"RETURN "a""#).fragment,
        TrailingFragment::Cypher(top)
    );
    assert_eq!(
        scan(r#"RETURN "a\"b""#).fragment,
        TrailingFragment::Cypher(top)
    );
    assert_eq!(
        scan(r#"RETURN "a\\""#).fragment,
        TrailingFragment::Cypher(top)
    );
    assert_eq!(
        scan(r#"RETURN "open"#).fragment,
        TrailingFragment::Cypher(LexState::Quoted(Quote::Double))
    );
    assert_eq!(
        scan(r#"RETURN "open\"#).fragment,
        TrailingFragment::Cypher(LexState::Quoted(Quote::Double))
    );
    assert_eq!(
        scan(r#"RETURN "'/*//`"#).fragment,
        TrailingFragment::Cypher(LexState::Quoted(Quote::Double))
    );

    assert_eq!(scan("RETURN `a`").fragment, TrailingFragment::Cypher(top));
    assert_eq!(
        scan("RETURN `a``b`").fragment,
        TrailingFragment::Cypher(top)
    );
    assert_eq!(scan(r"RETURN `a\`").fragment, TrailingFragment::Cypher(top));
    assert_eq!(
        scan("RETURN `open").fragment,
        TrailingFragment::Cypher(LexState::Backtick)
    );
    assert_eq!(
        scan("RETURN `'\"/*//").fragment,
        TrailingFragment::Cypher(LexState::Backtick)
    );

    assert_eq!(
        scan("// note").fragment,
        TrailingFragment::Empty(CommentState::LineComment)
    );
    assert_eq!(
        scan("// '/*`").fragment,
        TrailingFragment::Empty(CommentState::LineComment)
    );
    assert_eq!(
        scan("// note\n").fragment,
        TrailingFragment::Empty(CommentState::TopLevel)
    );

    assert_eq!(
        scan("/* note */").fragment,
        TrailingFragment::Empty(CommentState::TopLevel)
    );
    assert_eq!(
        scan("/**/").fragment,
        TrailingFragment::Empty(CommentState::TopLevel)
    );
    assert_eq!(
        scan("/***/").fragment,
        TrailingFragment::Empty(CommentState::TopLevel)
    );
    assert_eq!(
        scan("/*/").fragment,
        TrailingFragment::Empty(CommentState::BlockComment)
    );
    assert_eq!(
        scan("/* '\"//`").fragment,
        TrailingFragment::Empty(CommentState::BlockComment)
    );
}

#[test]
fn trailing_fragment_transitions_and_resets() {
    let top = LexState::Comment(CommentState::TopLevel);
    assert_eq!(
        scan("").fragment,
        TrailingFragment::Empty(CommentState::TopLevel)
    );
    assert_eq!(
        scan("  \n\t ").fragment,
        TrailingFragment::Empty(CommentState::TopLevel)
    );
    assert_eq!(
        scan("// c\n/* d */ ").fragment,
        TrailingFragment::Empty(CommentState::TopLevel)
    );
    assert_eq!(
        scan("RETURN 1; // trailing").fragment,
        TrailingFragment::Empty(CommentState::LineComment)
    );
    assert_eq!(
        scan("RETURN 1; /* open").fragment,
        TrailingFragment::Empty(CommentState::BlockComment)
    );

    assert_eq!(scan("RETURN 1").fragment, TrailingFragment::Cypher(top));
    assert_eq!(scan("'lit'").fragment, TrailingFragment::Cypher(top));
    assert_eq!(scan("\"lit\"").fragment, TrailingFragment::Cypher(top));
    assert_eq!(scan("`id`").fragment, TrailingFragment::Cypher(top));
    assert_eq!(scan("/").fragment, TrailingFragment::Cypher(top));
    assert_eq!(
        scan("RETURN n\n.name").fragment,
        TrailingFragment::Cypher(top)
    );

    assert_eq!(scan(".begin").fragment, TrailingFragment::DotCommand);
    let dot_after_comment = scan("// c\n.begin");
    assert_eq!(dot_after_comment.fragment, TrailingFragment::DotCommand);
    assert_eq!(dot_after_comment.text, ".begin");
    assert_eq!(
        scan("// c\n.echo don't // inline").fragment,
        TrailingFragment::DotCommand
    );
    assert_eq!(
        scan("// c\n.begin\n").fragment,
        TrailingFragment::Empty(CommentState::TopLevel)
    );
    assert_eq!(
        scan("// c\n.begin;").fragment,
        TrailingFragment::Empty(CommentState::TopLevel)
    );
}

#[test]
fn test_split_statements_colon_command_is_line_based_like_a_dot_command() {
    assert_eq!(
        split_statements(":begin\nRETURN 1;\n:commit;\n:param {a: 1}\n"),
        vec![
            ":begin".to_string(),
            "RETURN 1".to_string(),
            ":commit".to_string(),
            ":param {a: 1}".to_string(),
        ]
    );
}

#[test]
fn test_split_statements_colon_inside_cypher_is_not_a_command() {
    assert_eq!(
        split_statements("RETURN {a: 1}\n:begin;"),
        vec!["RETURN {a: 1}\n:begin".to_string()]
    );
}

#[test]
fn test_input_is_complete_colon_command() {
    assert!(input_is_complete(":begin"));
    assert!(!input_is_complete("RETURN 1 AS x\n:begin"));
}
