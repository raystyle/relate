//! Single characters as the dialect re-spells them: the escapes Java
//! reads as one character and the engines do not (`\0` octal, `\cX`,
//! `\e`), the members of a `\Q…\E` span, and Java's ASCII-only case
//! folding, which the rewrite states itself by spelling a folded letter
//! as both its cases.

use super::flags::Flags;
use super::{JavaRefusal, MAX_REWRITTEN_PATTERN_BYTES};

/// The punctuation that is syntax inside a character class, so a
/// quoted span sitting in one is escaped as exactly these members: the
/// backslash and the class's own brackets, the negation and range
/// operators, the three set operators (`&&` intersection, `--`
/// difference, `~~` symmetric difference), the `(?x)` comment marker,
/// and `:` (so a quoted colon in a nested class is never read as a
/// POSIX bracket class). Every other punctuation character is a plain
/// member there unescaped — and the escaped spelling of some of them
/// (`\<`, `\>`) is not accepted inside a class at all, which is why the
/// set is narrower than the top-level one.
const CLASS_MEMBER_ESCAPES: [char; 9] = ['\\', ']', '[', '^', '-', '&', '~', '#', ':'];

/// Where a character sits, deciding its spelling: every ASCII
/// punctuation character is escaped at the top of a pattern, only the
/// class-syntax set inside a character class, and a folded letter is
/// its own class at the top but two members inside one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SpanContext {
    /// Outside any character class.
    TopLevel,
    /// Inside a character class.
    InClass,
}

impl SpanContext {
    /// Whether `c`, a character of a quoted span, needs its backslash
    /// escape in this context: every ASCII punctuation character at
    /// the top of a pattern, only the class-syntax set inside a
    /// character class.
    fn escapes(self, c: char) -> bool {
        match self {
            SpanContext::TopLevel => c.is_ascii_punctuation(),
            SpanContext::InClass => CLASS_MEMBER_ESCAPES.contains(&c),
        }
    }
}

/// The other case of an ASCII letter — the one fold Java applies under
/// `(?i)` without `(?u)` — or `None` for any other character.
pub(super) fn ascii_other_case(c: char) -> Option<char> {
    if c.is_ascii_lowercase() {
        Some(c.to_ascii_uppercase())
    } else if c.is_ascii_uppercase() {
        Some(c.to_ascii_lowercase())
    } else {
        None
    }
}

/// If `c` is an ASCII letter, returns both cases in the spelling
/// appropriate for `context` (its own class `[aA]` at top level, two
/// members `aA` inside a class), or `None` for any other character.
pub(super) fn fold_spelling(c: char, context: SpanContext) -> Option<String> {
    let other = ascii_other_case(c)?;
    Some(match context {
        SpanContext::TopLevel => format!("[{c}{other}]"),
        SpanContext::InClass => format!("{c}{other}"),
    })
}

/// One character in a spelling every engine reads as exactly that
/// character in either context, whatever the flags: its hex escape.
pub(super) fn push_hex(out: &mut String, c: char) {
    use std::fmt::Write;
    write!(out, "\\x{{{:X}}}", c as u32).expect("writing to a String cannot fail");
}

/// One single-character escape decoded from the text after its
/// backslash.
pub(super) struct Decoded {
    /// The decoded character.
    pub(super) c: char,
    /// Bytes consumed after the backslash.
    pub(super) used: usize,
    /// Whether the underlying engines already read this escape identically
    /// to Java (false for `\0` octal, `\c` control, and `\e`).
    pub(super) engine_agrees: bool,
}

/// The one character an escape names, from the text after its
/// backslash, with the bytes the escape covers there — or `None` for an
/// escape that names a set, an assertion or syntax, or a hex spelling
/// the engines reject on their own. Java's octal `\0` and control `\c`
/// escapes are a typed rejection when malformed, as in Java.
pub(super) fn escaped_char(after: &str) -> Result<Option<Decoded>, JavaRefusal> {
    let mut chars = after.chars();
    let Some(letter) = chars.next() else {
        return Ok(None);
    };
    let body = chars.as_str();
    let agreed = |c: char, used: usize| {
        Ok(Some(Decoded {
            c,
            used,
            engine_agrees: true,
        }))
    };
    let rewrite = |c: char, used: usize| {
        Ok(Some(Decoded {
            c,
            used,
            engine_agrees: false,
        }))
    };
    match letter {
        '0' => match octal(body) {
            Some((c, used)) => rewrite(c, 1 + used),
            None => Err(JavaRefusal::Octal),
        },
        'c' => match body.chars().next() {
            Some(x) => rewrite(control(x), 1 + x.len_utf8()),
            None => Err(JavaRefusal::Control),
        },
        'e' => rewrite('\x1B', 1),
        'a' => agreed('\x07', 1),
        't' => agreed('\t', 1),
        'n' => agreed('\n', 1),
        'r' => agreed('\r', 1),
        'f' => agreed('\x0C', 1),
        'x' => Ok(hex_escape(body).map(|(c, used)| Decoded {
            c,
            used: 1 + used,
            engine_agrees: true,
        })),
        'u' => Ok(fixed_hex(body, 4).map(|c| Decoded {
            c,
            used: 1 + 4,
            engine_agrees: true,
        })),
        c if c.is_ascii_punctuation() => agreed(c, 1),
        _ => Ok(None),
    }
}

/// `\xhh` or `\x{h…h}` after the `x`.
///
/// Stopping at the first non-hex-digit byte bounds the scan to O(n) total
/// across the whole pattern on repeated unterminated `\x{` openers.
fn hex_escape(body: &str) -> Option<(char, usize)> {
    if let Some(braced) = body.strip_prefix('{') {
        let mut end = None;
        for (idx, byte) in braced.bytes().enumerate() {
            if byte == b'}' {
                end = Some(idx);
                break;
            }
            if !byte.is_ascii_hexdigit() {
                return None;
            }
        }
        let end = end?;
        let value = u32::from_str_radix(&braced[..end], 16).ok()?;
        return char::from_u32(value).map(|c| (c, end + 2));
    }
    fixed_hex(body, 2).map(|c| (c, 2))
}

/// Exactly `digits` hex digits at the start of `body`.
fn fixed_hex(body: &str, digits: usize) -> Option<char> {
    let hex = body.get(..digits)?;
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    char::from_u32(u32::from_str_radix(hex, 16).ok()?)
}

/// The character Java's `\0` octal escape names, from the text after
/// the `0`, with the escape's digit count: one to three octal digits,
/// three only when the first is at most `3` (so the value stays at or
/// below `\0377`). `None` when no octal digit follows — Java's
/// "Illegal octal escape sequence".
fn octal(rest: &str) -> Option<(char, usize)> {
    let digits: Vec<u32> = rest.chars().take(3).map_while(|c| c.to_digit(8)).collect();
    let used = match digits.as_slice() {
        [] => return None,
        [first, _, _] if *first <= 3 => 3,
        [_] => 1,
        _ => 2,
    };
    let value = digits[..used]
        .iter()
        .fold(0, |value, digit| value * 8 + digit);
    char::from_u32(value).map(|c| (c, used))
}

/// The character Java's `\cX` control escape names: `X` with its
/// `0x40` bit flipped, so `\cA` is U+0001 and `\c?` is U+007F.
///
/// Infallible for every `char`: every valid Unicode scalar boundary
/// (`0x0000`, `0xD800`, `0xE000`, `0x110000`) is a multiple of `0x80`,
/// so flipping bit `0x40` stays within the same 128-code-point block
/// and can never enter the surrogate range or exceed `char::MAX`.
fn control(x: char) -> char {
    char::from_u32(x as u32 ^ 0x40)
        .expect("XOR 0x40 preserves every 128-aligned valid Unicode scalar block")
}

/// The literal spelling of one top-level `\Q…\E` span, read from `rest`
/// (the text just past the `Q`), with the bytes it covers through the
/// closing `\E`, or to the end of an unterminated quote — Java quotes
/// to the end. Every character of the span is re-emitted by
/// [`push_literal`] so no engine can read it as syntax; the only two
/// characters that end the quote are the `\E` pair itself, so a
/// backslash before anything else (a nested `\Q`, a `\R`) is span
/// text. Quoted spans inside a character class are walked one member at
/// a time by [`super::walk`] so ranges abutting `\Q…\E` fold honestly.
pub(super) fn quote_span(rest: &str, flags: Flags) -> Result<(String, usize), JavaRefusal> {
    let mut span = String::new();
    let mut chars = rest.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if c == '\\' && chars.peek().is_some_and(|&(_, next)| next == 'E') {
            return Ok((span, at + r"\E".len()));
        }
        push_literal(&mut span, c, SpanContext::TopLevel, flags);
        if span.len() > MAX_REWRITTEN_PATTERN_BYTES {
            return Err(JavaRefusal::PatternTooLarge);
        }
    }
    Ok((span, rest.len()))
}

/// One character of a quoted span, in the spelling the engines read as
/// itself: whitespace in hex (no engine strips it then), ASCII
/// punctuation backslash-escaped per [`SpanContext::escapes`], an ASCII
/// letter in both cases under Java's ASCII folding, every other
/// character as-is — so a Unicode `(?iu)` before the quote still
/// case-folds the span's letters, as it does in Java.
pub(super) fn push_literal(span: &mut String, c: char, context: SpanContext, flags: Flags) {
    if c.is_whitespace() {
        push_hex(span, c);
        return;
    }
    if c.is_ascii_punctuation() && context.escapes(c) {
        span.push('\\');
        span.push(c);
        return;
    }
    if flags.ascii_case() {
        if let Some(folded) = fold_spelling(c, context) {
            span.push_str(&folded);
            return;
        }
    }
    span.push(c);
}
