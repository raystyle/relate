use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::rc::Rc;

use relate_markdown::yaml_scalar::{resolve_plain, Context, Forms, Plain};
use relate_model::folder_codec::CodecError;
use saphyr_parser::{Event, Parser, ScalarStyle};

use super::{context_for_flow, Anchor, Kind, MapEntry, Node, Origin, Scalar, View};
use crate::text::{block_indicators, line_end};

const MAX_DEPTH: usize = 256;
const MIN_NODE_BUDGET: usize = 1_000_000;

struct Frame {
    flow: bool,
    start: usize,
    body: usize,
    anchor: Option<Anchor>,
    size: usize,
    content: Content,
}

enum Content {
    Seq(Vec<Rc<Node>>),
    Map {
        entries: Vec<MapEntry>,
        key: Option<Rc<Node>>,
        seen: HashSet<Rc<str>>,
    },
}

struct Defined {
    anchor: Anchor,
    node: Rc<Node>,
    size: usize,
}

pub fn parse(path: &str, text: &str) -> Result<Node, CodecError> {
    let bytes = char_byte_offsets(text);
    let byte = |index: usize| bytes.as_ref().map_or(index, |table| table[index]);
    let mut builder = Builder {
        path,
        text,
        budget: MIN_NODE_BUDGET.max(text.len().saturating_mul(10)),
        anchors: HashMap::new(),
        state: ParseState::BeforeDoc,
    };
    for event in Parser::new_from_str(text) {
        let (event, span) = event.map_err(|e| {
            builder.malformed(format!(
                "invalid YAML at line {}: {}",
                e.marker().line(),
                e.info()
            ))
        })?;
        builder.event(event, byte(span.start.index()), byte(span.end.index()))?;
    }
    builder.finish()
}

enum ParseState {
    BeforeDoc,
    Open(Vec<Frame>),
    Complete(Rc<Node>),
}

struct Builder<'t> {
    path: &'t str,
    text: &'t str,
    budget: usize,
    anchors: HashMap<usize, Defined>,
    state: ParseState,
}

impl Builder<'_> {
    fn malformed(&self, detail: impl std::fmt::Display) -> CodecError {
        malformed(self.path, detail)
    }

    fn context(&self) -> Context {
        let in_flow = matches!(
            &self.state,
            ParseState::Open(stack) if stack.last().is_some_and(|frame| frame.flow)
        );
        context_for_flow(in_flow)
    }

    fn open_stack(&mut self, before_doc: &str) -> Result<&mut Vec<Frame>, CodecError> {
        match &mut self.state {
            ParseState::Open(stack) => Ok(stack),
            ParseState::BeforeDoc => Err(malformed(self.path, before_doc)),
            ParseState::Complete(_) => {
                Err(malformed(self.path, "holds more than one YAML document"))
            }
        }
    }

    fn event(&mut self, event: Event, start: usize, end: usize) -> Result<(), CodecError> {
        let (node, size) = match event {
            Event::DocumentStart(_) => {
                return match self.state {
                    ParseState::BeforeDoc => {
                        self.state = ParseState::Open(Vec::new());
                        Ok(())
                    }
                    ParseState::Open(_) | ParseState::Complete(_) => {
                        Err(self.malformed("holds more than one YAML document"))
                    }
                };
            }
            Event::Scalar(value, style, anchor, tag) => (
                self.scalar(&value, style, anchor, tag.is_some(), start, end)?,
                1,
            ),
            Event::Alias(id) => self.alias(id, start, end)?,
            Event::SequenceStart(anchor, tag) => {
                return self.open(start, end, anchor, tag.is_some(), Content::Seq(Vec::new()));
            }
            Event::MappingStart(anchor, tag) => {
                let content = Content::Map {
                    entries: Vec::new(),
                    key: None,
                    seen: HashSet::new(),
                };
                return self.open(start, end, anchor, tag.is_some(), content);
            }
            Event::SequenceEnd | Event::MappingEnd => self.close(end)?,
            Event::StreamStart | Event::StreamEnd | Event::DocumentEnd | Event::Nothing => {
                return Ok(())
            }
        };
        self.attach(node, size)
    }

    fn scalar(
        &mut self,
        value: &str,
        style: ScalarStyle,
        anchor: usize,
        tagged: bool,
        start: usize,
        end: usize,
    ) -> Result<Rc<Node>, CodecError> {
        let text = self.text;
        let (body, anchor) = properties(text, start, end, AnchorScan::from_id(anchor), tagged);
        let end = match style {
            ScalarStyle::Literal | ScalarStyle::Folded => block_end(text, body, end),
            ScalarStyle::SingleQuoted | ScalarStyle::DoubleQuoted => quoted_end(text, body, end),
            ScalarStyle::Plain => end,
        };
        let resolved = match style {
            ScalarStyle::Plain if !tagged => {
                resolve_plain(value, Forms::Extended).map_err(|e| self.malformed(e))?
            }
            _ => Plain::Str,
        };
        let node = Rc::new(Node {
            start,
            end,
            body,
            context: self.context(),
            origin: Origin::Written {
                anchor: anchor.into_anchor(self.path)?,
                kind: Kind::Scalar(Scalar::new(value.into(), style, resolved)),
            },
        });
        self.remember(&node, 1);
        Ok(node)
    }

    fn alias(&self, id: usize, start: usize, end: usize) -> Result<(Rc<Node>, usize), CodecError> {
        let defined = self
            .anchors
            .get(&id)
            .ok_or_else(|| self.malformed(format!("alias to an unknown anchor ({id})")))?;
        let anchor = defined.anchor.clone();
        anchor.add_ref();
        let node = Node {
            start,
            end,
            body: start,
            context: self.context(),
            origin: Origin::Alias {
                anchor,
                view: View::of(&defined.node),
            },
        };
        Ok((Rc::new(node), defined.size))
    }

    fn open(
        &mut self,
        start: usize,
        token_end: usize,
        anchor: usize,
        tagged: bool,
        content: Content,
    ) -> Result<(), CodecError> {
        let (path, text) = (self.path, self.text);
        let stack = self.open_stack("collection opened before document start")?;
        if stack.len() >= MAX_DEPTH {
            return Err(malformed(
                path,
                format!("nests deeper than {MAX_DEPTH} levels"),
            ));
        }
        let (body, anchor) =
            properties(text, start, text.len(), AnchorScan::from_id(anchor), tagged);
        let frame = Frame {
            flow: opens_flow(token_end, body),
            start,
            body,
            anchor: anchor.into_anchor(path)?,
            size: 1,
            content,
        };
        stack.push(frame);
        Ok(())
    }

    fn close(&mut self, end_token: usize) -> Result<(Rc<Node>, usize), CodecError> {
        let frame = match &mut self.state {
            ParseState::Open(stack) => stack.pop(),
            ParseState::BeforeDoc | ParseState::Complete(_) => None,
        };
        let Some(Frame {
            flow,
            start,
            body,
            anchor,
            size,
            content,
        }) = frame
        else {
            return Err(self.malformed("unexpected collection end"));
        };
        let context = self.context();
        let (kind, end) = match content {
            Content::Seq(items) => {
                let end = if flow {
                    let from = items.last().map_or(body + 1, |n| n.end);
                    flow_end(self.text, from, end_token)
                } else {
                    items.iter().map(|n| n.end).max().unwrap_or(start)
                };
                (Kind::Seq { flow, items }, end)
            }
            Content::Map {
                entries, key: None, ..
            } => {
                let end = if flow {
                    let from = entries
                        .last()
                        .map_or(body + 1, |e| e.key.end.max(e.value.end));
                    flow_end(self.text, from, end_token)
                } else {
                    entries.iter().map(|e| e.value.end).max().unwrap_or(start)
                };
                (Kind::Map { flow, entries }, end)
            }
            Content::Map { key: Some(_), .. } => {
                return Err(self.malformed("a mapping key has no value"));
            }
        };
        let node = Rc::new(Node {
            start,
            end,
            body,
            context,
            origin: Origin::Written { anchor, kind },
        });
        self.remember(&node, size);
        Ok((node, size))
    }

    fn remember(&mut self, node: &Rc<Node>, size: usize) {
        if let Origin::Written {
            anchor: Some(anchor),
            ..
        } = &node.origin
        {
            let defined = Defined {
                anchor: anchor.clone(),
                node: Rc::clone(node),
                size,
            };
            self.anchors.insert(anchor.id, defined);
        }
    }

    fn attach(&mut self, node: Rc<Node>, size: usize) -> Result<(), CodecError> {
        let (path, budget) = (self.path, self.budget);
        let stack = self.open_stack("value appeared before document start")?;
        let Some(frame) = stack.last_mut() else {
            self.state = ParseState::Complete(node);
            return Ok(());
        };
        frame.size = frame.size.saturating_add(size);
        if frame.size > budget {
            return Err(malformed(
                path,
                format!("expands to more than {budget} nodes through its aliases"),
            ));
        }
        match &mut frame.content {
            Content::Seq(items) => items.push(node),
            Content::Map { entries, key, seen } => match key.take() {
                Some(key) => entries.push(MapEntry { key, value: node }),
                None => {
                    if let Some(name) = node.scalar() {
                        if !seen.insert(name.into()) {
                            let detail = format!("key '{name}' appears more than once");
                            return Err(malformed(path, detail));
                        }
                    }
                    *key = Some(node);
                }
            },
        }
        Ok(())
    }

    fn finish(self) -> Result<Node, CodecError> {
        let Builder {
            path,
            state,
            anchors,
            ..
        } = self;
        drop(anchors);
        match state {
            ParseState::Complete(root) => {
                Rc::try_unwrap(root).map_err(|_| malformed(path, "an alias refers to the root"))
            }
            ParseState::Open(stack) if !stack.is_empty() => {
                Err(malformed(path, "has an unclosed collection"))
            }
            ParseState::BeforeDoc | ParseState::Open(_) => Err(malformed(path, "is empty")),
        }
    }
}

/// A flow collection's start token covers its opening `[` or `{` past
/// `body`; a block collection's covers its properties at most.
fn opens_flow(token_end: usize, body: usize) -> bool {
    token_end > body
}

fn malformed(path: &str, detail: impl std::fmt::Display) -> CodecError {
    CodecError::malformed(format!("{path}: {detail}"))
}

#[derive(Debug, PartialEq, Eq)]
enum AnchorScan {
    Absent,
    Pending(NonZeroUsize),
    Found { id: NonZeroUsize, name: String },
}

impl AnchorScan {
    fn from_id(id: usize) -> Self {
        NonZeroUsize::new(id).map_or(Self::Absent, Self::Pending)
    }

    fn into_anchor(self, path: &str) -> Result<Option<Anchor>, CodecError> {
        match self {
            Self::Absent => Ok(None),
            Self::Pending(id) => Err(malformed(
                path,
                format!("an anchored node's properties name no anchor ({id})"),
            )),
            Self::Found { id, name } => Ok(Some(Anchor::new(id.get(), name.into()))),
        }
    }
}

fn properties(
    text: &str,
    start: usize,
    end: usize,
    mut anchor: AnchorScan,
    mut tagged: bool,
) -> (usize, AnchorScan) {
    let bytes = text.as_bytes();
    let token_end = |mut i: usize| {
        while i < bytes.len()
            && !matches!(
                bytes[i],
                b' ' | b'\t' | b'\r' | b'\n' | b',' | b'[' | b']' | b'{' | b'}'
            )
        {
            i += 1;
        }
        i
    };
    let mut at = start;
    loop {
        match (bytes.get(at), &anchor, tagged) {
            (Some(b'&'), AnchorScan::Pending(id), _) => {
                let to = token_end(at);
                anchor = AnchorScan::Found {
                    id: *id,
                    name: text[at + 1..to].to_string(),
                };
                at = to;
            }
            (Some(b'!'), _, true) => {
                tagged = false;
                at = token_end(at);
            }
            _ => return (at, anchor),
        }
        while at < end {
            match bytes[at] {
                b' ' | b'\t' | b'\r' | b'\n' => at += 1,
                b'#' => at = line_end(text, at).min(end),
                _ => break,
            }
        }
    }
}

fn char_byte_offsets(text: &str) -> Option<Vec<usize>> {
    if text.is_ascii() {
        return None;
    }
    let mut table: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    table.push(text.len());
    Some(table)
}

fn flow_end(text: &str, from: usize, end_token: usize) -> usize {
    let bytes = text.as_bytes();
    let mut i = from;
    while i < end_token {
        match bytes[i] {
            b']' | b'}' => return i + 1,
            b'#' => i = line_end(text, i),
            _ => i += 1,
        }
    }
    end_token
}

fn quoted_end(text: &str, start: usize, end: usize) -> usize {
    let bytes = text.as_bytes();
    let quote = bytes[start];
    let mut i = start + 1;
    while i < end {
        match bytes[i] {
            b'\\' if quote == b'"' => i += 2,
            b'\'' if quote == b'\'' && bytes.get(i + 1) == Some(&b'\'') => i += 2,
            c if c == quote => return i + 1,
            _ => i += 1,
        }
    }
    end
}

fn block_end(text: &str, start: usize, end: usize) -> usize {
    let region = &text[start..end];
    if block_indicators(region).contains('+') {
        return region.rfind('\n').map_or(end, |i| start + i + 1);
    }
    let mut content_end = start;
    let mut offset = start;
    for line in region.split_inclusive('\n') {
        if !line.trim().is_empty() {
            content_end = offset + line.len();
        }
        offset += line.len();
    }
    content_end
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use relate_model::folder_codec::CodecErrorKind;

    use super::*;

    fn builder<'t>(text: &'t str) -> Builder<'t> {
        Builder {
            path: "t.yml",
            text,
            budget: MIN_NODE_BUDGET,
            anchors: HashMap::new(),
            state: ParseState::BeforeDoc,
        }
    }

    #[test]
    fn parse_state_transitions_reject_out_of_phase_events() {
        let err = builder("").finish().unwrap_err();
        assert_eq!(err.kind, CodecErrorKind::Malformed);
        assert!(err.message.contains("is empty"), "{err}");

        let mut b = builder("x");
        let err = b
            .event(
                Event::Scalar(Cow::Borrowed("x"), ScalarStyle::Plain, 0, None),
                0,
                1,
            )
            .unwrap_err();
        assert!(err.message.contains("before document start"), "{err}");

        let mut b = builder("a: 1");
        let err = b.event(Event::MappingStart(0, None), 0, 0).unwrap_err();
        assert!(err.message.contains("before document start"), "{err}");

        let mut b = builder("]");
        let err = b.event(Event::SequenceEnd, 0, 1).unwrap_err();
        assert!(err.message.contains("unexpected collection end"), "{err}");

        let mut b = builder("---\n");
        b.event(Event::DocumentStart(true), 0, 3).unwrap();
        let err = b.finish().unwrap_err();
        assert!(err.message.contains("is empty"), "{err}");

        let mut b = builder("a: 1");
        b.event(Event::DocumentStart(false), 0, 0).unwrap();
        b.event(Event::MappingStart(0, None), 0, 0).unwrap();
        let err = b.finish().unwrap_err();
        assert!(err.message.contains("unclosed collection"), "{err}");

        let mut b = builder("---\n---\n");
        b.event(Event::DocumentStart(true), 0, 3).unwrap();
        let err = b.event(Event::DocumentStart(true), 4, 7).unwrap_err();
        assert!(
            err.message.contains("holds more than one YAML document"),
            "{err}"
        );

        let mut b = builder("x");
        b.event(Event::DocumentStart(false), 0, 0).unwrap();
        b.event(
            Event::Scalar(Cow::Borrowed("x"), ScalarStyle::Plain, 0, None),
            0,
            1,
        )
        .unwrap();
        assert!(matches!(b.state, ParseState::Complete(_)));
        let err = b.event(Event::DocumentStart(true), 1, 1).unwrap_err();
        assert!(
            err.message.contains("holds more than one YAML document"),
            "{err}"
        );
        let err = b
            .event(
                Event::Scalar(Cow::Borrowed("y"), ScalarStyle::Plain, 0, None),
                0,
                1,
            )
            .unwrap_err();
        assert!(
            err.message.contains("holds more than one YAML document"),
            "{err}"
        );
        let err = b.event(Event::MappingStart(0, None), 0, 0).unwrap_err();
        assert!(
            err.message.contains("holds more than one YAML document"),
            "{err}"
        );
        let err = b.event(Event::MappingEnd, 0, 0).unwrap_err();
        assert!(err.message.contains("unexpected collection end"), "{err}");

        let mut b = builder("k:");
        b.event(Event::DocumentStart(false), 0, 0).unwrap();
        b.event(Event::MappingStart(0, None), 0, 0).unwrap();
        b.event(
            Event::Scalar(Cow::Borrowed("k"), ScalarStyle::Plain, 0, None),
            0,
            1,
        )
        .unwrap();
        let err = b.event(Event::MappingEnd, 2, 2).unwrap_err();
        assert!(err.message.contains("a mapping key has no value"), "{err}");
    }

    #[test]
    fn opens_flow_distinguishes_flow_and_block_collection_starts() {
        assert!(!opens_flow(0, 0));
        assert!(opens_flow(1, 0));
        assert!(!parse("f", "a: 1\n").unwrap().is_flow());
        assert!(parse("f", "{a: 1}").unwrap().is_flow());
    }

    #[test]
    fn parse_state_valid_document_completes_and_finishes() {
        let text = "k: v";
        let mut b = builder(text);
        b.event(Event::DocumentStart(false), 0, 0).unwrap();
        assert!(matches!(b.state, ParseState::Open(ref s) if s.is_empty()));
        b.event(Event::MappingStart(0, None), 0, 0).unwrap();
        assert!(matches!(b.state, ParseState::Open(ref s) if s.len() == 1));
        b.event(
            Event::Scalar(Cow::Borrowed("k"), ScalarStyle::Plain, 0, None),
            0,
            1,
        )
        .unwrap();
        b.event(
            Event::Scalar(Cow::Borrowed("v"), ScalarStyle::Plain, 0, None),
            3,
            4,
        )
        .unwrap();
        b.event(Event::MappingEnd, 4, 4).unwrap();
        assert!(matches!(b.state, ParseState::Complete(_)));
        let root = b.finish().unwrap();
        assert_eq!(root.get("k").and_then(Node::scalar), Some("v"));
    }

    #[test]
    fn anchor_scan_transitions_and_property_orders() {
        let id = NonZeroUsize::new(7).unwrap();

        let (at, scan) = properties("&foo bar", 0, 8, AnchorScan::from_id(0), false);
        assert_eq!(at, 0);
        assert_eq!(scan, AnchorScan::Absent);
        assert!(scan.into_anchor("t.yml").unwrap().is_none());

        let (at, scan) = properties("&foo bar", 0, 8, AnchorScan::from_id(7), false);
        assert_eq!(at, 5);
        assert_eq!(
            scan,
            AnchorScan::Found {
                id,
                name: "foo".to_string(),
            }
        );
        let anchor = scan.into_anchor("t.yml").unwrap().unwrap();
        assert_eq!(anchor.id, 7);
        assert_eq!(&*anchor.name, "foo");

        let text = "&a # c1\n  !!str # c2\n  val";
        let (at, scan) = properties(text, 0, text.len(), AnchorScan::from_id(7), true);
        assert_eq!(&text[at..], "val");
        assert_eq!(
            scan,
            AnchorScan::Found {
                id,
                name: "a".to_string(),
            }
        );

        let text = "!!str # c1\n  &a # c2\n  val";
        let (at, scan) = properties(text, 0, text.len(), AnchorScan::from_id(7), true);
        assert_eq!(&text[at..], "val");
        assert_eq!(
            scan,
            AnchorScan::Found {
                id,
                name: "a".to_string(),
            }
        );

        let (at, scan) = properties("plain", 0, 5, AnchorScan::from_id(7), false);
        assert_eq!(at, 0);
        assert_eq!(scan, AnchorScan::Pending(id));
        let err = scan.into_anchor("t.yml").unwrap_err();
        assert_eq!(err.kind, CodecErrorKind::Malformed);
        assert!(err.message.contains("(7)"), "{err}");

        let text = "&a &b";
        let (at, scan) = properties(text, 0, text.len(), AnchorScan::from_id(7), false);
        assert_eq!(&text[at..], "&b");
        assert_eq!(
            scan,
            AnchorScan::Found {
                id,
                name: "a".to_string(),
            }
        );
    }
}
