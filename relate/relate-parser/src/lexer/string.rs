//! The string-literal family: quoted-string bodies and their escape
//! resolution, CIP-261 interpolated strings, and backtick-quoted
//! identifiers — plus the decoded-character (`decode_char`) and UTF-8 push
//! helpers they share with the rest of the lexer. Split out of `lexer.rs`
//! by the file-size gate; the methods stay on [`Lexer`].

use std::borrow::Cow;
use std::num::NonZeroUsize;

use crate::token::TokenType;

use super::Lexer;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum EmbedMode {
    Code,
    Quoted(u8),
    Backtick,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum InterpLexState {
    Text,
    Embed {
        depth: NonZeroUsize,
        mode: EmbedMode,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum InterpLexStep {
    Continue,
    SkipEscape,
    Close,
}

impl InterpLexState {
    pub(crate) fn step(&mut self, ch: u8, outer_quote: u8) -> InterpLexStep {
        match *self {
            Self::Text => match ch {
                b'\\' => InterpLexStep::SkipEscape,
                b'{' => {
                    *self = Self::Embed {
                        depth: NonZeroUsize::MIN,
                        mode: EmbedMode::Code,
                    };
                    InterpLexStep::Continue
                }
                c if c == outer_quote => InterpLexStep::Close,
                _ => InterpLexStep::Continue,
            },
            Self::Embed {
                depth,
                mode: EmbedMode::Quoted(q),
            } => {
                if ch == b'\\' {
                    return InterpLexStep::SkipEscape;
                }
                if ch == q {
                    *self = Self::Embed {
                        depth,
                        mode: EmbedMode::Code,
                    };
                }
                InterpLexStep::Continue
            }
            Self::Embed {
                depth,
                mode: EmbedMode::Backtick,
            } => {
                if ch == b'`' {
                    *self = Self::Embed {
                        depth,
                        mode: EmbedMode::Code,
                    };
                }
                InterpLexStep::Continue
            }
            Self::Embed {
                depth,
                mode: EmbedMode::Code,
            } => {
                match ch {
                    b'\\' => return InterpLexStep::SkipEscape,
                    b'{' => {
                        *self = Self::Embed {
                            depth: depth.saturating_add(1),
                            mode: EmbedMode::Code,
                        };
                    }
                    b'}' => {
                        *self = match NonZeroUsize::new(depth.get() - 1) {
                            Some(next) => Self::Embed {
                                depth: next,
                                mode: EmbedMode::Code,
                            },
                            None => Self::Text,
                        };
                    }
                    b'\'' | b'"' => {
                        *self = Self::Embed {
                            depth,
                            mode: EmbedMode::Quoted(ch),
                        };
                    }
                    b'`' => {
                        *self = Self::Embed {
                            depth,
                            mode: EmbedMode::Backtick,
                        };
                    }
                    _ => {}
                }
                InterpLexStep::Continue
            }
        }
    }
}

/// The byte span every `\uXXXX` escape takes: backslash, `u`, four hex
/// digits. Both window readers read through
/// `split_first_chunk::<UNICODE_ESCAPE_SPAN>()`, so the constant is the
/// arity they accept.
pub(crate) const UNICODE_ESCAPE_SPAN: usize = 6;

/// The code point four hex characters name — the digit read both window
/// readers share.
fn unicode_escape_hex4(window: [char; 4]) -> Option<u32> {
    let mut value = 0u32;
    for c in window {
        value = (value << 4) | c.to_digit(16)?;
    }
    Some(value)
}

/// The supplementary code point a UTF-16 surrogate pair names — both
/// range classifications and the combine formula in the one place the
/// string-literal and interpolation paths share. `None` when either half
/// is not the surrogate it must be.
pub(crate) fn unicode_surrogate_pair(hi: u32, lo: u32) -> Option<char> {
    if !(0xD800..=0xDBFF).contains(&hi) || !(0xDC00..=0xDFFF).contains(&lo) {
        return None;
    }
    // The pair always names a scalar (0x10000..=0x10FFFF); the map only
    // types the return as the `char` the callers push.
    char::from_u32(0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00))
}

/// The scalar a `\uXXXX` escape value stands for when it is not half of a
/// surrogate pair: the character itself, or U+FFFD for a lone surrogate
/// (U+D800..=U+DFFF), as the reference server reads it. The one place both
/// the string-literal and interpolation paths decide it.
pub(crate) fn unicode_escape_scalar(cp: u32) -> char {
    if (0xD800..=0xDFFF).contains(&cp) {
        return char::REPLACEMENT_CHARACTER;
    }
    char::from_u32(cp).expect("a non-surrogate four-hex-digit window is a scalar value")
}

/// A malformed `\uXXXX` window: too short, or non-hex digits (the
/// window's text, built at the classification site — the byte path's
/// byte-escaped read names the bytes a mid-character cut found; the
/// char path's own chars).
pub(crate) enum UnicodeWindowError {
    /// The window ends before the escape completes.
    Short,
    /// The window's four digits are not hex; their text rides along, so
    /// no caller re-slices.
    Malformed(String),
}

impl UnicodeWindowError {
    /// The one message both reject sites share, argument-free.
    pub(crate) fn detail(&self) -> String {
        match self {
            Self::Short => SHORT_MESSAGE.to_string(),
            Self::Malformed(digits) => malformed_message(digits),
        }
    }
}

/// The Short answer's one text.
const SHORT_MESSAGE: &str = "invalid unicode escape sequence";

/// The Malformed answer's one text, the window's digits named.
fn malformed_message(digits: &str) -> String {
    format!("{SHORT_MESSAGE}: \\u{digits}")
}

/// The interpolation path's entry: the char window read directly (no
/// byte mapping), the shared pair/scalar finish.
pub(crate) fn decode_unicode_escape_chars(
    chars: &[char],
) -> Result<(char, usize), UnicodeWindowError> {
    let cp = unicode_escape_window(chars)?;
    Ok(unicode_escape_finish(
        cp,
        unicode_escape_window(&chars[UNICODE_ESCAPE_SPAN..]).ok(),
    ))
}

/// The pair/scalar finish both decoders share: an adjacent
/// high-then-low pair combines (the second escape is consumed with the
/// first), a lone surrogate is U+FFFD (the reference server's read). A
/// malformed or absent second window is no pair — the first escape
/// stands alone.
fn unicode_escape_finish(cp: u32, next: Option<u32>) -> (char, usize) {
    if let Some(ch) = next.and_then(|lo| unicode_surrogate_pair(cp, lo)) {
        return (ch, 2 * UNICODE_ESCAPE_SPAN);
    }
    (unicode_escape_scalar(cp), UNICODE_ESCAPE_SPAN)
}

/// The code point the `\uXXXX` window at the start of `chars` names,
/// classified where it is read: `Err(Short)` ends before the escape
/// completes, `Err(Malformed)` holds non-hex digits (the window's own
/// text). The interpolation path's reader.
fn unicode_escape_window(chars: &[char]) -> Result<u32, UnicodeWindowError> {
    // One classification both readers share: not-an-escape or short is
    // Short (the decoders' callers see `\u` first; the pair lookahead
    // discards its `Err`); Malformed is only ever non-hex digits.
    let Some((&['\\', 'u', a, b, c, d], _)) = chars.split_first_chunk::<UNICODE_ESCAPE_SPAN>()
    else {
        return Err(UnicodeWindowError::Short);
    };
    unicode_escape_hex4([a, b, c, d]).ok_or_else(|| {
        UnicodeWindowError::Malformed(chars[2..UNICODE_ESCAPE_SPAN].iter().collect())
    })
}

/// Decode the `\uXXXX` escape at the window's start: the character to
/// push — an adjacent high-then-low surrogate pair combined, a lone
/// surrogate as U+FFFD (the reference server's read) — and the escape's
/// full span (6, or 12 for a pair). The byte-window decoder; the
/// interpolation path reads [`decode_unicode_escape_chars`], the char
/// twin over the same finish.
pub(crate) fn decode_unicode_escape(bytes: &[u8]) -> Result<(char, usize), UnicodeWindowError> {
    let cp = unicode_escape_window_bytes(bytes)?;
    Ok(unicode_escape_finish(
        cp,
        unicode_escape_window_bytes(&bytes[UNICODE_ESCAPE_SPAN..]).ok(),
    ))
}

/// The window reader on bytes, the typed classification where it is
/// known (REL8-3257): `Err(Short)` ends before the escape completes,
/// `Err(Malformed)` holds non-hex digits (the byte-escaped read, so the
/// report names the bytes a mid-character cut found).
fn unicode_escape_window_bytes(bytes: &[u8]) -> Result<u32, UnicodeWindowError> {
    // A prefix-less or short window reads Short: the decoders' callers
    // reach the reader only having seen `\u` (the error text is theirs
    // to render), and the pair lookahead's `Err` is discarded — a
    // non-escape second window is no pair.
    let Some((&[b'\\', b'u', a, b, c, d], _)) = bytes.split_first_chunk::<UNICODE_ESCAPE_SPAN>()
    else {
        return Err(UnicodeWindowError::Short);
    };
    unicode_escape_hex4([a, b, c, d].map(char::from))
        .ok_or_else(|| UnicodeWindowError::Malformed(unicode_window_text(&[a, b, c, d])))
}

/// The one-character escapes the Cypher string grammar decodes — the
/// plain-string lexer ([`Lexer::push_escape`]) and the interpolated-literal
/// resolver (`parser::interp`) both read this table, so an escape letter is
/// added in one place. `\u` and the interpolation-only `\{`/`\}` are not
/// part of it.
pub(crate) fn decode_escape_char(c: char) -> Option<char> {
    Some(match c {
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        'b' => '\u{8}',
        'f' => '\u{c}',
        '\\' => '\\',
        '\'' => '\'',
        '"' => '"',
        _ => return None,
    })
}

/// The code point a complete `\uXXXX` byte window names, or `None` when
/// it is not well-formed — the source-level escape path's view
/// (ADR-0619, which rejects a lone surrogate) of the one window reader,
/// the Short/Malformed classification dropped. String literals and the
/// interpolation pattern read [`decode_unicode_escape`] /
/// [`decode_unicode_escape_chars`] instead.
pub(crate) fn unicode_escape_value(bytes: &[u8]) -> Option<u32> {
    unicode_escape_window_bytes(bytes).ok()
}

impl<'a> Lexer<'a> {
    /// Read a quoted string literal. The token literal is the *decoded*
    /// text: the input slice between the quotes while the body has no `\`
    /// (the common case, borrowed per ADR-0505), switching to an owned
    /// `String` at the first escape — `push_escape` resolves `\n`,
    /// `\uXXXX`, surrogate pairs, and the two-character unknown-escape form.
    pub(super) fn read_string(&mut self, line: usize, col: usize) {
        let quote = self.advance();
        let body_start = self.pos;
        // Seeded at the first escape with the already-scanned raw prefix;
        // `None` until then means every byte so far is the borrowed body.
        let mut owned: Option<String> = None;
        while self.pos < self.input.len() {
            let ch = self.advance();
            if ch == b'\\' && self.pos < self.input.len() {
                let next = self.advance();
                let s =
                    owned.get_or_insert_with(|| self.slice(body_start, self.pos - 2).to_string());
                if self.push_escape(s, next, line, col).is_err() {
                    return;
                }
            } else if ch == quote {
                let literal = match owned {
                    Some(s) => Cow::Owned(s),
                    None => Cow::Borrowed(self.slice(body_start, self.pos - 1)),
                };
                self.emit(TokenType::String, literal, line, col);
                return;
            } else if let Some(s) = owned.as_mut() {
                push_utf8(self, s, ch);
            }
        }
        self.emit(TokenType::Error, "unterminated string", line, col);
    }

    /// Resolve the byte following a `\` in a plain string body and push its
    /// decoded form onto `s`. Used by [`Lexer::read_string`]; an unknown escape
    /// (including `\{`/`\}`) stays as the literal two-character form. Returns
    /// `Err(())` after emitting an `InvalidUnicodeLiteral` error, which the
    /// caller must treat as a stop.
    ///
    /// [`Lexer::read_interpolation`] deliberately does *not* use this: it
    /// keeps every escape unresolved so the interpolation parser can
    /// distinguish `\\` + `{` (escaped backslash, then an embed) from `\{`
    /// (escaped literal brace).
    fn push_escape(
        &mut self,
        s: &mut String,
        escaped: u8,
        line: usize,
        col: usize,
    ) -> Result<(), ()> {
        if escaped == b'u' {
            return self.push_unicode_escape(s, line, col);
        }
        // The one-character table is [`decode_escape_char`]'s; an unknown
        // escape keeps its backslash and its (possibly non-ASCII) byte. The
        // lookup is ASCII-gated so a UTF-8 continuation byte is never
        // reinterpreted as a Latin-1 scalar.
        let decoded = escaped
            .is_ascii()
            .then(|| decode_escape_char(char::from(escaped)))
            .flatten();
        match decoded {
            Some(decoded) => s.push(decoded),
            None => {
                s.push('\\');
                // An escaped non-ASCII byte must survive byte-identically,
                // not be byte-widened into mojibake (decode the UTF-8
                // sequence like read_string's fallback did).
                push_utf8(self, s, escaped);
            }
        }
        Ok(())
    }

    /// Resolve the `\uXXXX` escape of a plain string body — the whole
    /// `b'u'` arm of [`Lexer::push_escape`], at arm length so that one
    /// stays a flat dispatch over the escape letter. The four-byte window
    /// is cut from the byte view and can end mid-character (`'\u00€'`
    /// yields `30 30 E2 82`), and its text must render byte-escaped for
    /// the report — [`unicode_window_text`] — never a fabricated empty
    /// operand. A malformed window is the `InvalidUnicodeLiteral` rejection; a
    /// high surrogate immediately followed by a low one is the single
    /// supplementary code point the pair names (the UTF-16 escape form the
    /// reference server's strings use), and any other surrogate is U+FFFD
    /// (ADR-0865). `self.pos` sits on the first hex digit: the window decoder
    /// reads the escape from its backslash, two bytes back.
    fn push_unicode_escape(&mut self, s: &mut String, line: usize, col: usize) -> Result<(), ()> {
        // The pair's span is counted from the backslash, so the advance
        // is the span less the two bytes already consumed (`\u`).
        let window = &self.input[self.pos - 2..];
        match decode_unicode_escape(window) {
            Ok((ch, span)) => {
                s.push(ch);
                self.advance_by(span - 2);
                Ok(())
            }
            // One reject site; the error carries its own digit text.
            Err(error) => {
                self.emit_error_detail(error.detail(), line, col, "InvalidUnicodeLiteral");
                Err(())
            }
        }
    }

    /// Read a backtick-quoted name and return its decoded literal — the
    /// one canonical backtick scan, shared by the backtick-quoted
    /// identifier and the backtick-quoted parameter name (`$`name``,
    /// LABS-1602). The literal is the input slice between the backticks
    /// (borrowed, ADR-0505) unless the name contains a doubled backtick —
    /// the one form whose decoded text differs from the raw slice — which
    /// switches to an owned `String` seeded with the prefix before the
    /// first pair. Returns `None` when the name is unterminated: the scan
    /// emits the one unterminated-backtick error token itself, so the
    /// caller has nothing to emit. The caller owns the token type (and any
    /// empty-name policy), so one scan serves every spelling without a
    /// per-flavor wrapper.
    pub(super) fn read_backtick_name(&mut self, line: usize, col: usize) -> Option<Cow<'a, str>> {
        self.advance(); // skip opening backtick
        let body_start = self.pos;
        let mut owned: Option<String> = None;
        while self.pos < self.input.len() {
            let ch = self.advance();
            if ch == b'`' {
                // A doubled backtick inside a backtick-quoted name is an
                // escaped literal backtick, mirroring the formatter's
                // `cypher_identifier` (which doubles every embedded backtick).
                // Peek the next byte: another backtick means "one literal
                // backtick, keep reading"; anything else terminates the
                // name. Without this the `.dump` / `.mode cypher` output
                // for a label/type/key containing a backtick would not re-parse.
                if self.pos < self.input.len() && self.input[self.pos] == b'`' {
                    self.advance(); // consume the second backtick of the pair
                    owned
                        .get_or_insert_with(|| self.slice(body_start, self.pos - 2).to_string())
                        .push('`');
                    continue;
                }
                return Some(match owned {
                    Some(s) => Cow::Owned(s),
                    None => Cow::Borrowed(self.slice(body_start, self.pos - 1)),
                });
            }
            if let Some(s) = owned.as_mut() {
                push_utf8(self, s, ch);
            }
        }
        self.emit(
            TokenType::Error,
            "unterminated backtick identifier",
            line,
            col,
        );
        None
    }

    /// Read a CIP-261 interpolated string literal: the opening `s` and quote
    /// are already consumed positioning-wise (`read_identifier` detected the
    /// shape and the quote is the next byte). Emits one
    /// [`TokenType::InterpString`] token whose payload is the raw body:
    /// unescaped `{`/`}` preserved as expression delimiters and *every* escape
    /// (`\n`, `\\`, `\{`, …) passed through as its original two characters --
    /// resolved later by the interpolation parser. Keeping escapes unresolved
    /// is what lets the parser tell `\\` + `{` (escaped backslash, then an
    /// embed) from `\{` (escaped literal brace); a lexer-resolved `\\` would
    /// collapse to the same byte a resolved `\{` starts with. Inside a
    /// `{ ... }` embed the raw form also makes the re-lexed expression see the
    /// original text (an embed like `{f('a\'b')}` would otherwise be
    /// corrupted).
    ///
    /// Because every byte of the body is passed through raw, the payload is
    /// byte-identical to the input slice between the quotes, so the token
    /// borrows it (ADR-0505) and the scan only tracks the state machine that
    /// finds the true closing quote.
    pub(super) fn read_interpolation(&mut self, line: usize, col: usize) {
        let quote = self.advance();
        let body_start = self.pos;
        let mut state = InterpLexState::Text;
        while self.pos < self.input.len() {
            let ch = self.advance();
            match state.step(ch, quote) {
                InterpLexStep::Continue => {}
                InterpLexStep::SkipEscape => {
                    if self.pos < self.input.len() {
                        self.advance();
                    }
                }
                InterpLexStep::Close => {
                    let body = self.slice(body_start, self.pos - 1);
                    self.emit(TokenType::InterpString, body, line, col);
                    return;
                }
            }
        }
        self.emit(TokenType::Error, "unterminated string", line, col);
    }
}

/// Decode the first UTF-8 character of `bytes` as `(char, byte_len)`, or
/// `None` on malformed/truncated input.
///
/// Validation is bounded to the single 2–4 byte sequence being decoded,
/// never the whole remaining slice: `skip_whitespace` calls this at every
/// token boundary, so validating the tail here would make lexing quadratic on
/// input heavy in multi-byte whitespace.
pub(super) fn decode_char(bytes: &[u8]) -> Option<(char, usize)> {
    let first = *bytes.first()?;
    if first < 0x80 {
        return Some((first as char, 1));
    }
    let seq_len = if first >= 0xF0 {
        4
    } else if first >= 0xE0 {
        3
    } else {
        2
    };
    let end = seq_len.min(bytes.len());
    let s = std::str::from_utf8(&bytes[..end]).ok()?;
    let c = s.chars().next()?;
    Some((c, c.len_utf8()))
}

/// Push one raw character of a string or interpolation body, decoding
/// multi-byte UTF-8 via [`decode_char`] and advancing past the continuation
/// bytes. Shared by [`Lexer::read_string`] and [`Lexer::read_interpolation`].
fn push_utf8(lexer: &mut Lexer<'_>, s: &mut String, ch: u8) {
    if ch < 0x80 {
        s.push(ch as char);
        return;
    }
    let start = lexer.pos - 1;
    if let Some((c, len)) = decode_char(&lexer.input[start..]) {
        s.push(c);
        for _ in 1..len {
            lexer.advance();
        }
    } else {
        s.push(ch as char);
    }
}

/// The `\u` escape's four-byte operand window as its error text: a window
/// `from_utf8` accepts is reported as itself (the historical message), and
/// one cut mid-character — the one form `from_utf8` rejects — is escaped
/// per byte, so the report names exactly the bytes found instead of a
/// fabricated empty operand.
fn unicode_window_text(hex: &[u8]) -> String {
    match std::str::from_utf8(hex) {
        Ok(s) => s.to_string(),
        Err(_) => hex.iter().map(|&b| format!("\\x{b:02x}")).collect(),
    }
}
