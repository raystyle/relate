//! The Cypher map-literal subset a point cell uses, and the array splitter
//! that keeps a map's commas and braces out of the `;` delimiter (ADR-0972).

use std::sync::Arc;

use relate_core::{Value, ValueMap};

use super::CELL_SEPARATOR;

/// Split on the array delimiter at brace depth 0, outside single quotes.
pub(super) fn split_elements(text: &str) -> Vec<&str> {
    let (mut parts, mut start, mut depth, mut quoted) = (Vec::new(), 0, 0u32, false);
    for (at, c) in text.char_indices() {
        match c {
            '\'' => quoted = !quoted,
            '{' if !quoted => depth += 1,
            '}' if !quoted => depth = depth.saturating_sub(1),
            CELL_SEPARATOR if !quoted && depth == 0 => {
                parts.push(&text[start..at]);
                start = at + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// The Cypher map-literal subset a point cell uses: identifier keys, numeric
/// values (an integer keeps its integer type) and single-quoted strings.
/// Everything else is refused, so `null`, WKT and nested values never reach
/// the construction core.
pub(super) fn parse_map(text: &str) -> Result<ValueMap, String> {
    let mut cur = Cursor { rest: text.trim() };
    cur.expect('{')?;
    let mut map = ValueMap::new();
    if cur.eat('}') {
        return cur.finish(map);
    }
    loop {
        let key = cur.identifier()?;
        cur.expect(':')?;
        let value = cur.value()?;
        if map.insert(key.to_string(), value).is_some() {
            return Err(format!("key '{key}' is given twice"));
        }
        if cur.eat('}') {
            return cur.finish(map);
        }
        cur.expect(',')?;
    }
}

struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn skip_ws(&mut self) {
        self.rest = self.rest.trim_start();
    }

    fn eat(&mut self, c: char) -> bool {
        self.skip_ws();
        match self.rest.strip_prefix(c) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn expect(&mut self, c: char) -> Result<(), String> {
        if self.eat(c) {
            Ok(())
        } else {
            Err(format!("expected '{c}'{}", self.found()))
        }
    }

    /// The offending text, for an "expected …" message.
    fn found(&self) -> String {
        match self.rest.chars().next() {
            Some(c) => format!(" at '{c}'"),
            None => " at the end of the cell".to_string(),
        }
    }

    fn finish(mut self, map: ValueMap) -> Result<ValueMap, String> {
        self.skip_ws();
        if self.rest.is_empty() {
            Ok(map)
        } else {
            Err(format!("unexpected text after '}}'{}", self.found()))
        }
    }

    fn identifier(&mut self) -> Result<&'a str, String> {
        self.skip_ws();
        let end = self
            .rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(self.rest.len());
        let (key, rest) = self.rest.split_at(end);
        if key.is_empty() || key.starts_with(|c: char| c.is_ascii_digit()) {
            return Err(format!("expected a key name{}", self.found()));
        }
        self.rest = rest;
        Ok(key)
    }

    fn value(&mut self) -> Result<Value, String> {
        self.skip_ws();
        if let Some(rest) = self.rest.strip_prefix('\'') {
            let end = rest
                .find('\'')
                .ok_or_else(|| "a quoted string is not closed".to_string())?;
            self.rest = &rest[end + 1..];
            return Ok(Value::String(Arc::from(&rest[..end])));
        }
        let end = self
            .rest
            .find(|c: char| !(c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E')))
            .unwrap_or(self.rest.len());
        let (literal, rest) = self.rest.split_at(end);
        if literal.is_empty() {
            return Err(format!(
                "expected a number or a quoted string{}",
                self.found()
            ));
        }
        self.rest = rest;
        if literal.contains(['.', 'e', 'E']) {
            literal
                .parse::<f64>()
                .map(Value::Float)
                .map_err(|_| format!("'{literal}' is not a number"))
        } else {
            literal
                .parse::<i64>()
                .map(Value::Int)
                .map_err(|_| format!("'{literal}' is not an integer in range"))
        }
    }
}
