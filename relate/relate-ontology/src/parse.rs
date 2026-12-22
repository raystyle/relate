//! Parsing: bytes → the ordered value model (ADR-0227 §3/§4).
//!
//! A strict-JSON sniff comes first: input that parses as JSON is parsed as
//! JSON (via serde_json into the ordered [`Value`]); anything else is parsed
//! as YAML 1.2 via `saphyr`. Both paths land in the same ordered value
//! model, so both syntaxes behave identically after parsing.

use saphyr::{LoadableYamlNode, Scalar, Yaml};
use saphyr_parser::{Event, Parser};

use crate::error::{Construct, OntologyError};
use crate::format::DocumentFormat;
use crate::value::Value;

/// Detect the stored format of a document by a strict JSON parse
/// (ADR-0227 §3).
#[must_use]
pub fn detect_format(bytes: &[u8]) -> DocumentFormat {
    if serde_json::from_slice::<serde::de::IgnoredAny>(bytes).is_ok() {
        DocumentFormat::Json
    } else {
        DocumentFormat::Yaml
    }
}

/// The deepest structural nesting an ontology document may use — the same
/// 128-level cap serde_json enforces natively on the JSON path. On the
/// YAML path the cap is screened from the `saphyr_parser` event stream
/// before the value tree is built: saphyr recurses per nesting level with
/// no cap of its own, so without the screen a deeply nested document (e.g.
/// a one-line `"- "` × 100_000 run) overflows the stack and aborts the
/// process instead of failing with a typed error.
const MAX_DOCUMENT_DEPTH: usize = 128;

/// One parsed document's three facts, named: the parsed root, the
/// original text it was read from, and the syntax it was read as —
/// the answer [`parse_document_value`] and the storage codec's parse
/// step ([`crate::canonical`]) share, and the library's decode takes,
/// so the three travel together instead of as a positional triple
/// (the decode is pinned to the syntax the screen already validated,
/// over the text the screen already read).
#[derive(Debug)]
pub struct ParsedSource<'a> {
    /// The parsed document root.
    pub root: Value,
    /// The original text the root was parsed from.
    pub text: &'a str,
    /// The syntax the text was read as.
    pub format: DocumentFormat,
}

/// Parse raw document bytes into the ordered value model (ADR-0227
/// §3): the one syntax decision both document paths share —
/// [`parse_attempts`] — with the sniffed syntax's attempt the one
/// whose outcome is reported. Constructs outside the value model —
/// non-string mapping keys, custom tags, anchors and aliases,
/// non-finite floats, multiple YAML documents — are rejected here
/// (ADR-0227 §4). The answer is the parsed document's three facts,
/// named ([`ParsedSource`]).
pub fn parse_document_value(bytes: &[u8]) -> Result<ParsedSource<'_>, OntologyError> {
    let text = std::str::from_utf8(bytes)?;
    Ok(match parse_attempts(text) {
        ParsedDocument::Json(root) => ParsedSource {
            root,
            text,
            format: DocumentFormat::Json,
        },
        // The JSON attempt failed, so the sniff decides the syntax
        // (ADR-0227 §3): a document that reads as JSON answers its
        // JSON error — never the YAML fallback (a JSON document at
        // the depth boundary answers the JSON refusal, an
        // out-of-range integer its JSON one) — and a YAML document
        // answers the fallback's parse or its error.
        ParsedDocument::Yaml(root, json) => match detect_format(bytes) {
            DocumentFormat::Json => return Err(json),
            DocumentFormat::Yaml => ParsedSource {
                root,
                text,
                format: DocumentFormat::Yaml,
            },
        },
        ParsedDocument::None { json, yaml } => {
            return Err(match detect_format(bytes) {
                DocumentFormat::Json => json,
                DocumentFormat::Yaml => yaml,
            })
        }
    })
}

/// One text's parse attempts (ADR-0227 §3) — the single home the
/// syntax decision's ordering lives in: the JSON attempt first, the
/// YAML attempt after its failure. The answer carries the parsed value
/// **plus** the failed attempts' errors, so each entry point projects
/// its own policy over the same facts without re-stating the
/// JSON-then-YAML nest: the typed path
/// ([`parse_document_value`]) reports the sniffed syntax's attempt,
/// and the storage codec ([`crate::canonical`]) prefers JSON, falls
/// back to YAML, and renders both errors when both fail.
pub(crate) enum ParsedDocument {
    /// The JSON attempt parsed the text.
    Json(Value),
    /// The JSON attempt failed; the YAML attempt parsed the text —
    /// the JSON error rides along for the callers that refuse a
    /// JSON-shaped document on its own attempt.
    Yaml(Value, OntologyError),
    /// Both attempts failed; each attempt's error under its own
    /// syntax's name, read from the pattern instead of a slot order.
    None {
        /// The JSON attempt's error.
        json: OntologyError,
        /// The YAML attempt's error.
        yaml: OntologyError,
    },
}

/// Run the syntax decision's two attempts over one text (see
/// [`ParsedDocument`]): the JSON attempt, then — after its failure —
/// the YAML attempt.
pub(crate) fn parse_attempts(text: &str) -> ParsedDocument {
    match parse_json_value(text) {
        Ok(root) => ParsedDocument::Json(root),
        Err(json) => match parse_yaml_value(text) {
            Ok(root) => ParsedDocument::Yaml(root, json),
            Err(yaml) => ParsedDocument::None { json, yaml },
        },
    }
}

/// The JSON parse attempt shared by the sniffed path and the
/// canonicalize path's JSON-first parse: the typed depth screen, then
/// the strict parse into the ordered value model.
pub(crate) fn parse_json_value(text: &str) -> Result<Value, OntologyError> {
    screen_json_depth(text)?;
    serde_json::from_str::<Value>(text).map_err(|e| OntologyError::Syntax {
        syntax: DocumentFormat::Json,
        message: e.to_string(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JsonScanState {
    Outside,
    InString,
    InStringEscaped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct JsonDepthScan {
    state: JsonScanState,
    depth: usize,
}

impl JsonDepthScan {
    const fn new() -> Self {
        Self {
            state: JsonScanState::Outside,
            depth: 0,
        }
    }

    fn step(self, byte: u8) -> Result<Self, OntologyError> {
        match (self.state, byte) {
            (JsonScanState::Outside, b'"') => Ok(Self {
                state: JsonScanState::InString,
                depth: self.depth,
            }),
            (JsonScanState::Outside, b'[' | b'{') => {
                // serde_json refuses the 128th open container (limit 128
                // counts the one being entered); match it exactly.
                let depth = self.depth + 1;
                if depth >= MAX_DOCUMENT_DEPTH {
                    return Err(OntologyError::NestingTooDeep {
                        limit: MAX_DOCUMENT_DEPTH,
                    });
                }
                Ok(Self {
                    state: JsonScanState::Outside,
                    depth,
                })
            }
            (JsonScanState::Outside, b']' | b'}') => Ok(Self {
                state: JsonScanState::Outside,
                depth: self.depth.saturating_sub(1),
            }),
            (JsonScanState::Outside, _) => Ok(self),
            (JsonScanState::InString, b'\\') => Ok(Self {
                state: JsonScanState::InStringEscaped,
                depth: self.depth,
            }),
            (JsonScanState::InString, b'"') => Ok(Self {
                state: JsonScanState::Outside,
                depth: self.depth,
            }),
            (JsonScanState::InString, _) => Ok(self),
            (JsonScanState::InStringEscaped, _) => Ok(Self {
                state: JsonScanState::InString,
                depth: self.depth,
            }),
        }
    }
}

/// Pre-parse screen for the JSON path: one iterative pass over the text
/// counting open `[`/`{` outside string literals, refusing the
/// [`MAX_DOCUMENT_DEPTH`]-th open container (matching `serde_json`'s own
/// recursion limit, counted inclusive of the one being entered) with
/// [`OntologyError::NestingTooDeep`]. Malformed text is left to the real
/// parser to report.
fn screen_json_depth(text: &str) -> Result<(), OntologyError> {
    let mut scan = JsonDepthScan::new();
    for b in text.bytes() {
        scan = scan.step(b)?;
    }
    Ok(())
}

/// Pre-parse screen for the YAML path (ADR-0227 §3/§4): one pass over the
/// non-recursive `saphyr_parser` event stream, rejecting what must not be
/// allowed to reach the recursive `Yaml::load_from_str` tree builder.
///
/// * **Depth** — count open collections and fail with
///   [`OntologyError::NestingTooDeep`] as soon as more than
///   [`MAX_DOCUMENT_DEPTH`] are open at once. The event parser is
///   non-recursive (an explicit state stack, verified against the `"- "`
///   × 100_000 attack payload), so the screen itself cannot overflow.
///   Every `SequenceStart`/`MappingStart` is one level, for block and flow
///   style alike; quoted scalars, comments and block-scalar content never
///   produce collection events, so they cannot inflate or spoof the count.
/// * **Anchors and aliases** — fail with
///   [`OntologyError::UnsupportedConstruct`] at the first `Event::Alias`
///   or anchor-carrying event (a nonzero anchor ID; saphyr anchor IDs
///   start at 1, 0 means no anchor). The value model has no alias concept
///   (ADR-0227 §4), and saphyr's loader resolves aliases *eagerly*, by
///   cloning the anchored subtree for each reference while building the
///   tree, so a small alias-chain document — the billion-laughs shape, a
///   ~600 B 10-way fan-out — expands into gigabytes during
///   `Yaml::load_from_str`: past the depth screen above (event depth ~4)
///   and before any post-parse envelope check can run, riding a fully
///   valid document via an extension payload (which validation checks in
///   place and carries on the root value tree). The screen rejects at the
///   first anchor event, before any anchored subtree is expanded. No
///   representable document is lost: an anchor carries no data, and an
///   alias only denotes a copy of one, which can always be written out
///   literally.
///
/// The scanner's own flow-nesting cap surfaces as the same typed depth
/// error; a reference to an undefined anchor fails inside the parser
/// before any `Event::Alias` is emitted, so the screen reports that error
/// as the same construct rejection; any other scan error ends the screen
/// early — the real parser below reports the syntax error.
fn screen_yaml_events(text: &str) -> Result<(), OntologyError> {
    let mut depth = 0usize;
    for item in Parser::new_from_str(text) {
        match item {
            // An anchor on any node kind (scalar, sequence, mapping), or
            // an alias reference to one.
            Ok((
                Event::Scalar(_, _, anchor_id, _)
                | Event::SequenceStart(anchor_id, _)
                | Event::MappingStart(anchor_id, _),
                _,
            )) if anchor_id > 0 => return Err(anchors_and_aliases_not_supported()),
            Ok((Event::Alias(_), _)) => return Err(anchors_and_aliases_not_supported()),
            Ok((Event::SequenceStart(..) | Event::MappingStart(..), _)) => {
                depth += 1;
                if depth > MAX_DOCUMENT_DEPTH {
                    return Err(OntologyError::NestingTooDeep {
                        limit: MAX_DOCUMENT_DEPTH,
                    });
                }
            }
            Ok((Event::SequenceEnd | Event::MappingEnd, _)) => depth -= 1,
            Ok(_) => {}
            Err(e) => {
                // The scanner caps flow nesting on its own: its
                // `flow_level` is a u8 and overflows at 256 nested flow
                // collections. That can only trip past this screen's own
                // cap, so surface it as the same typed error. A reference
                // to an undefined anchor never emits an `Event::Alias` —
                // the parser fails first — so report that error as the
                // same construct rejection. Any other scan error ends the
                // screen — the real parse below reports the syntax error.
                return match e.info() {
                    "recursion limit exceeded" => Err(OntologyError::NestingTooDeep {
                        limit: MAX_DOCUMENT_DEPTH,
                    }),
                    "while parsing node, found unknown anchor" => {
                        Err(anchors_and_aliases_not_supported())
                    }
                    _ => Ok(()),
                };
            }
        }
    }
    Ok(())
}

/// The typed rejection for every anchor and alias (ADR-0227 §4): the
/// JSON-equivalent value model has no alias concept, and saphyr's loader
/// expands alias chains by value-copy, so they are refused in the
/// pre-parse event screen — before the loader can expand them.
fn anchors_and_aliases_not_supported() -> OntologyError {
    OntologyError::UnsupportedConstruct(Construct::AnchorsAndAliases)
}

/// Parse YAML 1.2 text into the ordered value model — the YAML parse
/// attempt shared by the sniffed path ([`parse_document_value`]) and the
/// canonicalize path's JSON-then-YAML fallback.
///
/// The pre-parse screen ([`screen_yaml_events`]) runs first: saphyr's
/// loader resolves aliases eagerly (by cloning anchored subtrees) and
/// recurses per nesting level, so the screen rejects anchors and aliases
/// — and over-deep nesting — before `load_from_str` can expand or
/// recurse on them.
pub(crate) fn parse_yaml_value(text: &str) -> Result<Value, OntologyError> {
    screen_yaml_events(text)?;
    let docs = Yaml::load_from_str(text).map_err(|e| OntologyError::Syntax {
        syntax: DocumentFormat::Yaml,
        message: e.to_string(),
    })?;
    match docs.len() {
        0 => Err(OntologyError::Syntax {
            syntax: DocumentFormat::Yaml,
            message: "the document is empty".to_owned(),
        }),
        1 => yaml_to_value(&docs[0]),
        n => Err(OntologyError::UnsupportedConstruct(
            Construct::MultipleDocuments(n),
        )),
    }
}

/// Convert one parsed YAML node into the JSON-equivalent value model,
/// rejecting everything outside it (ADR-0227 §4).
fn yaml_to_value(node: &Yaml<'_>) -> Result<Value, OntologyError> {
    match node {
        Yaml::Value(scalar) => Ok(match scalar {
            Scalar::Null => Value::Null,
            Scalar::Boolean(b) => Value::Boolean(*b),
            Scalar::Integer(i) => Value::Integer(*i),
            Scalar::FloatingPoint(f) => {
                let f = f.into_inner();
                if f.is_finite() {
                    Value::Float(f)
                } else {
                    return Err(OntologyError::UnsupportedConstruct(
                        Construct::NonFiniteFloat,
                    ));
                }
            }
            Scalar::String(s) => Value::String(s.to_string()),
        }),
        Yaml::Sequence(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(yaml_to_value(item)?);
            }
            Ok(Value::Array(out))
        }
        Yaml::Mapping(mapping) => {
            let mut map = indexmap::IndexMap::with_capacity(mapping.len());
            for (key, value) in mapping {
                let key = match key {
                    Yaml::Value(Scalar::String(s)) => s.to_string(),
                    _ => {
                        return Err(OntologyError::UnsupportedConstruct(Construct::NonStringKey));
                    }
                };
                let converted = yaml_to_value(value)?;
                map.insert(key, converted);
            }
            Ok(Value::Object(map))
        }
        Yaml::Tagged(tag, _) => Err(OntologyError::UnsupportedConstruct(Construct::CustomTag(
            tag.to_string(),
        ))),
        // Invariant: `load_from_str` resolves aliases eagerly, the pre-parse
        // screen rejects every anchor and alias, and scalars are resolved
        // on load, so these nodes never reach the conversion. One arm, one
        // fail-closed error, if a future loader ever hands one over.
        Yaml::Alias(_) | Yaml::Representation(..) | Yaml::BadValue => Err(OntologyError::Syntax {
            syntax: DocumentFormat::Yaml,
            message: "unresolvable node (loader invariant violated)".to_owned(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syntax_errors_name_the_format_in_uppercase() {
        let yaml = parse_document_value(b"").unwrap_err();
        assert!(matches!(
            yaml,
            OntologyError::Syntax {
                syntax: DocumentFormat::Yaml,
                ..
            }
        ));
        assert!(yaml.to_string().contains("(YAML)"), "{yaml}");
        assert_eq!(DocumentFormat::Json.to_string(), "JSON");
    }

    #[test]
    fn json_depth_is_typed_at_the_limit() {
        let nest = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
        let document = nest(127);
        let ok = parse_document_value(document.as_bytes());
        assert!(ok.is_ok(), "{ok:?}");
        let err = parse_document_value(nest(128).as_bytes()).unwrap_err();
        assert!(matches!(err, OntologyError::NestingTooDeep { limit: 128 }));
        // Brackets inside strings do not count.
        let s = format!("[\"{}\"]", "[".repeat(500));
        assert!(parse_document_value(s.as_bytes()).is_ok());
    }

    #[test]
    fn json_scan_state_transitions_cover_outside_string_and_escape() {
        let scan = JsonDepthScan::new().step(b'\\').unwrap();
        assert_eq!(
            scan,
            JsonDepthScan {
                state: JsonScanState::Outside,
                depth: 0,
            }
        );

        let scan = scan.step(b']').unwrap();
        assert_eq!(
            scan,
            JsonDepthScan {
                state: JsonScanState::Outside,
                depth: 0,
            }
        );

        let scan = scan.step(b'{').unwrap();
        assert_eq!(
            scan,
            JsonDepthScan {
                state: JsonScanState::Outside,
                depth: 1,
            }
        );

        let scan = scan.step(b'"').unwrap();
        assert_eq!(
            scan,
            JsonDepthScan {
                state: JsonScanState::InString,
                depth: 1,
            }
        );

        for b in *b"[{]}x" {
            assert_eq!(scan.step(b).unwrap(), scan);
        }

        let scan = scan.step(b'\\').unwrap();
        assert_eq!(
            scan,
            JsonDepthScan {
                state: JsonScanState::InStringEscaped,
                depth: 1,
            }
        );

        let scan = scan.step(b'"').unwrap();
        assert_eq!(
            scan,
            JsonDepthScan {
                state: JsonScanState::InString,
                depth: 1,
            }
        );

        let scan = scan.step(b'\\').unwrap().step(b'\\').unwrap();
        assert_eq!(
            scan,
            JsonDepthScan {
                state: JsonScanState::InString,
                depth: 1,
            }
        );

        let scan = scan.step(b'"').unwrap();
        assert_eq!(
            scan,
            JsonDepthScan {
                state: JsonScanState::Outside,
                depth: 1,
            }
        );

        let scan = scan.step(b'}').unwrap();
        assert_eq!(scan, JsonDepthScan::new());
    }

    #[test]
    fn json_scan_state_depth_error_at_limit() {
        let scan = JsonDepthScan {
            state: JsonScanState::Outside,
            depth: MAX_DOCUMENT_DEPTH - 2,
        };
        let scan = scan.step(b'[').unwrap();
        assert_eq!(
            scan,
            JsonDepthScan {
                state: JsonScanState::Outside,
                depth: MAX_DOCUMENT_DEPTH - 1,
            }
        );

        let err = scan.step(b'{').unwrap_err();
        assert!(matches!(
            err,
            OntologyError::NestingTooDeep {
                limit: MAX_DOCUMENT_DEPTH
            }
        ));
    }

    #[test]
    fn json_depth_screen_handles_escapes_and_malformed_edge_cases() {
        let escaped_quote_then_brackets = format!("[\"\\\"{}\"]", "[".repeat(500));
        assert!(parse_document_value(escaped_quote_then_brackets.as_bytes()).is_ok());

        let inner_limit = MAX_DOCUMENT_DEPTH - 1;
        let escaped_backslash_closes_string = format!(
            "[\"\\\\\",{}1{}]",
            "[".repeat(inner_limit),
            "]".repeat(inner_limit)
        );
        let err = parse_document_value(escaped_backslash_closes_string.as_bytes()).unwrap_err();
        assert!(matches!(
            err,
            OntologyError::NestingTooDeep {
                limit: MAX_DOCUMENT_DEPTH
            }
        ));

        let sibling_depth = MAX_DOCUMENT_DEPTH - 2;
        let sibling_deep = format!(
            "[{}1{},{}1{}]",
            "[".repeat(sibling_depth),
            "]".repeat(sibling_depth),
            "{\"a\":".repeat(sibling_depth),
            "}".repeat(sibling_depth)
        );
        assert!(parse_document_value(sibling_deep.as_bytes()).is_ok());

        assert!(screen_json_depth("\"unterminated\\").is_ok());
        assert!(screen_json_depth("]]]").is_ok());
        assert!(matches!(
            screen_json_depth(&format!("]]]{}", "[".repeat(MAX_DOCUMENT_DEPTH))),
            Err(OntologyError::NestingTooDeep {
                limit: MAX_DOCUMENT_DEPTH
            })
        ));
    }
}
