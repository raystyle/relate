//! `cargo xtask dup`: an advisory report of new clones (ADR-0965).
//!
//! A token-window clone detector over the tracked `.rs` files. Each file
//! is lexed to tokens; doc attributes, `use` items and test-gated items
//! are dropped; identifiers (keywords kept) and literals (kept by kind)
//! are normalised. A window of [`WINDOW`] tokens that occurs at two or more
//! places is a clone group. The report lists the groups the working tree
//! has and the merge base did not, so it names what a change introduced.
//! It never fails on a finding: measured precision is 35-46% (ADR-0965).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::process::ExitCode;

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use syn::Meta;

use crate::ratchet::{git_paths, merge_base, sources_at, tracked_sources, Source};
use crate::{parse_ratchet_args, Outcome, RatchetArgs};

/// Tokens in one clone window.
const WINDOW: usize = 200;
/// A window with more literal tokens than this share is a data table.
const MAX_LITERAL_SHARE: f64 = 0.05;
/// A window with more `=>` tokens than this share is a match-arm table.
const MAX_ARROW_SHARE: f64 = 0.03;
/// Most runs printed; the rest are counted.
const MAX_REPORTED: usize = 40;

/// Paths outside the report: generated tables, tests, experimental code.
const EXCLUDED_PREFIXES: &[&str] = &["testing/relate-vortex-lab/"];
const GENERATED: &[&str] = &["unicode_identifier/tables.rs", "regex_dialect/blocks.rs"];

const HELP: &str = "\
Report clones a change introduced (ADR-0965). Advisory: never fails on a finding.

Usage: cargo xtask dup [OPTIONS]

Options:
  --base <REF>  Ref whose merge base the report compares against
                (default: origin/main; a ref that does not resolve exits 2)
  -h, --help    Print help

Finds token windows of 200 tokens (identifiers and literals normalised;
doc attributes, `use` items, test-gated items, data tables and match-arm
tables dropped) that occur at two or more places in the working tree and
did not at the merge base, and prints each as `<path>:<lines> == <path>:<lines>`.
When GITHUB_STEP_SUMMARY is set the report is also appended there.

Exit status:
  0  report printed, with or without findings
  2  usage error, or git or a source file could not be read or lexed

A GITHUB_STEP_SUMMARY that cannot be written prints a warning and does not change the exit status.
";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Other,
    Literal,
    Arrow,
}

#[derive(Clone, Copy)]
struct Tok {
    hash: u64,
    line: usize,
    kind: Kind,
}

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

const KEYWORDS: &[&str] = &[
    "fn", "let", "match", "if", "else", "for", "while", "loop", "return", "impl", "struct", "enum",
    "use", "mod", "pub", "self", "Self", "mut", "ref", "as", "in", "where", "trait", "type",
    "const", "static", "unsafe", "async", "await", "move", "break", "continue", "true", "false",
    "Some", "None", "Ok", "Err",
];

fn tok(text: &str, line: usize, kind: Kind) -> Tok {
    Tok {
        hash: fnv(text),
        line,
        kind,
    }
}

fn is_punct(tt: Option<&TokenTree>, c: char) -> bool {
    matches!(tt, Some(TokenTree::Punct(p)) if p.as_char() == c)
}

/// What an attribute removes from the report.
enum AttrEffect {
    /// Nothing: the attribute is ordinary code.
    Keep,
    /// Only the attribute itself (a doc comment).
    DropAttr,
    /// The attribute and the item it marks (`#[test]`, `#[cfg(test)]`).
    DropItem,
}

/// Classify the tokens inside an attribute's brackets. A cfg predicate is
/// judged by the crate's one `cfg(test)` rule, `cfg_test::cfg_is_test_only`.
/// Tokens that do not parse as an attribute meta (a macro attribute with
/// free-form arguments) are ordinary code, so they are kept.
fn attr_effect(inner: TokenStream) -> Result<AttrEffect, String> {
    let Ok(meta) = syn::parse2::<Meta>(inner) else {
        // A macro attribute with free-form arguments is ordinary code.
        return Ok(AttrEffect::Keep);
    };
    let cfg_test = crate::cfg_test::cfg_is_test_only(&meta)?;
    Ok(if meta.path().is_ident("doc") {
        AttrEffect::DropAttr
    } else if meta.path().is_ident("test") || cfg_test {
        AttrEffect::DropItem
    } else {
        AttrEffect::Keep
    })
}

/// Where lexing resumes when the tokens at `i` start a doc or test attribute
/// (the attribute, or the attribute and its item, are skipped).
fn skip_attribute(v: &[TokenTree], i: usize) -> Result<Option<usize>, String> {
    if !is_punct(v.get(i), '#') {
        return Ok(None);
    }
    let j = if is_punct(v.get(i + 1), '!') {
        i + 2
    } else {
        i + 1
    };
    let Some(TokenTree::Group(g)) = v.get(j) else {
        return Ok(None);
    };
    if g.delimiter() != Delimiter::Bracket {
        return Ok(None);
    }
    Ok(match attr_effect(g.stream())? {
        AttrEffect::Keep => None,
        AttrEffect::DropAttr => Some(j + 1),
        AttrEffect::DropItem => Some(skip_item(v, j + 1)),
    })
}

/// Emit the normalised tokens of `stream`, dropping doc attributes, `use`
/// items and items marked `#[test]` / `#[cfg(test)]`.
fn walk(stream: TokenStream, out: &mut Vec<Tok>) -> Result<(), String> {
    let v: Vec<TokenTree> = stream.into_iter().collect();
    let mut i = 0;
    while i < v.len() {
        if let Some(resume) = skip_attribute(&v, i)? {
            i = resume;
            continue;
        }
        if matches!(&v[i], TokenTree::Ident(id) if id == "use") {
            i = skip_use(&v, i);
            continue;
        }
        emit(&v[i], &v, i, out)?;
        i += 1;
    }
    Ok(())
}

/// Index just past the `;` ending the `use` item that starts at `from`.
fn skip_use(v: &[TokenTree], from: usize) -> usize {
    let mut m = from;
    while m < v.len() && !is_punct(v.get(m), ';') {
        m += 1;
    }
    m + 1
}

/// Index just past the item starting at `from`: through its brace body
/// or its terminating `;`, whichever comes first.
fn skip_item(v: &[TokenTree], from: usize) -> usize {
    let mut m = from;
    while m < v.len() {
        match &v[m] {
            TokenTree::Group(b) if b.delimiter() == Delimiter::Brace => return m + 1,
            TokenTree::Punct(p) if p.as_char() == ';' => return m + 1,
            _ => m += 1,
        }
    }
    m
}

fn emit(tt: &TokenTree, v: &[TokenTree], i: usize, out: &mut Vec<Tok>) -> Result<(), String> {
    match tt {
        TokenTree::Group(g) => {
            let (open, close) = match g.delimiter() {
                Delimiter::Parenthesis => ("(", ")"),
                Delimiter::Brace => ("{", "}"),
                Delimiter::Bracket => ("[", "]"),
                Delimiter::None => ("", ""),
            };
            out.push(tok(open, g.span_open().start().line, Kind::Other));
            walk(g.stream(), out)?;
            out.push(tok(close, g.span_close().start().line, Kind::Other));
        }
        TokenTree::Ident(id) => {
            let s = id.to_string();
            let norm = if KEYWORDS.contains(&s.as_str()) {
                s.as_str()
            } else {
                "ID"
            };
            out.push(tok(norm, id.span().start().line, Kind::Other));
        }
        TokenTree::Punct(p) => {
            let arrow = p.as_char() == '>' && i > 0 && is_punct(v.get(i - 1), '=');
            let kind = if arrow { Kind::Arrow } else { Kind::Other };
            out.push(tok(&p.as_char().to_string(), p.span().start().line, kind));
        }
        TokenTree::Literal(l) => {
            let s = l.to_string();
            let class = literal_class(&s);
            out.push(tok(class, l.span().start().line, Kind::Literal));
        }
    }
    Ok(())
}

/// The token class of a rendered literal: text (string, raw, byte and C
/// strings), character (char and byte char), or number.
fn literal_class(s: &str) -> &'static str {
    let body = s.trim_start_matches(['b', 'c', 'r']);
    if body.starts_with('"') || body.starts_with('#') {
        "LS"
    } else if body.starts_with('\'') {
        "LC"
    } else {
        "LN"
    }
}

fn lex(path: &str, text: &str) -> Result<Vec<Tok>, String> {
    let stream: TokenStream = text.parse().map_err(|e| format!("{path}: {e}"))?;
    let mut out = Vec::new();
    walk(stream, &mut out).map_err(|e| format!("{path}: {e}"))?;
    Ok(out)
}

fn in_scope(path: &str) -> bool {
    let test_path = path.contains("/tests/")
        || path.contains("/benches/")
        || path.contains("/examples/")
        || path.ends_with("_test.rs")
        || path.ends_with("_tests.rs")
        || path.ends_with("/tests.rs");
    !test_path
        && !EXCLUDED_PREFIXES.iter().any(|p| path.starts_with(p))
        && !GENERATED.iter().any(|g| path.ends_with(g))
}

/// One place a clone window occurs: file index and starting token.
type Loc = (usize, usize);

/// Clone groups of one tree: window hash → the (verified-equal, mutually
/// non-overlapping) places it occurs at, two or more.
fn groups(files: &[Lexed]) -> BTreeMap<u64, Vec<Loc>> {
    let mut by_hash: HashMap<u64, Vec<Loc>> = HashMap::new();
    let base: u64 = 1_000_003;
    let pow = (1..WINDOW).fold(1u64, |p, _| p.wrapping_mul(base));
    for (fi, file) in files.iter().enumerate() {
        let toks = &file.toks;
        if toks.len() < WINDOW {
            continue;
        }
        let mut h = toks[..WINDOW]
            .iter()
            .fold(0u64, |h, t| h.wrapping_mul(base).wrapping_add(t.hash));
        by_hash.entry(h).or_default().push((fi, 0));
        for i in WINDOW..toks.len() {
            h = h
                .wrapping_sub(toks[i - WINDOW].hash.wrapping_mul(pow))
                .wrapping_mul(base)
                .wrapping_add(toks[i].hash);
            by_hash.entry(h).or_default().push((fi, i - WINDOW + 1));
        }
    }
    let same = |a: Loc, b: Loc| {
        (0..WINDOW).all(|j| files[a.0].toks[a.1 + j].hash == files[b.0].toks[b.1 + j].hash)
    };
    let dense = |l: Loc| {
        let w = &files[l.0].toks[l.1..l.1 + WINDOW];
        let share = |k: Kind| w.iter().filter(|t| t.kind == k).count() as f64 / WINDOW as f64;
        share(Kind::Literal) > MAX_LITERAL_SHARE || share(Kind::Arrow) > MAX_ARROW_SHARE
    };
    let mut out = BTreeMap::new();
    for (hash, locs) in by_hash {
        if locs.len() < 2 || dense(locs[0]) {
            continue;
        }
        let mut kept: Vec<Loc> = Vec::new();
        for l in locs.iter().copied().filter(|l| same(locs[0], *l)) {
            let overlaps = kept
                .iter()
                .any(|k| k.0 == l.0 && k.1.abs_diff(l.1) < WINDOW);
            if !overlaps {
                kept.push(l);
            }
        }
        if kept.len() >= 2 {
            kept.sort_unstable();
            out.insert(hash, kept);
        }
    }
    out
}

/// One lexed source file: the path and its normalised tokens, one fact.
struct Lexed {
    path: String,
    toks: Vec<Tok>,
}

/// One place of a clone run: where its latest window starts (`loc`, which
/// the next window is compared with) and the printable span so far.
struct Place {
    loc: Loc,
    path: String,
    first: usize,
    last: usize,
}

/// A run of adjacent clone windows, one `Place` per copy.
struct Run {
    places: Vec<Place>,
}

impl Run {
    /// Whether `next` is the window one token after this run's latest, in
    /// the same places.
    fn continues(&self, next: &[Loc]) -> bool {
        let first = &self.places[0].loc;
        first.0 == next[0].0 && next[0].1 <= first.1 + 1 && self.places.len() == next.len()
    }
}

/// The clone groups of `head_groups` the merge base did not have, merged
/// into runs. `changed` limits reporting to groups touching a changed file.
fn new_runs(
    base: &HashSet<u64>,
    head_groups: &BTreeMap<u64, Vec<Loc>>,
    files: &[Lexed],
    changed: &HashSet<String>,
) -> Vec<Run> {
    let mut fresh: Vec<&Vec<Loc>> = head_groups
        .iter()
        .filter(|(h, locs)| {
            !base.contains(h) && locs.iter().any(|(f, _)| changed.contains(&files[*f].path))
        })
        .map(|(_, l)| l)
        .collect();
    fresh.sort();
    let place_of = |(f, s): Loc| Place {
        loc: (f, s),
        path: files[f].path.clone(),
        first: files[f].toks[s].line,
        last: files[f].toks[s + WINDOW - 1].line,
    };
    let mut runs: Vec<Run> = Vec::new();
    for locs in fresh {
        match runs.last_mut() {
            Some(run) if run.continues(locs) => {
                for (place, loc) in run.places.iter_mut().zip(locs.iter().copied()) {
                    let next = place_of(loc);
                    place.loc = next.loc;
                    place.last = place.last.max(next.last);
                }
            }
            _ => runs.push(Run {
                places: locs.iter().copied().map(place_of).collect(),
            }),
        }
    }
    runs
}

fn render(runs: &[Run]) -> String {
    let mut out = String::new();
    for run in runs.iter().take(MAX_REPORTED) {
        let spans: Vec<String> = run
            .places
            .iter()
            .map(|s| format!("{}:{}-{}", s.path, s.first, s.last))
            .collect();
        out.push_str(&format!("- {}\n", spans.join(" == ")));
    }
    if runs.len() > MAX_REPORTED {
        out.push_str(&format!("- ... and {} more\n", runs.len() - MAX_REPORTED));
    }
    out
}

fn lexed(sources: &[Source]) -> Result<Vec<Lexed>, String> {
    sources
        .iter()
        .filter(|s| in_scope(&s.path))
        .map(|s| {
            Ok(Lexed {
                path: s.path.clone(),
                toks: lex(&s.path, &s.text)?,
            })
        })
        .collect()
}

/// The clone-group hashes of the tree at `rev`. The lexed files are dropped
/// on return, so the base token table is not live while the head is lexed.
fn clone_hashes_at(root: &Path, rev: &str) -> Result<HashSet<u64>, String> {
    let files = lexed(&sources_at(root, rev)?)?;
    Ok(groups(&files).into_keys().collect())
}

fn report(root: &Path, base_ref: &str) -> Result<String, String> {
    let merge_base = merge_base(root, base_ref)?;
    let base = clone_hashes_at(root, &merge_base)?;
    let head_files = lexed(&tracked_sources(root)?)?;
    let head = groups(&head_files);
    let changed: HashSet<String> = git_paths(
        root,
        &["diff", "--name-only", "-z", &merge_base, "--", "*.rs"],
    )?
    .into_iter()
    .collect();
    let runs = new_runs(&base, &head, &head_files, &changed);
    if runs.is_empty() {
        return Ok(format!(
            "dup: no new clone of {WINDOW} or more tokens against {base_ref}\n"
        ));
    }
    Ok(format!(
        "dup: {} new clone run(s) of {WINDOW} or more tokens against {base_ref} (advisory, ADR-0965)\n{}",
        runs.len(),
        render(&runs)
    ))
}

/// Append `text` to the CI job summary file at `path`.
fn append_summary(path: &Path, text: &str) -> std::io::Result<()> {
    let mut f = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)?;
    f.write_all(format!("### Duplicate code\n\n{text}\n").as_bytes())
}

pub(crate) fn run(args: &[String]) -> ExitCode {
    let base_ref = match parse_ratchet_args(args, HELP, false) {
        Ok(RatchetArgs { base_ref, .. }) => base_ref,
        Err(exit) => return exit,
    };
    match report(&crate::workspace_root(), base_ref) {
        Ok(text) => {
            print!("{text}");
            // The report is advisory: a job summary that cannot be written
            // is a warning, never a failed job.
            if let Some(path) = std::env::var_os("GITHUB_STEP_SUMMARY") {
                if let Err(e) = append_summary(Path::new(&path), &text) {
                    eprintln!("warning: job summary {}: {e}", Path::new(&path).display());
                }
            }
            Outcome::Clean.exit_code()
        }
        Err(e) => {
            eprintln!("error: {e}");
            Outcome::Error.exit_code()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body long enough for several windows and free of literals.
    fn body(seed: &str) -> String {
        let mut s = format!("fn {seed}(a: u32, b: u32) -> u32 {{\n let mut acc = a;\n");
        for i in 0..40 {
            // Each line has a different token length, so no line repeats inside one body.
            let extra = " + acc".repeat(i);
            s.push_str(&format!(
                " if acc > b {{ acc = acc.wrapping_add(b){extra}; }}\n"
            ));
        }
        s.push_str(" acc\n}\n");
        s
    }

    fn lexed_all(srcs: &[(&str, String)]) -> Vec<Lexed> {
        let sources: Vec<Source> = srcs
            .iter()
            .map(|(p, t)| Source {
                path: p.to_string(),
                text: t.clone(),
            })
            .collect();
        lexed(&sources).unwrap()
    }

    #[test]
    fn identical_bodies_with_other_names_are_one_group() {
        let files = lexed_all(&[("a.rs", body("one")), ("b.rs", body("two"))]);
        let g = groups(&files);
        assert!(!g.is_empty());
        assert!(g.values().all(|l| l.len() == 2));
    }

    #[test]
    fn docs_use_items_and_test_gated_items_are_not_tokens() {
        let noisy = "use a::b;\n/// doc\n#[cfg(test)]\nmod t { fn x() { let y = 1; } }\n#[cfg(all(test, unix))]\nfn u() {}\n#[test]\nfn t() {}\nfn f() {}\n";
        let plain = "fn f() {}\n";
        assert_eq!(
            lex("n", noisy).unwrap().len(),
            lex("p", plain).unwrap().len()
        );
    }

    #[test]
    fn a_literal_dense_or_arm_dense_window_is_not_a_clone() {
        let mut table = String::from("fn t() -> u32 { match 1 {\n");
        for i in 0..80 {
            table.push_str(&format!(" {i} => {i},\n"));
        }
        table.push_str(" _ => 0 } }\n");
        let files = lexed_all(&[("a.rs", table.clone()), ("b.rs", table)]);
        assert!(groups(&files).is_empty());
    }

    #[test]
    fn canary_only_a_clone_the_change_added_is_reported() {
        let base_files = lexed_all(&[("a.rs", body("one"))]);
        let base: HashSet<u64> = groups(&base_files).into_keys().collect();
        assert!(base.is_empty());

        let head_files = lexed_all(&[("a.rs", body("one")), ("b.rs", body("two"))]);
        let head = groups(&head_files);
        let changed: HashSet<String> = ["b.rs".to_string()].into();
        let runs = new_runs(&base, &head, &head_files, &changed);
        assert_eq!(runs.len(), 1, "adjacent windows merge into one run");
        let text = render(&runs);
        assert!(text.contains("a.rs:") && text.contains("b.rs:"), "{text}");

        // The same clone already at the base is not new.
        let known: HashSet<u64> = head.keys().copied().collect();
        assert!(new_runs(&known, &head, &head_files, &changed).is_empty());
        // And a clone no changed file touches is not reported.
        assert!(new_runs(&base, &head, &head_files, &HashSet::new()).is_empty());
    }

    #[test]
    fn literal_classes_cover_byte_c_and_raw_forms() {
        for (lit, class) in [
            ("\"a\"", "LS"),
            ("b\"a\"", "LS"),
            ("c\"a\"", "LS"),
            ("r#\"a\"#", "LS"),
            ("br#\"a\"#", "LS"),
            ("'a'", "LC"),
            ("b'a'", "LC"),
            ("42u8", "LN"),
            ("1.5", "LN"),
        ] {
            assert_eq!(literal_class(lit), class, "{lit}");
        }
    }

    #[test]
    fn tests_generated_tables_and_vortex_are_out_of_scope() {
        for p in [
            "a/tests/x.rs",
            "a/src/x_tests.rs",
            "a/src/tests.rs",
            "testing/relate-vortex-lab/src/a.rs",
            "relate/relate-parser/src/unicode_identifier/tables.rs",
        ] {
            assert!(!in_scope(p), "{p}");
        }
        assert!(in_scope("relate/relate-core/src/lib.rs"));
    }
}
