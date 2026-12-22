//! Guard against new unbounded `Vec<Row>` operators in `relate-executor`
//! (ADR-0555). A non-test fn whose return type contains `Vec<Row>`
//! materializes memory proportional to output cardinality, so every such
//! fn must be named in the committed allowlist with a reason; a stale
//! allowlist entry fails too, so the list only shrinks.
//!
//! A fn returning the inter-clause stream (`RowStream`, ADR-0660) is
//! caught by the same rule's other half: wrapping a container in
//! `RowStream::held` means the fn built its output before handing the
//! stream on, exactly the materialization the stream exists to avoid.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::committed_list;
use crate::source_mask::mask;
use crate::{slash_path, walk_files};

/// Executor sources scanned, relative to the workspace root.
pub const SCAN_DIR: &str = "relate/relate-executor/src";
/// Committed allowlist, relative to the workspace root.
pub const ALLOWLIST: &str = "testing/xtask/row_vec_allowlist.txt";

/// Index just past the `}` closing the `{` at `open`.
fn skip_block(s: &str, open: usize) -> usize {
    let mut depth = 0usize;
    for (i, c) in s[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return open + i + 1;
                }
            }
            _ => {}
        }
    }
    s.len()
}

/// Remove every `#[cfg(test)]` item (a `mod` or fn body, or a `;` item).
fn strip_cfg_test(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(p) = rest.find("#[cfg(test)]") {
        out.push_str(&rest[..p]);
        let after = &rest[p + "#[cfg(test)]".len()..];
        let stop = after.find(['{', ';']).unwrap_or(after.len());
        let cut = if after[stop..].starts_with('{') {
            skip_block(after, stop)
        } else {
            (stop + 1).min(after.len())
        };
        rest = &after[cut..];
    }
    out.push_str(rest);
    out
}

/// The whitespace-stripped return type of the signature text after the fn
/// name (generics, parameter list, `-> Ret`, optional `where`), or `None`
/// without one. The parameter list is skipped by paren matching, so an
/// `Fn(..) -> Vec<Row>` bound or parameter is not the fn's own return type.
fn return_type(sig: &str) -> Option<String> {
    let mut angle = 0usize;
    let mut prev = ' ';
    let mut open = None;
    for (i, c) in sig.char_indices() {
        match c {
            '<' => angle += 1,
            '>' if prev != '-' => angle = angle.saturating_sub(1),
            '(' if angle == 0 => {
                open = Some(i);
                break;
            }
            _ => {}
        }
        prev = c;
    }
    let open = open?;
    let mut depth = 0usize;
    let mut close = None;
    for (i, c) in sig[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(open + i + 1);
                    break;
                }
            }
            _ => {}
        }
    }
    let rest = sig[close?..].trim_start().strip_prefix("->")?;
    Some(before_where_clause(rest).split_whitespace().collect())
}

/// `ty` cut at a whole-word `where` (preceded by start, whitespace, `>` or
/// `)`, followed by whitespace, `{` or the end), so an identifier that merely
/// contains the letters (`Elsewhere`) is not truncated.
fn before_where_clause(ty: &str) -> &str {
    ty.match_indices("where")
        .find(|&(p, w)| {
            let before = ty[..p].chars().next_back();
            let after = ty[p + w.len()..].chars().next();
            before.is_none_or(|c| c.is_whitespace() || c == '>' || c == ')')
                && after.is_none_or(|c| c.is_whitespace() || c == '{')
        })
        .map_or(ty, |(p, _)| &ty[..p])
}

/// Types that carry an unbounded `Vec<Row>` in a field or variant, so a fn
/// returning one materializes rows exactly as one returning `Vec<Row>` does.
/// A drift test checks each still names `Vec<Row>` in its definition.
pub const ROW_VEC_CARRIERS: [(&str, &str); 3] = [
    ("FrontierRows", "exec/frontier/frontier_run.rs"),
    ("LadderRun", "exec/ladder_facts.rs"),
    ("CallClauseOut", "exec/procedures/mod.rs"),
];

/// Whether `c` can be part of an identifier — the one spelling every
/// whole-word and name-extraction read below shares.
fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The identifier that starts `text` (empty when `text` starts with a
/// non-identifier character).
fn ident_at(text: &str) -> &str {
    let end = text
        .char_indices()
        .find(|&(_, c)| !is_ident_char(c))
        .map_or(text.len(), |(i, _)| i);
    &text[..end]
}

/// Whether the identifier match at `at` in `text` starts a word: no
/// identifier character right before it.
fn starts_word(text: &str, at: usize) -> bool {
    !text[..at].chars().next_back().is_some_and(is_ident_char)
}

/// Whether the match of `len` bytes at `at` in `text` is a whole
/// identifier: no identifier character on either side.
fn is_whole_word(text: &str, at: usize, len: usize) -> bool {
    starts_word(text, at) && !text[at + len..].chars().next().is_some_and(is_ident_char)
}

/// Whether `word` occurs in `ty` as a whole identifier.
fn mentions_word(ty: &str, word: &str) -> bool {
    ty.match_indices(word)
        .any(|(p, w)| is_whole_word(ty, p, w.len()))
}

/// The text of the `struct`/`enum` definition named `name` in masked
/// source `code` (from the name to the closing `}` at line start), or
/// `None` when it is not defined there.
#[cfg(test)]
fn defined_body<'a>(code: &'a str, name: &str) -> Option<&'a str> {
    let at = ["struct ", "enum "]
        .iter()
        .flat_map(|kw| code.match_indices(kw).map(|(p, _)| p + kw.len()))
        .find(|&p| ident_at(&code[p..]) == name)?;
    let body = &code[at..];
    Some(&body[..body.find("\n}\n")?])
}

/// Whether a whitespace-stripped type names `Vec<Row>` anywhere (whole-word
/// `Vec`, so `SmallVec<Row>` is not one) or a [`ROW_VEC_CARRIERS`] type.
fn mentions_row_vec(ty: &str) -> bool {
    mentions_word(ty, "Vec<Row>")
        || ROW_VEC_CARRIERS
            .iter()
            .any(|(name, _)| mentions_word(ty, name))
}

/// Names of fns in `src` (outside `#[cfg(test)]`) whose return type
/// contains `Vec<Row>` anywhere (`Option<Vec<Row>>`, `Result<(Vec<Row>, X)>`, ...) or names a
/// [`ROW_VEC_CARRIERS`] type — or whose return type names `RowStream` and
/// whose body wraps a container in `RowStream::held`.
///
/// shortcut: only the `RowStream::held` wrap is detected; a fn that
/// collects and then calls `RowStream::emitting` evades the rule, upgrade
/// it when a clause writes such a site.
pub fn row_vec_fns(src: &str) -> BTreeSet<String> {
    let code = strip_cfg_test(&mask(src));
    let mut found = BTreeSet::new();
    for (p, _) in code.match_indices("fn ") {
        // `fn` as a whole word at its front: `cfn`-style tails are not fns.
        if !starts_word(&code, p) {
            continue;
        }
        let sig = &code[p + 3..];
        let name = ident_at(sig).to_string();
        let Some(end) = sig.find(['{', ';']) else {
            continue;
        };
        let Some(ret) = return_type(&sig[name.len()..end]) else {
            continue;
        };
        let held_container = mentions_word(&ret, "RowStream")
            && sig[end..].starts_with('{')
            && sig[end..skip_block(sig, end)].contains("RowStream::held(");
        if mentions_row_vec(&ret) || held_container {
            found.insert(name);
        }
    }
    found
}

fn is_test_file(rel: &str) -> bool {
    rel.contains("test_support/")
        || rel
            .rsplit('/')
            .next()
            .is_some_and(|f| f == "tests.rs" || f.ends_with("_tests.rs"))
}

/// Every `<file>::<fn>` site under `SCAN_DIR`, file relative to `SCAN_DIR`.
///
/// One [`walk_files`] pass: each non-test `.rs` file is read where the
/// walk yields it, so no intermediate file list (and no re-joined path)
/// stands between the walk and the scan.
fn scan(root: &Path) -> Result<BTreeSet<String>, String> {
    let base = root.join(SCAN_DIR);
    let mut sites = BTreeSet::new();
    walk_files(&base, &mut |path, rel| {
        let rel = slash_path(rel);
        if path.extension().is_none_or(|e| e != "rs") || is_test_file(&rel) {
            return Ok(());
        }
        let src = fs::read_to_string(path).map_err(|e| format!("{rel}: {e}"))?;
        sites.extend(row_vec_fns(&src).into_iter().map(|f| format!("{rel}::{f}")));
        Ok(())
    })?;
    Ok(sites)
}

fn parse_allowlist_line(line: &str) -> Result<String, String> {
    let (site, reason) = line.split_once('#').unwrap_or((line, ""));
    let site = site.trim();
    if site.is_empty() || reason.trim().is_empty() {
        return Err(format!("allowlist line lacks `<site> # <reason>`: {line}"));
    }
    Ok(site.to_string())
}

fn on_added(site: &str) -> String {
    format!(
        "{site}: materializes rows proportional to its output (a Vec<Row> return or a \
         RowStream::held container) and is not in {ALLOWLIST} (ADR-0555, ADR-0660)"
    )
}

fn on_removed(site: &str) -> String {
    format!("{site}: allowlisted in {ALLOWLIST} but no longer exists; remove it")
}

/// Run the guard against the workspace at `root`.
pub fn check(root: &Path) -> Result<Vec<String>, String> {
    committed_list::check_file(
        root,
        ALLOWLIST,
        parse_allowlist_line,
        || scan(root),
        on_added,
        on_removed,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fixtures::string_set as set;

    fn parse_allowlist(text: &str) -> Result<BTreeSet<String>, String> {
        committed_list::parse_entries(text, ALLOWLIST, parse_allowlist_line)
    }

    fn diff(found: &BTreeSet<String>, allowed: &BTreeSet<String>) -> Vec<String> {
        committed_list::diff_sets(found, allowed, on_added, on_removed)
    }

    const SRC: &str = "
fn ok() -> usize { 1 }
fn listed(a: u8) -> Result<Vec<Row>> { todo!() }
#[cfg(test)]
mod tests { fn helper() -> Vec<Row> { vec![] } }
";

    #[test]
    fn allowlisted_fns_pass_and_test_fns_are_ignored() {
        let found = row_vec_fns(SRC);
        assert_eq!(found, set(["listed"].as_slice()));
        assert!(diff(&found, &set(["listed"].as_slice())).is_empty());
    }

    #[test]
    fn new_fn_returning_result_vec_row_fails() {
        let src = format!(
            "{SRC}\npub(crate) fn fresh(\n    x: u8,\n) -> Result<Vec<Row>> {{ todo!() }}\n"
        );
        let found = row_vec_fns(&src);
        let v = diff(&found, &set(["listed"].as_slice()));
        assert_eq!(v.len(), 1);
        assert!(v[0].starts_with("fresh:"));
    }

    #[test]
    fn any_return_type_nesting_vec_row_is_flagged() {
        let src = "
fn a() -> Option<Vec<Row>> { todo!() }
fn b() -> Result<Option<Vec<Row>>> { todo!() }
fn c() -> Result<(Vec<Row>, X)> { todo!() }
fn d() -> Result<Vec<Row>, E> { todo!() }
fn e<F: Fn(u8) -> Vec<Row>>(f: F) -> Result<(Vec<Row>, X)> where F: Copy { todo!() }
fn g<T>(x: T) -> Result<Vec<  Row  >> { todo!() }
fn fine1(f: impl Fn() -> Vec<Row>) -> usize { 0 }
fn fine2() -> Vec<RowId> { todo!() }
fn fine3() -> Option<SmallVec<Row>> { todo!() }
fn fine4() -> Result<Vec<Rows>> { todo!() }
";
        assert_eq!(
            row_vec_fns(src),
            set(["a", "b", "c", "d", "e", "g"].as_slice())
        );
    }

    /// ADR-0660: a fn that returns the inter-clause stream but wraps a
    /// container in it built its output first — the hub join's former
    /// `RowStream::held(out)` is the case that motivated the rule. A
    /// stream producer over a sequence (`emitting`/`profiled`) and a fn
    /// holding a container it was handed are not flagged.
    #[test]
    fn a_stream_returning_fn_wrapping_a_held_container_is_flagged() {
        let src = "
fn join(rows: &[(Row, Used)]) -> Result<Option<RowStream<'a>>> {
    let mut out = Vec::new();
    out.push(Row::new());
    Ok(Some(RowStream::held(out)))
}
fn streams(rows: Vec<Row>) -> RowStream<'a> {
    RowStream::emitting(rows.into_iter().map(Ok))
}
fn hands_back(rows: Vec<Row>) -> RowStream<'a> {
    // RowStream::held(rows) in prose is not a call
    RowStream::profiled(feed, None)
}
";
        let found = row_vec_fns(src);
        assert_eq!(found, set(["join"].as_slice()));
        assert!(diff(&found, &set(["join"].as_slice())).is_empty());
        assert_eq!(diff(&found, &set(&[])).len(), 1);
    }

    #[test]
    fn carrier_types_are_flagged_whole_word() {
        let src = "
fn a() -> Result<FrontierRows> { todo!() }
fn b() -> Result<LadderRun> { todo!() }
fn fine() -> Result<LadderRunner> { todo!() }
";
        assert_eq!(row_vec_fns(src), set(["a", "b"].as_slice()));
    }

    #[test]
    fn carriers_still_hold_a_row_vec() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for (name, file) in ROW_VEC_CARRIERS {
            // Comments and strings masked: a doc line naming the type or
            // `Vec<Row>` is not the definition.
            let path = root.join(SCAN_DIR).join(file);
            let code = mask(
                &fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("carrier {name} readable at {path:?}: {e}")),
            );
            let body = defined_body(&code, name)
                .unwrap_or_else(|| panic!("{name} defined in {file} with a closing brace"));
            assert!(
                mentions_word(body, "Vec<Row>"),
                "{name} no longer carries Vec<Row>"
            );
        }
    }

    #[test]
    fn where_cut_is_whole_word_only() {
        let src = "
fn a() -> Elsewhere<Vec<Row>> { todo!() }
fn b<T>() -> Vec<Row> where T: X { todo!() }
fn fine() -> Vec<RowId> where T: Row { todo!() }
";
        assert_eq!(row_vec_fns(src), set(["a", "b"].as_slice()));
    }

    #[test]
    fn stale_allowlist_entry_fails() {
        let v = diff(&row_vec_fns(SRC), &set(["listed", "gone"].as_slice()));
        assert_eq!(v.len(), 1);
        assert!(v[0].starts_with("gone:"));
    }

    #[test]
    fn allowlist_requires_reason() {
        assert!(parse_allowlist("a.rs::f\n").is_err());
        assert!(parse_allowlist("a.rs::f #   \n").is_err());
        assert!(parse_allowlist("a.rs::f #\n").is_err());
        assert_eq!(
            parse_allowlist("# c\na.rs::f # why\n").unwrap(),
            set(["a.rs::f"].as_slice())
        );
    }
}
