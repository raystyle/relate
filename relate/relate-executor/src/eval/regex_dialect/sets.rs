//! The engine spellings of Java's fixed constructs: the class escapes
//! in both modes, the whitespace escapes, the line terminators, the
//! boundaries and the grapheme cluster. Each set is spelled as a
//! character class, so it reads the same inside a class as outside one,
//! and without literal whitespace.

use super::Engine;

/// Java's ASCII word characters (`\w` without `(?U)`, and the word
/// boundary's character set).
macro_rules! word_ascii_chars {
    () => {
        "0-9A-Za-z_"
    };
}

macro_rules! word_ascii {
    () => {
        concat!("[", word_ascii_chars!(), "]")
    };
}

/// Java's ASCII word-character class (`\w` without `(?U)`).
const WORD_ASCII: &str = word_ascii!();

/// Defines a character set once as `(char, regex_spelling)` pairs, emitting
/// both the `pub(super) const` slice for scanning and a macro expanding to
/// the concatenated regex class body so the two representations cannot drift.
macro_rules! define_char_set {
    (
        $(#[$meta:meta])*
        const $name:ident, macro $body:ident = [ $( ($ch:literal, $re:literal) ),+ $(,)? ];
    ) => {
        $(#[$meta])*
        pub(super) const $name: &[char] = &[ $($ch),+ ];

        macro_rules! $body {
            () => {
                concat!($($re),+)
            };
        }
    };
}

define_char_set! {
    /// Java's ASCII whitespace characters (`\s` without `(?U)` and `(?x)`
    /// free-spacing).
    const JAVA_ASCII_SPACE, macro ascii_space_chars = [
        (' ', r"\x20"),
        ('\t', r"\t"),
        ('\n', r"\n"),
        ('\x0B', r"\x0B"),
        ('\x0C', r"\f"),
        ('\r', r"\r"),
    ];
}

/// Regex class body of Java's horizontal whitespace (`\h` / `\H`).
macro_rules! horizontal_whitespace_chars {
    () => {
        r"\t\x20\xA0\x{1680}\x{180E}\x{2000}-\x{200A}\x{202F}\x{205F}\x{3000}"
    };
}

/// Defines Java's five line terminators once: `\n` plus the four non-LF
/// terminators, emitting `JAVA_LINE_TERMINATORS`, `non_lf_line_terminators!`,
/// and `line_terminators!` from one list so none of the three can drift.
macro_rules! define_line_terminators {
    (
        lf = ($lf_ch:literal, $lf_re:literal),
        rest = [ $( ($ch:literal, $re:literal) ),+ $(,)? ] $(,)?
    ) => {
        /// Java's five line terminators (used by `.`, `\Z`, and `(?x)` `#`
        /// comments).
        pub(super) const JAVA_LINE_TERMINATORS: &[char] = &[ $lf_ch, $($ch),+ ];

        /// Regex class body of Java's non-LF line terminators (the four entries
        /// of [`JAVA_LINE_TERMINATORS`] other than `\n`).
        macro_rules! non_lf_line_terminators {
            () => {
                concat!($($re),+)
            };
        }

        /// Regex class body of Java's five line terminators (same set as
        /// [`JAVA_LINE_TERMINATORS`]).
        macro_rules! line_terminators {
            () => {
                concat!($lf_re, $($re),+)
            };
        }
    };
}

define_line_terminators! {
    lf = ('\n', r"\n"),
    rest = [
        ('\r', r"\r"),
        ('\u{85}', r"\x{85}"),
        ('\u{2028}', r"\x{2028}"),
        ('\u{2029}', r"\x{2029}"),
    ],
}

/// The byte length of a `(?x)` comment at the start of `rest`: from
/// the `#` through the next line terminator, or the pattern's end.
fn comment_len(rest: &str) -> usize {
    rest.char_indices()
        .find(|(_, c)| JAVA_LINE_TERMINATORS.contains(c))
        .map_or(rest.len(), |(at, c)| at + c.len_utf8())
}

/// The byte length of any leading `(?x)` free-spacing whitespace and
/// `#…` comments at the start of `rest` (0 when none leads).
pub(super) fn free_spacing_prefix(rest: &str) -> usize {
    let mut skipped = 0;
    while let Some(c) = rest[skipped..].chars().next() {
        if JAVA_ASCII_SPACE.contains(&c) {
            skipped += c.len_utf8();
        } else if c == '#' {
            skipped += comment_len(&rest[skipped..]);
        } else {
            break;
        }
    }
    skipped
}

/// Regex class body of Java's vertical whitespace (`\v`, `\V`, and
/// `\R`'s single-character arm).
macro_rules! vertical_whitespace {
    () => {
        concat!(r"\n\x0B\f", non_lf_line_terminators!())
    };
}

/// How one class escape (`\w`, `\d`, `\s`, `\h`, `\v` and their
/// uppercase complements) translates for the current mode.
pub(super) enum ClassEscape {
    /// Under `(?U)` the engine's own escape already matches Java's
    /// Unicode set, so the escape passes through verbatim.
    Engine,
    /// A fixed character-class spelling; `fold_exact` is true when
    /// `(?iu)` case-folding outside a class must be suppressed so
    /// non-ASCII letters cannot fold into an ASCII letter class.
    Set {
        spelling: &'static str,
        fold_exact: bool,
    },
}

struct ClassEscapeEntry {
    letter: char,
    spelling: &'static str,
    unicode_engine: bool,
    fold_exact: bool,
}

/// Java's class escapes in one table: `\w`, `\d`, `\s` and their
/// complements take their ASCII spellings by default and pass through
/// to the engines' own Unicode sets under `(?U)`; `\h`, `\H`, `\v` and
/// `\V` always take Java's fixed whitespace sets (neither engine reads
/// them as Java does — one lacks them, the other reads `\h` as hex).
const CLASS_ESCAPES: [ClassEscapeEntry; 10] = [
    ClassEscapeEntry {
        letter: 'w',
        spelling: WORD_ASCII,
        unicode_engine: true,
        fold_exact: true,
    },
    ClassEscapeEntry {
        letter: 'W',
        spelling: concat!("[^", word_ascii_chars!(), "]"),
        unicode_engine: true,
        fold_exact: true,
    },
    ClassEscapeEntry {
        letter: 'd',
        spelling: "[0-9]",
        unicode_engine: true,
        fold_exact: false,
    },
    ClassEscapeEntry {
        letter: 'D',
        spelling: "[^0-9]",
        unicode_engine: true,
        fold_exact: false,
    },
    ClassEscapeEntry {
        letter: 's',
        spelling: concat!("[", ascii_space_chars!(), "]"),
        unicode_engine: true,
        fold_exact: false,
    },
    ClassEscapeEntry {
        letter: 'S',
        spelling: concat!("[^", ascii_space_chars!(), "]"),
        unicode_engine: true,
        fold_exact: false,
    },
    ClassEscapeEntry {
        letter: 'h',
        spelling: concat!("[", horizontal_whitespace_chars!(), "]"),
        unicode_engine: false,
        fold_exact: false,
    },
    ClassEscapeEntry {
        letter: 'H',
        spelling: concat!("[^", horizontal_whitespace_chars!(), "]"),
        unicode_engine: false,
        fold_exact: false,
    },
    ClassEscapeEntry {
        letter: 'v',
        spelling: concat!("[", vertical_whitespace!(), "]"),
        unicode_engine: false,
        fold_exact: false,
    },
    ClassEscapeEntry {
        letter: 'V',
        spelling: concat!("[^", vertical_whitespace!(), "]"),
        unicode_engine: false,
        fold_exact: false,
    },
];

/// The set `\<escaped>` stands for in Java under `unicode_class`, or
/// `None` when the escape is not a class escape.
pub(super) fn class_escape(escaped: char, unicode_class: bool) -> Option<ClassEscape> {
    let entry = CLASS_ESCAPES.iter().find(|entry| entry.letter == escaped)?;
    Some(if unicode_class && entry.unicode_engine {
        ClassEscape::Engine
    } else {
        ClassEscape::Set {
            spelling: entry.spelling,
            fold_exact: entry.fold_exact,
        }
    })
}

/// Java's `\R`: any Unicode linebreak, the `\r\n` pair one arm before
/// the singles so preference order consumes the pair whole — Java's
/// own spelling of the construct, which is why `\R\R` still matches
/// `"\r\n"` (the first `\R` takes just the `\r`, the second the `\n`).
pub(super) const LINEBREAK: &str = concat!(r"(?:\r\n|[", vertical_whitespace!(), "])");

/// Java's `.` outside dot-all mode: any character but its line
/// terminators — `\n`, `\r`, NEL and the two Unicode separators —
/// where the engines' bare dot excludes only `\n`.
pub(super) const JAVA_DOT: &str = concat!("[^", line_terminators!(), "]");

/// Java's `\Z`: the end of input, or the position before a final line
/// terminator — a `\r\n` pair, or one of the five singles, never the
/// gap inside a pair. The engines' `\Z` is absent or ignores any
/// number of trailing newlines, so it is spelled as lookahead.
pub(super) const END_BEFORE_TERMINATOR: &str = concat!(
    r"(?:\z|(?=\r\n\z)|(?<!\r)(?=\n\z)|(?=[",
    non_lf_line_terminators!(),
    r"]\z))",
);

/// Java's `\X`: one extended grapheme cluster, matched atomically —
/// the Unicode text-segmentation rules as property arms: a `\r\n`
/// pair, a lone control, or prepends, a core (a Hangul syllable, a
/// regional-indicator pair, an emoji ZWJ sequence, any other
/// character) and its extenders.
pub(super) const GRAPHEME: &str = concat!(
    r"(?>\r\n|[\p{gcb=CN}\r\n]|\p{gcb=PP}*(?:",
    r"\p{gcb=L}*(?:\p{gcb=V}+|\p{gcb=LV}\p{gcb=V}*|\p{gcb=LVT})\p{gcb=T}*",
    r"|\p{gcb=L}+|\p{gcb=T}+|\p{gcb=RI}\p{gcb=RI}",
    r"|\p{Extended_Pictographic}(?:\p{gcb=Extend}*\p{gcb=ZWJ}\p{Extended_Pictographic})*",
    r"|[^\p{gcb=CN}\r\n])[\p{gcb=Extend}\p{gcb=ZWJ}\p{gcb=SM}]*)",
);

/// Lookaround spelling of Java's ASCII word boundary on the backtracking
/// engine: `$after_word` checks what follows an ASCII word character and
/// `$after_non_word` checks what follows a non-word character.
macro_rules! backtrack_boundary {
    ($after_word:literal, $after_non_word:literal) => {
        concat!(
            "(?-i:(?<=",
            word_ascii!(),
            ")(",
            $after_word,
            word_ascii!(),
            ")|(?<!",
            word_ascii!(),
            ")(",
            $after_non_word,
            word_ascii!(),
            "))",
        )
    };
}

/// Java's default (no `(?U)`) `\\b`, or `\\B` when `negated`: a
/// boundary between an ASCII word character and anything else. Under
/// `(?U)` Java's word set is the engines' own Unicode one, so the
/// escape passes through there. The automata engine has an ASCII
/// boundary of its own; the backtracking engine refuses that inline
/// mode, so there the boundary is spelled as lookaround, case-sensitive
/// so a Unicode `(?iu)` cannot fold a non-ASCII letter (the Kelvin
/// sign) into the ASCII word set. Java also counts a non-spacing mark
/// resting on a letter or digit as a word character; neither spelling
/// does — the one gap, kept so a boundary alone never costs a pattern
/// its automata engine.
pub(super) fn ascii_boundary(negated: bool, engine: Engine) -> &'static str {
    match (engine, negated) {
        (Engine::Automata, false) => r"(?-u:\b)",
        (Engine::Automata, true) => r"(?-u:\B)",
        (Engine::Backtrack, false) => backtrack_boundary!("?!", "?="),
        (Engine::Backtrack, true) => backtrack_boundary!("?=", "?!"),
    }
}

/// Java reads `\v` as the single character VT (U+000B) when it sits in
/// a character-class range endpoint slot (`[\x01-\v]`, `[\v-\x0D]`),
/// as it did before `\v` became a vertical-whitespace set escape.
pub(super) const RANGE_SLOT_VT: char = '\x0B';

/// Engine spelling of [`RANGE_SLOT_VT`], kept beside it so the char
/// decoded in `class::range_tail` and the spelling emitted in
/// `escape::read` share one home.
pub(super) const RANGE_SLOT_VT_BODY: &str = r"\x0B";

/// `set`, a character class, with its membership complemented — nested
/// in a negated class, which both engines read as the complement of a
/// union whatever the set's own spelling.
pub(super) fn negate(set: &str) -> String {
    format!("[^{set}]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_slot_vt_body_matches_char() {
        let hex = RANGE_SLOT_VT_BODY
            .strip_prefix(r"\x")
            .expect("RANGE_SLOT_VT_BODY must be a \\xHH escape");
        let code = u32::from_str_radix(hex, 16).expect("RANGE_SLOT_VT_BODY hex code point");
        assert_eq!(char::from_u32(code), Some(RANGE_SLOT_VT));
    }
}
