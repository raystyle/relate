//! Java `Matcher.appendReplacement`'s replacement grammar — the syntax
//! `string.regexReplace` follows — as one module, stated once
//! here: a backslash escapes the next character (so `\$` is a literal
//! dollar), and an unescaped `$` starts a group reference, `$1` or
//! `${name}`; anything else after the `$` is an illegal group reference,
//! and an unterminated `${name}` is the missing-`}` rejection, fired at
//! exhaustion. A group number past the pattern's group count, and a name
//! the pattern never declared, are rejections; a group that exists — by
//! number or by name — but did not participate in the match expands to
//! the empty string, the one deviation from Java (which appends literal
//! `null` there; the reference engine answers `"bc"` for
//! `string.regexReplace('abc', '(a)|(x)', '$2')`, REL8-1061). The
//! engines' own replacement syntax differs — there `\$` has no meaning
//! and only `$$` is a literal dollar — so the expansion lives here, not
//! in the engines.
//!
//! Both engines serve the grammar through the seam's one match type
//! (ADR-0763): [`Match`] carries the engines' captures and the program
//! whose group table validates references, so the grammar reads one
//! concept and never an engine.

use crate::eval::regex_engine::{EngineCaptures, Program};
use crate::overlay::ExecGraph;

use relate_core::{Error, Result};

/// One match of one compiled program (ADR-0763): the engines' captures
/// behind the seam's one type, with the program whose group table
/// validates references — the replacement grammar's one concept. Every
/// fact it answers is delegated: the unions own their single match
/// each ([`EngineCaptures`] the captures, [`Program`] the table), so
/// this module never names an engine.
struct Match<'p, 't> {
    program: &'p Program,
    captures: EngineCaptures<'t>,
}

impl<'p, 't> Match<'p, 't> {
    /// The whole match's byte span — the emission cursor advances on
    /// it.
    fn whole(&self) -> (usize, usize) {
        self.captures.whole_span()
    }

    /// One `$`-reference resolved, the group-table protocol stated
    /// once: a declared name or an in-range number yields its group's
    /// text — the empty string when the group did not participate, the
    /// module doc's deviation — and anything else is the rejection.
    fn reference(&self, group: &GroupRef) -> Result<&'t str> {
        match group {
            GroupRef::Named(name) => {
                if self.program.declares(name) {
                    Ok(group_text(self.captures.named(name)))
                } else {
                    Err(Error::invalid_argument_value(format!(
                        "no group with name {name}"
                    )))
                }
            }
            GroupRef::Numbered(index) => {
                if *index < self.program.group_count() {
                    Ok(group_text(self.captures.group(*index)))
                } else {
                    Err(Error::invalid_argument_value(format!("no group {index}")))
                }
            }
        }
    }
}

/// The participation policy, stated once for both reference forms: a
/// group that participated contributes its text, one that did not
/// expands to the empty string (the module doc's deviation).
fn group_text(text: Option<&str>) -> &str {
    text.unwrap_or("")
}

/// Applies `replacement` to every match of `pattern` in `input`, in
/// match order — the module's one entry, which `bi_string_regexreplace`
/// calls after charging its allocation bound. Cancellation is polled
/// directly per match — not the sampled tick the sibling string walks
/// use per examined position — because one backtracking match attempt
/// can cost tens of milliseconds (ADR-0763's budget bounds an attempt,
/// not the whole call), which the sampling window would amortize into
/// a late observation.
pub(super) fn replace_all_java(
    graph: &ExecGraph,
    pattern: &Program,
    input: &str,
    replacement: &str,
) -> Result<String> {
    let mut out = String::with_capacity(input.len());
    let mut last = 0;
    // ADR-0463: the output is a retaining container — one logical
    // allocation that grows per match — so the canonical running-total
    // guard owns the cap check. The call's pre-bound covers the
    // amplification a match-contained capture can produce, but a
    // lookaround capture can hold text its match does not span
    // (ADR-0763), and `$1` can amplify past it; the retained charge
    // refuses mid-call.
    let mut retained = graph.retain_bytes(0)?;
    for captures in pattern.captures(input) {
        // The direct poll per match — the module doc above states why
        // this loop's iterations are long-loop work, not tick samples.
        graph.check_cancelled()?;
        let matched = Match {
            program: pattern,
            captures: captures?,
        };
        let (start, end) = matched.whole();
        let before = out.len();
        out.push_str(&input[last..start]);
        expand_java_replacement(replacement, &matched, &mut out)?;
        retained.add_bytes(graph, (out.len() - before) as u64)?;
        last = end;
    }
    out.push_str(&input[last..]);
    Ok(out)
}

/// One scanned `$`-reference: the digits of `$1` or the name inside
/// `${name}`.
enum GroupRef {
    Numbered(usize),
    Named(String),
}

/// Scan one group reference at the cursor (the `$` already consumed).
fn scan_group_reference(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<GroupRef> {
    match chars.peek().copied() {
        Some('{') => {
            chars.next();
            let mut name = String::new();
            loop {
                match chars.next() {
                    Some('}') => return Ok(GroupRef::Named(name)),
                    Some(ch) => name.push(ch),
                    None => {
                        return Err(Error::invalid_argument_value(
                            "named capturing group is missing trailing '}'",
                        ))
                    }
                }
            }
        }
        Some(next) if next.is_ascii_digit() => {
            let digits: String =
                std::iter::from_fn(|| chars.next_if(|c| c.is_ascii_digit())).collect();
            let index: usize = digits.parse().map_err(|_| {
                Error::invalid_argument_value(format!("capturing group too large: {digits}"))
            })?;
            Ok(GroupRef::Numbered(index))
        }
        _ => Err(Error::invalid_argument_value("illegal group reference")),
    }
}

/// Expand `replacement` against one match, appending to `out` — the
/// loop the module doc's grammar describes: escape, literal, or
/// `$`-reference.
fn expand_java_replacement(
    replacement: &str,
    matched: &Match<'_, '_>,
    out: &mut String,
) -> Result<()> {
    let mut chars = replacement.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.next() {
                Some(escaped) => out.push(escaped),
                None => {
                    return Err(Error::invalid_argument_value(
                        "character to be escaped is missing",
                    ))
                }
            },
            '$' => {
                let group = scan_group_reference(&mut chars)?;
                out.push_str(matched.reference(&group)?);
            }
            literal => out.push(literal),
        }
    }
    Ok(())
}
