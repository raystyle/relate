//! The auto-parameter vocabulary in both directions (ADR-0503's
//! extraction, ADR-0718's substitution): the reserved placeholder prefix
//! and its two named predicates, the name grammar's one writer and its
//! reader, and the authored-spelling pairs the naming path substitutes
//! with. A sibling of `normalize.rs` — the one-pass normalizer produces
//! the spellings, this module owns the vocabulary around them — so the
//! normalizer's own header stays true and the placeholder grammar has
//! one home whichever direction a consumer reads it.

/// The reserved prefix of every auto-parameter name. A statement whose
/// token stream references a parameter with this prefix, or a caller whose
/// parameter map carries a key with it, is [`NormalizeOutcome::NotCacheable`]
/// — the caller can never collide with the engine's own names. Private
/// behind the two named predicates that spell the policy
/// ([`name_is_auto_parameter`] on names, [`column_carries_auto_parameter`]
/// on rendered column text): the prefix itself is not surface.
const AUTO_PARAM_PREFIX: &str = "__AUTO_";

/// Whether a caller's parameter map carries any [`AUTO_PARAM_PREFIX`]-named
/// key — the one spelling of the reserved-prefix collision policy, consulted
/// at the one boundary that decides cache participation — the facade's
/// `Connection::cache_lookup`, before the raw stage — where such a caller
/// disables the cache for the statement entirely. Generic over the value
/// type — the policy is about the names only.
pub fn params_carry_reserved_prefix<V>(params: &std::collections::BTreeMap<String, V>) -> bool {
    params.keys().any(|name| name_is_auto_parameter(name))
}

/// Whether `name` is an auto-parameter name ([`AUTO_PARAM_PREFIX`]) —
/// the one spelling of the prefix test, shared by the caller-map
/// boundary above and the planner's auto-parameter plan predicate (the
/// dispatch epilogue's authored-name restore is keyed on the same
/// prefix, ADR-0663).
pub fn name_is_auto_parameter(name: &str) -> bool {
    name.starts_with(AUTO_PARAM_PREFIX)
}

/// Whether a rendered result column carries the auto-parameter prefix
/// (the compiled plan spells an unaliased auto-extracted item as the
/// placeholder) — the text-level half of the epilogue's re-parse
/// trigger, beside the name-level [`name_is_auto_parameter`]: the two
/// consult one prefix, one on names the plan holds typed, one on the
/// column text the plan rendered.
pub fn column_carries_auto_parameter(column: &str) -> bool {
    column.contains(AUTO_PARAM_PREFIX)
}

/// One extracted literal's authored spelling (ADR-0718): the placeholder
/// name the compiled plan carries, and the authored source text the
/// naming path substitutes it with. Named fields, never a positional
/// pair — which side is the placeholder is a compile-time fact, not a
/// destructuring convention.
#[derive(Clone, Debug, PartialEq)]
pub struct AuthoredSpelling {
    /// The placeholder name (`__AUTO_INT_0__`), the plan's spelling.
    pub placeholder: String,
    /// The authored source text (`1`), what the result column keeps.
    pub authored: String,
}

/// The extracted literals' authored spellings, one per literal, in
/// creation order — the pairs the naming path substitutes with, produced by
/// [`crate::Normalized::into_parts`] and carried beside the values on every
/// cache channel that already carries them. The placeholder's authored text
/// is data, never re-derived by a parse at result time.
pub type AuthoredSpellings = Vec<AuthoredSpelling>;

/// Replace every auto-parameter placeholder in `text` with its authored
/// spelling (ADR-0718) — the one substitution, in the crate that owns the
/// placeholder grammar. Three rules make it safe on rendered column text,
/// which is a verbatim substring of the rewritten statement:
///
/// - **Exact-name match**: a `$__AUTO_…` occurrence substitutes only when
///   the whole parsed name is one of `spellings`' carried names. A
///   non-extracted string literal's content can look like a placeholder
///   (`startsWith(n.x, '$__AUTO_INT_0__')` — the call-argument guard kept
///   the string out of extraction); a lookalike that is not a carried
///   name stays verbatim, exactly what a re-parse of the source would
///   have kept.
/// - **Quote awareness**: the scan tracks string spans by the lexer's own
///   rules (a `'`/`"` opens, the same byte closes, a backslash escapes
///   the next byte), so a string literal that happens to contain a
///   *carried* name verbatim is never touched from inside its quotes —
///   the one case an exact-name match alone cannot refuse.
/// - **Single pass**: the output is never re-scanned, so an authored
///   spelling that itself contains placeholder-lookalike text (an
///   extracted string literal) lands once, verbatim.
///
/// Inter-token spacing inside a substituted name follows the plan the
/// column text came from (ADR-0718 decision 4): a first execution's
/// splice preserves the literal span's trailing separator verbatim, so
/// the name reproduces the source's spacing exactly (`RETURN 1  +  2`
/// answers `1  +  2`); a template hit's plan was compiled from the
/// FIRST statement's rewritten text, so the name inherits that
/// statement's spacing — the one recorded divergence.
pub fn substitute_auto_parameters<'a, I>(text: &str, spellings: I) -> String
where
    I: IntoIterator<Item = &'a AuthoredSpelling>,
    I::IntoIter: Clone,
{
    let spellings = spellings.into_iter();
    // The fast path: nothing carried, nothing to substitute (the common
    // statement — no literals extracted, no placeholders in any column).
    if spellings.clone().next().is_none() {
        return text.to_string();
    }
    // Byte-wise accumulation over valid UTF-8 copied in order and valid
    // UTF-8 spellings spliced in — the result is valid UTF-8 by
    // construction, converted once at the end (a byte-level `String`
    // push would re-encode every multi-byte body byte as mojibake).
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(text.len());
    let mut index = 0;
    // The string span the lexer's grammar would open at this byte: the
    // opening quote while inside, `None` between tokens.
    let mut in_string: Option<u8> = None;
    while index < bytes.len() {
        let byte = bytes[index];
        match in_string {
            Some(quote) => {
                out.push(byte);
                if byte == b'\\' {
                    // The escape consumes the next byte (read_string's
                    // own rule); copy both verbatim.
                    if let Some(&escaped) = bytes.get(index + 1) {
                        out.push(escaped);
                        index += 1;
                    }
                } else if byte == quote {
                    in_string = None;
                }
                index += 1;
            }
            None => {
                if byte == b'\'' || byte == b'"' {
                    in_string = Some(byte);
                    out.push(byte);
                    index += 1;
                } else if byte == b'$' {
                    // A placeholder reference renders as `$` + the name;
                    // try to read one whole name and match it exactly.
                    match read_auto_parameter_name(&bytes[index + 1..]) {
                        Some(ParsedName { name, .. }) => {
                            match spellings
                                .clone()
                                .find(|carried| carried.placeholder == name)
                            {
                                Some(carried) => {
                                    out.extend_from_slice(carried.authored.as_bytes());
                                }
                                // Not a carried name: a lookalike in
                                // ordinary text or a non-extracted
                                // literal's content — verbatim.
                                None => {
                                    out.push(b'$');
                                    out.extend_from_slice(name.as_bytes());
                                }
                            }
                            index += 1 + name.len();
                        }
                        // Not a name at all: an explicit parameter or
                        // ordinary text — copy the `$` and continue.
                        None => {
                            out.push(b'$');
                            index += 1;
                        }
                    }
                } else {
                    out.push(byte);
                    index += 1;
                }
            }
        }
    }
    String::from_utf8(out).expect("copied UTF-8 in order stays valid UTF-8")
}

/// The kind of number literal a value is: the one vocabulary the
/// number-literal reading shares — the normalizer's placeholder tags
/// ([`PlaceholderKind`]) and the front end's literal-chain regroup
/// (ADR-0779), which reads an `INT`/`FLOAT` placeholder exactly like the
/// literal it was extracted from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberKind {
    Integer,
    Float,
}

/// Declare [`PlaceholderKind`] and its tag table from one list, so every
/// variant has exactly one row by construction — a kind cannot be added
/// without its tag, nor written but unreadable.
macro_rules! placeholder_kinds {
    ($($kind:ident => $tag:literal),+ $(,)?) => {
        /// The kind of value a placeholder names — its tag in the name
        /// grammar. [`Self::ALL`] is the one table pairing each kind with
        /// its tag: the writer ([`auto_parameter_name`]) spells a kind
        /// through it and the reader ([`read_auto_parameter_name`])
        /// recognizes a tag through it.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum PlaceholderKind {
            $($kind),+
        }

        impl PlaceholderKind {
            /// Every kind with its tag.
            const ALL: &'static [(Self, &'static str)] = &[$((Self::$kind, $tag)),+];
        }
    };
}

placeholder_kinds! {
    Int => "INT",
    Float => "FLOAT",
    Str => "STR",
    List => "LIST",
}

impl PlaceholderKind {
    /// The kind of a placeholder naming `value`.
    pub(crate) fn of(value: &crate::NormalizedValue) -> Self {
        match value {
            crate::NormalizedValue::Int(_) => Self::Int,
            crate::NormalizedValue::Float(_) => Self::Float,
            crate::NormalizedValue::Str(_) => Self::Str,
            crate::NormalizedValue::List(_) => Self::List,
        }
    }

    /// The kind's tag in the placeholder name.
    fn tag(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(kind, _)| *kind == self)
            .map(|(_, tag)| *tag)
            .expect("every kind is a row of ALL")
    }

    /// The kind a parsed tag names, `None` for a tag no kind carries.
    fn from_tag(tag: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .find(|(_, kind_tag)| *kind_tag == tag)
            .map(|(kind, _)| *kind)
    }

    /// The number kind a placeholder of this kind stands for, `None` for a
    /// string or list placeholder.
    fn number_kind(self) -> Option<NumberKind> {
        match self {
            Self::Int => Some(NumberKind::Integer),
            Self::Float => Some(NumberKind::Float),
            Self::Str | Self::List => None,
        }
    }
}

/// The number kind of an auto-parameter extracted from a number literal
/// (an `INT` or `FLOAT` placeholder, the whole name), `None` for any other
/// name — a caller's own parameter, a string or list placeholder. The
/// literal-chain regroup (ADR-0779) reads such a placeholder as the
/// literal it stands for, so the parameterized compile of a cached
/// template regroups exactly as the literal statement does.
pub fn auto_parameter_number_kind(name: &str) -> Option<NumberKind> {
    let parsed = read_auto_parameter_name(name.as_bytes())?;
    if parsed.name.len() != name.len() {
        return None;
    }
    parsed.kind?.number_kind()
}

/// Write one whole auto-parameter name — the grammar
/// [`crate::normalize::Pass::fresh_name`] assigns with (the tag derives
/// from the value it names there, the index from the one creation
/// counter), stated once here so the writer and the reader below can
/// never drift. The reader stays deliberately tolerant of unknown tags
/// (any uppercase run): a stored pair list may outlive a dialect that
/// grew a new value kind.
pub(crate) fn auto_parameter_name(kind: PlaceholderKind, index: usize) -> String {
    format!("{AUTO_PARAM_PREFIX}{}_{index}__", kind.tag())
}

/// Read one whole auto-parameter name from the bytes after a `$` —
/// [`AUTO_PARAM_PREFIX`], a kind tag, `_`, digits, and the closing `__`
/// (the grammar [`auto_parameter_name`] writes) — `None` when the bytes
/// do not spell one. Every consumed byte is echoed into the returned
/// name, so the caller advances by `name.len()`: the name IS the
/// consumption record. The kind its tag names rides out beside it, read
/// from the span this one read isolated — no caller re-splits the name.
fn read_auto_parameter_name(bytes: &[u8]) -> Option<ParsedName> {
    let mut rest = bytes.strip_prefix(AUTO_PARAM_PREFIX.as_bytes())?;
    let mut name = AUTO_PARAM_PREFIX.to_string();
    // The kind tag: ASCII uppercase only (`INT`, `FLOAT`, `STR`, `LIST`).
    let tag_len = rest.iter().take_while(|b| b.is_ascii_uppercase()).count();
    if tag_len == 0 {
        return None;
    }
    let tag = std::str::from_utf8(&rest[..tag_len]).expect("ASCII uppercase is UTF-8");
    let kind = PlaceholderKind::from_tag(tag);
    name.push_str(tag);
    rest = &rest[tag_len..];
    // The index separator, then the digits, then the closing `__`. The
    // name's own length is the one advance — the caller moves by what it
    // matched, never by a second counter that could drift from it.
    if rest.first() != Some(&b'_') {
        return None;
    }
    name.push('_');
    rest = &rest[1..];
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    name.push_str(std::str::from_utf8(&rest[..digits]).expect("ASCII digits are UTF-8"));
    rest = &rest[digits..];
    if rest.first() != Some(&b'_') || rest.get(1) != Some(&b'_') {
        return None;
    }
    name.push_str("__");
    Some(ParsedName { name, kind })
}

/// One auto-parameter name as [`read_auto_parameter_name`] read it: the
/// whole name (the consumption record) and the kind its tag names —
/// `None` for a tag no kind carries, which the reader still tolerates.
struct ParsedName {
    name: String,
    kind: Option<PlaceholderKind>,
}
