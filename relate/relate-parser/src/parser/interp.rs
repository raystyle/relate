use std::num::NonZeroUsize;

use super::*;

use crate::lexer::decode_escape_char;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum EmbedState {
    Code(NonZeroUsize),
    Quoted(NonZeroUsize, char),
    Backtick(NonZeroUsize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum EmbedStep {
    Continue,
    SkipEscape,
    Closed,
}

impl EmbedState {
    pub(crate) fn step(&mut self, ch: char) -> EmbedStep {
        match *self {
            Self::Quoted(depth, q) => {
                if ch == '\\' {
                    return EmbedStep::SkipEscape;
                }
                if ch == q {
                    *self = Self::Code(depth);
                }
                EmbedStep::Continue
            }
            Self::Backtick(depth) => {
                if ch == '`' {
                    *self = Self::Code(depth);
                }
                EmbedStep::Continue
            }
            Self::Code(depth) => match ch {
                '\\' => EmbedStep::SkipEscape,
                '`' => {
                    *self = Self::Backtick(depth);
                    EmbedStep::Continue
                }
                '{' | '[' | '(' => {
                    *self = Self::Code(depth.saturating_add(1));
                    EmbedStep::Continue
                }
                '}' => match NonZeroUsize::new(depth.get() - 1) {
                    Some(next) => {
                        *self = Self::Code(next);
                        EmbedStep::Continue
                    }
                    None => EmbedStep::Closed,
                },
                ']' | ')' => {
                    if let Some(next) = NonZeroUsize::new(depth.get() - 1) {
                        *self = Self::Code(next);
                    }
                    EmbedStep::Continue
                }
                '\'' | '"' => {
                    *self = Self::Quoted(depth, ch);
                    EmbedStep::Continue
                }
                _ => EmbedStep::Continue,
            },
        }
    }
}

fn find_embed_close(chars: &[char], start: usize) -> Option<usize> {
    let mut state = EmbedState::Code(NonZeroUsize::MIN);
    let mut j = start;
    while j < chars.len() {
        match state.step(chars[j]) {
            EmbedStep::Continue => j += 1,
            EmbedStep::SkipEscape => j += 2,
            EmbedStep::Closed => return Some(j),
        }
    }
    None
}

// TODO(CIP-261): an interpolated literal is scanned three times -- once by
// the lexer (`Lexer::read_interpolation`), once here to split text from
// `{...}` embeds, and once more when each embed is re-tokenized by
// `parse_expression_str_with_options`. Having the lexer emit real tokens for
// the body (an
// open/expression/close triple) would collapse this to a single scan; that
// reshape of the token stream is deferred, not done in this change.
/// Split a CIP-261 interpolation body (the [`TokenType::InterpString`]
/// payload) into text and expression parts. `\{`/`\}` are escaped literal
/// braces; a top-level `{` starts an expression segment that runs to its
/// matching `}` (nesting, inner strings and backtick-quoted identifiers
/// respected); an unescaped `}` in the text is an error. Embeds are sub-parsed with
/// [`parse_embedded_expression_str`] under the caller's
/// [`crate::lexer::ParseOptions`], so an embed inherits the dialect gates of the
/// parse that lexed the enclosing statement.
///
/// The lexer leaves every escape unresolved in the payload, so literal-text
/// escapes are decoded here -- after the two-byte lookahead that tells `\\`
/// (an escaped backslash) apart from `\{` (an escaped literal brace).
pub(super) fn parse_interp_body(
    body: &str,
    options: crate::lexer::ParseOptions,
) -> Result<Vec<crate::ast::InterpPart>, crate::error::ParseError> {
    use crate::ast::InterpPart;

    let chars: Vec<char> = body.chars().collect();
    let mut parts: Vec<InterpPart> = Vec::new();
    let mut text = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            i += push_interp_escape(&mut text, &chars, i)
                .map_err(|message| crate::error::ParseError::new(message, 1, 1))?;
            continue;
        }
        if c == '}' {
            return Err(crate::error::ParseError::new(
                "unmatched } in interpolated string",
                1,
                1,
            ));
        }
        if c != '{' {
            text.push(c);
            i += 1;
            continue;
        }
        let Some(j) = find_embed_close(&chars, i + 1) else {
            return Err(crate::error::ParseError::new(
                "unterminated { expression } in interpolated string",
                1,
                1,
            ));
        };
        let expr_src: String = chars[i + 1..j].iter().collect();
        // A resource limit keeps its marker through the re-worded message,
        // so an enclosing probe raises it (ADR-0982).
        let expr = parse_embedded_expression_str(&expr_src, options).map_err(|e| {
            crate::error::ParseError::new(
                format!("invalid expression in interpolated string: {e}"),
                1,
                1,
            )
            .with_limit_of(&e)
        })?;
        if !text.is_empty() {
            parts.push(InterpPart::Text(std::mem::take(&mut text)));
        }
        parts.push(InterpPart::Interp(Box::new(expr)));
        i = j + 1;
    }
    if !text.is_empty() {
        parts.push(InterpPart::Text(text));
    }
    Ok(parts)
}

/// Decode one escape in a CIP-261 literal-text segment, appending the decoded
/// text to `text` and returning how many chars were consumed (`chars[i]` is
/// the `\`). The lexer leaves escapes unresolved so a later scanner cannot
/// confuse a resolved `\\` with the start of `\{`; this is where they resolve
/// again. `\{`/`\}` become the literal brace, known escapes decode, and an
/// unknown escape keeps its two-character form.
fn push_interp_escape(text: &mut String, chars: &[char], i: usize) -> Result<usize, String> {
    // The caller guarantees `i + 1 < chars.len()`.
    let next = chars[i + 1];
    // The one-character escapes: the escape grammar's flat half — one push,
    // one `Ok(2)` for all of them — over the string grammar's one table
    // ([`decode_escape_char`]) plus the interpolation-only literal braces.
    let decoded = match next {
        'u' => return push_interp_unicode_escape(text, chars, i),
        '{' => Some('{'),
        '}' => Some('}'),
        other => decode_escape_char(other),
    };
    match decoded {
        Some(decoded) => text.push(decoded),
        None => {
            text.push('\\');
            text.push(next);
        }
    }
    Ok(2)
}

/// Resolve the \`uXXXX` escape at `chars[i..]` — the whole `'u'` arm of
/// [`push_interp_escape`], at arm length so that one stays a flat match
/// over the escape letter. The window reads through the one `&[char]`
/// reader the lexer's escapes share (`unicode_escape_window`); a UTF-16
/// surrogate pair escape is the single supplementary code point the pair
/// names, same as in a plain string literal.
fn push_interp_unicode_escape(
    text: &mut String,
    chars: &[char],
    i: usize,
) -> Result<usize, String> {
    crate::lexer::decode_unicode_escape_chars(&chars[i..])
        .map(|(ch, span)| {
            text.push(ch);
            span
        })
        .map_err(|error| error.detail())
}
