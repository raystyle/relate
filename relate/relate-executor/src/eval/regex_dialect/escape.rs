//! One backslash escape in Java's reading: what it stands for, how many
//! bytes it covers, and which [`Engine`] it needs — or the typed
//! rejection where Java refuses it. The walk hands every escape here, so
//! the escape table is one match.

use std::borrow::Cow;

use super::class::{starts_range, ClassAtom};
use super::flags::Flags;
use super::group::group_name_end;
use super::literal::{escaped_char, fold_spelling, push_hex, quote_span, SpanContext};
use super::property;
use super::sets::{
    class_escape, negate, ClassEscape, END_BEFORE_TERMINATOR, GRAPHEME, LINEBREAK,
    RANGE_SLOT_VT_BODY,
};
use super::{Engine, JavaRefusal};

/// How an escape is emitted into the rewritten pattern.
pub(super) enum Replacement {
    /// Leave the escape verbatim as written.
    Verbatim,
    /// Replace the escape with a fixed engine spelling.
    Spelled(Cow<'static, str>),
    /// Replace with Java's ASCII word boundary (`\b` / `\B`), resolved
    /// once the walk knows the final engine.
    AsciiBoundary { negated: bool },
}

/// What one escape reads as.
pub(super) struct Escape {
    /// The bytes the escape covers after its backslash.
    pub(super) len: usize,
    /// How the escape is emitted.
    pub(super) replacement: Replacement,
    /// The engine this escape requires (`Engine::Backtrack` is sticky).
    pub(super) engine: Engine,
    /// How the escape behaves as a character-class atom.
    pub(super) class_atom: ClassAtom,
}

impl Escape {
    fn verbatim(len: usize) -> Escape {
        Escape {
            len,
            replacement: Replacement::Verbatim,
            engine: Engine::Automata,
            class_atom: ClassAtom::Member,
        }
    }

    fn spelled(len: usize, spelling: impl Into<Cow<'static, str>>) -> Escape {
        Escape {
            replacement: Replacement::Spelled(spelling.into()),
            ..Escape::verbatim(len)
        }
    }

    fn backtracking(mut self) -> Escape {
        self.engine = Engine::Backtrack;
        self
    }

    fn set(mut self) -> Escape {
        self.class_atom = ClassAtom::Set;
        self
    }
}

/// Where an escape sits, beyond its text: the class context, the flags
/// in force, and whether the escape ends a class range (`[\x01-\v]`).
#[derive(Clone, Copy)]
pub(super) struct Position {
    pub(super) context: SpanContext,
    pub(super) flags: Flags,
    pub(super) ends_range: bool,
}

impl Position {
    fn in_class(self) -> bool {
        self.context == SpanContext::InClass
    }

    /// A set spelled so the engine's own case-insensitivity cannot
    /// widen it: Java folds case for literal characters only, never
    /// for a class escape or property, so outside a class, where the
    /// engine folds (`(?iu)`), the set takes a case-sensitive group.
    /// Inside a class no group can be spelled, and the engine's fold
    /// stays — the two non-ASCII characters that fold into ASCII
    /// letters (the long s and the Kelvin sign) are the gap.
    fn exact(self, set: impl Into<Cow<'static, str>>) -> Cow<'static, str> {
        let set = set.into();
        if self.context == SpanContext::TopLevel && self.flags.engine_case() {
            Cow::Owned(format!("(?-i:{set})"))
        } else {
            set
        }
    }
}

/// Escapes legal at top level that Java refuses inside a character class.
fn top_level_only(letter: char) -> bool {
    matches!(
        letter,
        'R' | '1'..='9' | 'k' | 'b' | 'B' | 'A' | 'z' | 'Z' | 'G' | 'X'
    )
}

/// The escape at the start of `after` (the text just past its
/// backslash), read at `at`.
pub(super) fn read(after: &str, at: Position) -> Result<Escape, JavaRefusal> {
    let Some(letter) = after.chars().next() else {
        // A trailing lone backslash is left to the engines' rejection.
        return Ok(Escape::verbatim(0));
    };
    if at.in_class() && top_level_only(letter) {
        return Err(JavaRefusal::InClass(letter));
    }
    match letter {
        'Q' => quote(&after[1..], at.flags),
        'R' => Ok(Escape::spelled(1, LINEBREAK)),
        '1'..='9' => Ok(backreference(after, digit_backreference_len(after), at)),
        'k' => Ok(backreference(
            after,
            named_backreference_len(&after[1..]),
            at,
        )),
        'b' | 'B' => {
            if at.flags.unicode_class {
                Ok(Escape::verbatim(1))
            } else {
                Ok(Escape {
                    replacement: Replacement::AsciiBoundary {
                        negated: letter == 'B',
                    },
                    ..Escape::verbatim(1)
                })
            }
        }
        'A' | 'z' => Ok(Escape::verbatim(1)),
        'Z' => Ok(Escape::spelled(1, END_BEFORE_TERMINATOR).backtracking()),
        'G' => Ok(Escape::verbatim(1).backtracking()),
        'X' => Ok(Escape::spelled(1, GRAPHEME).backtracking()),
        // In a range's end position Java reads `\v` as the one
        // character VT, as it did before `\v` became a set.
        'v' if at.in_class() && (at.ends_range || starts_range(&after[1..], at.flags)?) => {
            Ok(Escape::spelled(1, RANGE_SLOT_VT_BODY))
        }
        'p' | 'P' => property_escape(after, letter == 'P', at),
        _ => match class_escape(letter, at.flags.unicode_class) {
            Some(ClassEscape::Engine) => Ok(Escape::verbatim(1).set()),
            Some(ClassEscape::Set {
                spelling,
                fold_exact,
            }) => {
                let spelling = if fold_exact {
                    at.exact(spelling)
                } else {
                    Cow::Borrowed(spelling)
                };
                Ok(Escape::spelled(1, spelling).set())
            }
            None => character(after, letter, at),
        },
    }
}

/// A top-level `\Q…\E` span as escaped literals. A span whose first
/// character is a digit takes a non-capturing group: a bare leading
/// digit would merge with a preceding backreference (`(a)\1\Q1x\E`
/// would read as the two-digit `\11`), and the wrapper breaks the
/// merge without changing the span's literal meaning.
fn quote(rest: &str, flags: Flags) -> Result<Escape, JavaRefusal> {
    let (span, used) = quote_span(rest, flags)?;
    let merges = span.starts_with(|c: char| c.is_ascii_digit());
    Ok(Escape::spelled(
        1 + used,
        if merges { format!("(?:{span})") } else { span },
    ))
}

/// Byte length of a digit backreference (`\1`, `\12`, …) in `after`.
fn digit_backreference_len(after: &str) -> usize {
    after
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(after.len())
}

/// Byte length of a named backreference (`\k<name>`) after its backslash,
/// given the text following `k`.
fn named_backreference_len(rest: &str) -> usize {
    rest.strip_prefix('<')
        .and_then(|name| group_name_end(name, b'>'))
        .map_or(1, |end| "k<".len() + end + 1)
}

/// A digit or named backreference of `len` bytes in `after`, which routes
/// the pattern to the backtracking engine. Under Java's ASCII
/// case-insensitivity the reference compares case-insensitively while the
/// engine's own flag is off, so it takes a case-insensitive group of its
/// own.
fn backreference(after: &str, len: usize, at: Position) -> Escape {
    let escape = if at.flags.ascii_case() {
        Escape::spelled(len, format!(r"(?i:\{})", &after[..len]))
    } else {
        Escape::verbatim(len)
    };
    escape.backtracking()
}

/// `\p{name}`, `\pL` or their `\P` complements, resolved in Java's
/// order.
fn property_escape(after: &str, negated: bool, at: Position) -> Result<Escape, JavaRefusal> {
    let body = &after[1..];
    let (name, used) = match body.strip_prefix('{') {
        Some(braced) => {
            let end = braced.find('}').ok_or(JavaRefusal::Property)?;
            (&braced[..end], end + 2)
        }
        None => {
            let letter = body.chars().next().ok_or(JavaRefusal::Property)?;
            (&body[..letter.len_utf8()], letter.len_utf8())
        }
    };
    let set = property::resolve(name, at.flags).ok_or(JavaRefusal::Property)?;
    let set = if negated {
        Cow::Owned(negate(&set))
    } else {
        set
    };
    Ok(Escape::spelled(1 + used, at.exact(set)).set())
}

/// An escape naming one character. Java's `\0` octal, `\c` control and
/// `\e` escape are spelled as the character's hex escape (the engines
/// read them differently or not at all); any other single-character
/// escape is copied as written unless Java's ASCII case-insensitivity
/// needs the letter it names in both cases. An escape that names no
/// single character (an engine-only or unknown one) is copied, for the
/// engines to read or reject as before.
fn character(after: &str, letter: char, at: Position) -> Result<Escape, JavaRefusal> {
    let Some(decoded) = escaped_char(after)? else {
        return Ok(Escape::verbatim(letter.len_utf8()));
    };
    if at.flags.ascii_case() {
        if let Some(spelled) = fold_spelling(decoded.c, at.context) {
            return Ok(Escape::spelled(decoded.used, spelled));
        }
    }
    if decoded.engine_agrees {
        return Ok(Escape::verbatim(decoded.used));
    }
    let mut spelled = String::new();
    push_hex(&mut spelled, decoded.c);
    Ok(Escape::spelled(decoded.used, spelled))
}
