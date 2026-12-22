use super::{
    field_terminator_char, split_csv_header, split_csv_line, text_after_closing_quote, RecordCursor,
};

// --- Helpers ----------------------------------------------------------------

/// The cursor's records as one vector — the record-breaking policy's
/// one test spelling.
fn split(text: &str, delim: char) -> Vec<String> {
    let mut cursor = RecordCursor::new(text);
    let mut out = Vec::new();
    while let Some(record) = cursor.next_record(delim).expect("terminated quotes") {
        out.push(record.to_owned());
    }
    out
}

/// The error a cursor ends in under `delim`, or `None` when it walks clean.
fn walk_error_with(text: &str, delim: char) -> Option<String> {
    let mut cursor = RecordCursor::new(text);
    loop {
        match cursor.next_record(delim) {
            Ok(Some(_)) => {}
            Ok(None) => return None,
            Err(error) => return Some(error.to_string()),
        }
    }
}

/// Assert that walking `text` with `delim` fails with an unterminated quote
/// at `position`, returning the error message for any further assertions.
fn refused_at(text: &str, delim: char, position: usize) -> String {
    let message = walk_error_with(text, delim)
        .unwrap_or_else(|| panic!("{text:?} (delim {delim:?}) must be refused"));
    let expected = format!("Missing end quote at position {position}");
    assert!(
        message.contains(&expected),
        "{text:?} (delim {delim:?}): expected {expected:?}, got {message:?}"
    );
    message
}

/// The walk over `text` under `delim` refuses the character at byte
/// `offending` after a closing quote — the typed refusal, not its text.
fn assert_refused_after_close(text: &str, delim: char, offending: usize) {
    assert_eq!(
        walk_error_with(text, delim),
        Some(text_after_closing_quote(text, offending).to_string()),
        "{text:?} delim {delim:?}"
    );
}

fn assert_walks_clean(text: &str, delim: char) {
    assert_eq!(walk_error_with(text, delim), None, "{text:?} {delim:?}");
}

// --- Record breaks & cursor parity ------------------------------------------

#[test]
fn final_record_without_line_ending_strips_trailing_cr() {
    let rs = split("a,b\r\nc,d\r", ',');
    assert_eq!(rs, ["a,b", "c,d"]);
}

#[test]
fn a_lone_cr_ends_a_record_and_crlf_is_one_break() {
    assert_eq!(split("id,name\r1,a\r2,b", ','), ["id,name", "1,a", "2,b"]);
    assert_eq!(split("a\r\nb\nc\rd\r\n", ','), ["a", "b", "c", "d"]);
    assert_eq!(split("a\r\rb", ','), ["a", "", "b"]);
    assert_eq!(split("a\r\n\r\nb", ','), ["a", "", "b"]);
    assert_eq!(split("a,b\r", ','), ["a,b"]);
}

#[test]
fn a_cr_inside_quotes_is_field_data() {
    let records = split("a,\"x\ry\"\rb,\"p\r\nq\"", ',');
    assert_eq!(records, ["a,\"x\ry\"", "b,\"p\r\nq\""]);
}

#[test]
fn a_cr_terminator_splits_fields_never_records() {
    assert_eq!(split("a\rb\nc\rd", '\r'), ["a\rb", "c\rd"]);
    assert_eq!(split("a\rb\r\nc\r", '\r'), ["a\rb", "c\r"]);
    assert_eq!(
        split_csv_line("a\rb", '\r'),
        [Some("a".into()), Some("b".into())]
    );
}

#[test]
fn a_newline_terminator_still_breaks_on_a_lone_cr() {
    assert_eq!(split("1\r2\r\n3\n4", '\n'), ["1", "2", "3", "4"]);
}

#[test]
fn newline_field_terminator_keeps_one_row_per_line() {
    let rs = split("1\n2\n3", '\n');
    assert_eq!(rs, ["1", "2", "3"]);
    assert_eq!(
        split("\"closed\"\nplain\nsay \"hi\"\n", '\n'),
        ["\"closed\"", "plain", "say \"hi\""]
    );
    assert_eq!(split_csv_header("1", '\n'), vec!["1".to_string()]);
}

#[test]
fn quoted_field_with_newline_stays_one_record() {
    let records = split("1,\"line one\nline two\",3\n4,four,5\n", ',');
    assert_eq!(records, vec!["1,\"line one\nline two\",3", "4,four,5"]);
    assert_eq!(
        split_csv_header(&records[0], ','),
        vec!["1", "line one\nline two", "3"]
    );
}

#[test]
fn quoted_record_break_with_crlf_and_blank_lines() {
    let records = split("a,\"b\r\nc\"\r\n\r\n\"d\",e", ',');
    assert_eq!(records, vec!["a,\"b\r\nc\"", "", "\"d\",e"]);
}

#[test]
fn stray_quote_never_swallows_a_record_break() {
    // A `"` not at a field start is literal, so it cannot start a
    // quoted field that eats the following lines.
    let records = split("say \"hi\",1\nnext,2\n", ',');
    assert_eq!(records, vec!["say \"hi\",1", "next,2"]);
}

#[test]
fn backslash_escaped_quote_keeps_multiline_record() {
    let records = split("1,\"a\\\"\nb\",3\n4,5,6\n", ',');
    assert_eq!(records, vec!["1,\"a\\\"\nb\",3", "4,5,6"]);
    assert_eq!(split_csv_header(&records[0], ','), vec!["1", "a\"\nb", "3"]);
}

#[test]
fn backslash_escaped_quote_preserves_quoted_cr_and_breaks_on_unquoted_cr() {
    let records = split("1,\"a\\\"\rb\",3\r4,\"c\\\\\",6\r", ',');
    assert_eq!(records, vec!["1,\"a\\\"\rb\",3", "4,\"c\\\\\",6"]);
    assert_eq!(split_csv_header(&records[0], ','), vec!["1", "a\"\rb", "3"]);
    assert_eq!(split_csv_header(&records[1], ','), vec!["4", "c\\", "6"]);
}

/// The cursor's counted remainder always equals what walking it yields
/// — the charge fact the streaming feed reads must not drift from the
/// records the feed generates.
#[test]
fn the_cursor_counts_what_it_yields() {
    let cases: &[(&str, char)] = &[
        ("a,b\r\nc,d\r", ','),
        ("1\n2\n3", '\n'),
        ("1,\"line one\nline two\",3\n4,four,5\n", ','),
        ("a,\"b\r\nc\"\r\n\r\n\"d\",e", ','),
        ("say \"hi\",1\nnext,2\n", ','),
        ("a\r", ','),
        ("a\r", '\n'),
        ("id,name\r1,a\r2,b", ','),
        ("a\r\rb\r\n", ','),
        ("1\r2\r\n3", '\n'),
        ("a\rb\nc", '\r'),
        ("\r", ','),
        ("\n", '\n'),
        ("", ','),
        ("no breaks at all", ','),
        ("1,\"a\\\"b\"\n2,\"c\\\\\",3\n", ','),
        ("1,\"a\\\"\nb\",3\n4,5,6\n", ','),
        ("1,\"a\\\"\rb\",3\r4,5,6\r", ','),
        ("1,\"a\\\"b\"\r2,\"c\\\\\"\r", ','),
    ];
    for &(text, delim) in cases {
        let walked = split(text, delim);
        assert_eq!(
            RecordCursor::new(text)
                .remaining_records(delim, |_| true)
                .unwrap(),
            walked.len(),
            "count parity on {text:?} delim {delim:?}"
        );
    }
}

// --- Field quoting & escapes ------------------------------------------------

#[test]
fn quoted_field_with_delimiter_stays_one_cell() {
    let cells = split_csv_header("1,\"Neo4j, Cypher and graphs\",x", ',');
    assert_eq!(cells, vec!["1", "Neo4j, Cypher and graphs", "x"]);
}

#[test]
fn doubled_quote_inside_quoted_field_is_one_quote() {
    let cells = split_csv_header("\"a \"\"quoted\"\" b\",2", ',');
    assert_eq!(cells, vec!["a \"quoted\" b", "2"]);
}

#[test]
fn unquoted_lines_are_unchanged() {
    assert_eq!(split_csv_header("a,b,c", ','), vec!["a", "b", "c"]);
    assert_eq!(split_csv_header("a", ','), vec!["a"]);
}

#[test]
fn unterminated_quote_is_preserved_not_dropped() {
    // RFC violation, but the row must not silently lose data.
    let cells = split_csv_header("\"open,ended", ',');
    assert_eq!(cells, vec!["open,ended"]);
}

#[test]
fn custom_field_terminator_respects_quotes() {
    let cells = split_csv_header("a\t\"b\tc\"\td", '\t');
    assert_eq!(cells, vec!["a", "b\tc", "d"]);
}

#[test]
fn escaped_quote_inside_a_quoted_field_is_one_quote() {
    assert_eq!(split_csv_header("1,\"a\\\"b\"", ','), vec!["1", "a\"b"]);
    assert_eq!(
        split_csv_header("\"\\\"\",\"\\\"\\\"\",\"\\\"a\\\"\"", ','),
        vec!["\"", "\"\"", "\"a\""]
    );
    assert_eq!(
        split_csv_header("\"\\\"a\"\"b\\\"\",\"\\\"\"\"\"", ','),
        vec!["\"a\"b\"", "\"\""]
    );
}

#[test]
fn escaped_backslash_inside_a_quoted_field_and_before_closing_quote() {
    assert_eq!(
        split_csv_header("\"\\\\\",\"a\\\\\",\"\\\\\\\\\",\"\\\\\\\"\",b", ','),
        vec!["\\", "a\\", "\\\\", "\\\"", "b"]
    );
}

#[test]
fn backslash_before_any_other_character_stays_literal() {
    assert_eq!(
        split_csv_header("\"a\\nb\",\"f\\oo\",\"a\\,b\"", ','),
        vec!["a\\nb", "f\\oo", "a\\,b"]
    );
}

#[test]
fn backslashes_outside_quotes_are_literal() {
    assert_eq!(
        split_csv_header("a\\\"b,c\\\\d,\\\"e\\\"", ','),
        vec!["a\\\"b", "c\\\\d", "\\\"e\\\""]
    );
}

// --- Unterminated-quote refusals --------------------------------------------

/// A quoted field still open when the text ends is refused with
/// Neo4j's wording and the opening quote's character position — and
/// carries none of the source text.
#[test]
fn an_unterminated_quote_at_the_end_of_the_text_is_refused() {
    // Raw `"\"`: the quote opens, `\"` is an escaped quote, and the
    // field never closes (`""""` on the next line is two `""` escapes).
    let text = "name,x\n'a',\"\"\n'b',\"\\\"\n'c',\"\"\"\"\n";
    let message = refused_at(text, ',', 18);
    assert!(
        !message.contains("'b'") && !message.contains("name"),
        "{message}"
    );
}

#[test]
fn records_before_the_unterminated_one_are_yielded_first() {
    let text = "name,x\n'a',\"\"\n'b',\"\\\"\n'c',\"\"\"\"\n";
    let mut cursor = RecordCursor::new(text);
    assert_eq!(cursor.next_record(',').unwrap(), Some("name,x"));
    assert_eq!(cursor.next_record(',').unwrap(), Some("'a',\"\""));
    assert!(cursor.next_record(',').is_err());
}

#[test]
fn the_count_fails_with_the_walks_own_error() {
    let text = "a,\"open\nb\n";
    let counted = RecordCursor::new(text)
        .remaining_records(',', |_| true)
        .unwrap_err()
        .to_string();
    assert_eq!(Some(counted), walk_error_with(text, ','));
}

#[test]
fn closed_and_edge_quotes_still_walk_clean() {
    for text in [
        "a,\"b\"",                      // quote closes at the last character
        "a,\"b\"\"\"",                  // doubled quote then the closing one
        "a,\"\"",                       // an empty quoted field at the end
        "a,\"\\\"\"",                   // backslash-escaped quote then closing quote
        "a,\"b\\\\\"",                  // escaped backslash then closing quote
        "a,\"\\\\\\\"\"",               // escaped backslash, escaped quote, closing quote
        "1,\"line one\nline two\",3\n", // a terminated multi-line field
        "1,\"a\\\"\nb\",3\n",           // escaped quote inside a multi-line field
        "say \"hi\",1\nnext,2\n",       // a stray quote never opens a field
        "",
    ] {
        assert_walks_clean(text, ',');
    }
}

#[test]
fn backslash_escaped_quote_at_eof_leaves_field_open() {
    // Each case leaves the quoted field open at EOF: trailing `\"`,
    // `\\` + `\"`, a lone trailing `\`, and `\\` + `""`.
    for text in ["a,\"b\\\"", "a,\"b\\\\\\\"", "a,\"b\\", "a,\"b\\\\\"\""] {
        refused_at(text, ',', 2);
    }
}

#[test]
fn newline_terminator_refuses_backslash_escaped_quote_at_line_end() {
    let mut cursor = RecordCursor::new("ok\n\"a\\\"\nnext\n");
    assert_eq!(cursor.next_record('\n').unwrap(), Some("ok"));
    refused_at("ok\n\"a\\\"\nnext\n", '\n', 3);
}

/// With `FIELDTERMINATOR '\n'` every line is one record, so a line whose
/// quoted field never closes is refused like the general path's.
#[test]
fn a_newline_terminator_refuses_a_line_with_an_open_quote() {
    let mut cursor = RecordCursor::new("plain\n\"open\nnext\n");
    assert_eq!(cursor.next_record('\n').unwrap(), Some("plain"));
    refused_at("plain\n\"open\nnext\n", '\n', 6);
}

#[test]
fn a_doubled_quote_at_the_end_does_not_close_the_field() {
    refused_at("a,\"b\"\"", ',', 2);
}

/// The scan to the end of the text stays inside the one source the
/// byte cap already bounds: a very long unterminated field is refused
/// in one pass over borrowed text, nothing buffered beyond it.
#[test]
fn a_huge_unterminated_field_is_refused_in_one_pass() {
    let mut text = String::from("h\n\"");
    text.push_str(&"x".repeat(4 << 20));
    let message = refused_at(&text, ',', 2);
    assert!(message.len() < 200, "the message must stay bounded");
}

// --- Text-after-closing-quote refusals --------------------------------------

#[test]
fn text_after_a_closing_quote_is_refused_with_its_position() {
    assert_refused_after_close("id,name\n2,\"d\"e\n", ',', 13);
    assert_refused_after_close("\"a\"b", ',', 3);
    assert_refused_after_close("\"d\" ,x", ',', 3);
    assert_refused_after_close("\"id\"x,name\n1,a", ',', 4);
    assert_refused_after_close("a,\"b\"\"c\"d", ',', 8);
}

#[test]
fn a_quote_after_a_closing_quote_is_refused_unless_it_is_escaped() {
    assert_refused_after_close("\"a\"\"\"b", ',', 5);
    assert_refused_after_close("\"a\" \"b\"", ',', 3);
}

#[test]
fn text_after_a_closing_quote_following_backslash_escapes_is_refused() {
    assert_refused_after_close("\"a\\\"b\"x", ',', 6);
    assert_refused_after_close("\"a\\\\\"x", ',', 5);
    assert_walks_clean("\"a\\\\\\\"b\"", ',');
    assert_walks_clean("\"a\\\"b\",c", ',');
    assert_walks_clean("\"a\\\\\"\r\n\"b\"", ',');
}

#[test]
fn a_closing_quote_followed_by_a_delimiter_or_break_is_valid() {
    for text in [
        "\"a\",",
        "\"a\",b",
        "\"a\"\r\n",
        "\"a\"\r",
        "\"a\"\n",
        "\"a\"",
        "\"\"",
        "\"a\"\"b\"",
        "\"a\",\"b\"\n\"c\",\"d\"\r\n",
    ] {
        assert_walks_clean(text, ',');
    }
}

#[test]
fn the_refusal_follows_the_field_terminator() {
    assert_walks_clean("\"a\";\"b\"", ';');
    assert_refused_after_close("\"a\",b", ';', 3);
    assert_walks_clean("\"a\" \"b\"", ' ');
    assert_walks_clean("\"a\"\tb", '\t');
    assert_refused_after_close("\"a\" b", '\t', 3);
    assert_walks_clean("\"a\"\n\"b\"\n", '\n');
    assert_refused_after_close("\"a\"x\n", '\n', 3);
    assert_walks_clean("\"a\"\r\"b\"", '\r');
}

#[test]
fn the_count_fails_with_the_walks_own_error_after_a_closing_quote() {
    let text = "a,\"b\"c\n";
    let counted = RecordCursor::new(text)
        .remaining_records(',', |_| true)
        .unwrap_err()
        .to_string();
    assert!(counted.contains("after an ending quote"), "{counted}");
    assert_refused_after_close(text, ',', 5);
}

#[test]
fn a_refusal_carries_none_of_the_source_text() {
    let mut cursor = RecordCursor::new("secret,\"hidden\"x");
    let message = cursor.next_record(',').unwrap_err().to_string();
    assert!(!message.contains("secret") && !message.contains("hidden"));
}

// --- Headers, empty cells & terminator validation ---------------------------

#[test]
fn header_row_is_quote_aware_too() {
    let cells = split_csv_header("id,\"the, header\",n", ',');
    assert_eq!(cells, vec!["id", "the, header", "n"]);
}

#[test]
fn empty_fields_and_only_quotes() {
    assert_eq!(split_csv_header(",\"\",x", ','), vec!["", "", "x"]);
    assert_eq!(split_csv_header("a,,", ','), vec!["a", "", ""]);
}

#[test]
fn an_unquoted_empty_field_is_absent_and_a_quoted_one_is_empty() {
    let s = |v: &str| Some(v.to_string());
    assert_eq!(
        split_csv_line(",\"\",x,,\"\"", ','),
        vec![None, s(""), s("x"), None, s("")]
    );
    assert_eq!(split_csv_line("", ','), vec![None]);
    assert_eq!(split_csv_line("a,", ','), vec![s("a"), None]);
}

#[test]
fn field_terminator_must_be_exactly_one_char() {
    assert_eq!(field_terminator_char(None).unwrap(), ',');
    assert_eq!(field_terminator_char(Some("\t")).unwrap(), '\t');
    for invalid in ["||", ",;", ""] {
        assert!(
            field_terminator_char(Some(invalid)).is_err(),
            "{invalid:?} must be rejected"
        );
    }
}
