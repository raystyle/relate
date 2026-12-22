//! The `.param` / `.params` dot commands (ADR-0944): set, list and clear
//! the session's query parameters from the shell. The grammar, the
//! engine-side evaluation and the listing live here; the dispatcher in
//! `session.rs` owns the parameter map and calls in.

use std::collections::BTreeMap;
use std::time::Duration;

use relate::{Connection, Value};
use relate_model::identifier::has_plain_identifier_shape;
use relate_model::CypherValue;

/// The usage line every malformed `.param` prints (exit 1).
pub(crate) const USAGE: &str =
    "Usage: .param {map} | .param NAME => expr | .param [list] | .param clear";

/// One parsed `.param` / `.params` line.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ParamCommand<'a> {
    /// Print the current parameters.
    List,
    /// Drop every parameter.
    Clear,
    /// Evaluate an expression and merge what it yields.
    Eval(Evaluation<'a>),
}

/// The two evaluating forms: the part of a command that reaches the engine.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Evaluation<'a> {
    /// A map expression whose entries are merged.
    Map(&'a str),
    /// One expression bound to `name`.
    Set { name: String, expr: &'a str },
}

/// Parse the text after the `.param` / `.params` word (the splitter has
/// already taken the dot command's own terminator). `None` is a usage
/// error.
pub(crate) fn parse(args: &str) -> Option<ParamCommand<'_>> {
    let args = args.trim();
    match args {
        "" | "list" => Some(ParamCommand::List),
        "clear" => Some(ParamCommand::Clear),
        _ if args.starts_with('{') => Some(ParamCommand::Eval(Evaluation::Map(args))),
        _ => {
            let (name, rest) = split_name(args)?;
            let expr = rest.trim_start().strip_prefix("=>")?.trim();
            (!expr.is_empty()).then_some(ParamCommand::Eval(Evaluation::Set { name, expr }))
        }
    }
}

/// A parameter name at the start of `text` and the text after it: a plain
/// identifier (the one shape the renderers write bare,
/// [`has_plain_identifier_shape`]) or a backtick-quoted name, a doubled
/// backtick standing for one. Any other name is written quoted.
fn split_name(text: &str) -> Option<(String, &str)> {
    if let Some(quoted) = text.strip_prefix('`') {
        let mut name = String::new();
        let mut chars = quoted.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            if c != '`' {
                name.push(c);
            } else if chars.next_if(|&(_, next)| next == '`').is_some() {
                name.push('`');
            } else {
                let rest = &quoted[at + 1..];
                return (!name.is_empty()).then_some((name, rest));
            }
        }
        return None;
    }
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(text.len());
    let name = &text[..end];
    has_plain_identifier_shape(name).then(|| (name.to_string(), &text[end..]))
}

/// The entries one evaluating `.param` adds to the set, evaluated before
/// any is merged: the contract of the evaluating forms (one value for the
/// name form, a map for the map form, never a graph entity) lives here
/// beside the grammar.
pub(crate) fn evaluate_entries(
    conn: &mut Connection,
    params: &BTreeMap<String, Value>,
    evaluation: &Evaluation<'_>,
    timeout: Option<Duration>,
) -> Result<Vec<(String, Value)>, String> {
    match evaluation {
        Evaluation::Set { name, expr } => {
            Ok(vec![(name.clone(), evaluate(conn, params, expr, timeout)?)])
        }
        Evaluation::Map(expr) => match evaluate(conn, params, expr, timeout)? {
            Value::Map(map) => Ok(map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()),
            _ => Err("the expression must be a map".into()),
        },
    }
}

/// Evaluate `expr` once, typed, with `params` in scope: the engine runs
/// `RETURN <expr> AS result` under the scoped read access mode
/// ([`Connection::with_read_only`]), inside the open transaction when
/// there is one, bounded by the session's statement budget. The answer
/// must be one row of one value that is plain data.
fn evaluate(
    conn: &mut Connection,
    params: &BTreeMap<String, Value>,
    expr: &str,
    timeout: Option<Duration>,
) -> Result<Value, String> {
    conn.set_statement_timeout(timeout.filter(|limit| !limit.is_zero()));
    // The newline keeps a trailing `//` comment in `expr` from swallowing
    // the alias.
    let query = format!("RETURN {expr}\nAS result");
    let result = conn.with_read_only(|c| c.query_with_params(&query, params.clone()));
    let mut rows = result.map_err(|e| e.to_string())?.rows;
    let value = match (rows.pop(), rows.is_empty()) {
        (Some(mut row), true) if row.len() == 1 => row.remove(0),
        _ => return Err("the expression must produce one value".into()),
    };
    // The formatter owns which values have a Cypher literal; the listing
    // must be able to write the value back, so a value without one is data
    // the set cannot hold.
    if !relate_formatter::is_cypher_scalar(&relate::value_to_cypher(&value)) {
        return Err("a value with no Cypher literal form is not a parameter value".into());
    }
    Ok(value)
}

/// The listing: one Cypher map literal on one line, sorted by name, from
/// the canonical re-parseable, output-safe literal (temporals in
/// constructor form, controls escaped in values and names); `{}` for an
/// empty set. Each value is crossed on its own into the map, so the
/// listing adds no nesting level to a deep one.
pub(crate) fn render(params: &BTreeMap<String, Value>) -> String {
    let entries = params
        .iter()
        .map(|(name, value)| (name.clone(), relate::value_to_cypher(value)))
        .collect();
    relate_formatter::cypher_literal(&CypherValue::Map(entries))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(name: &str, expr: &'static str) -> Option<ParamCommand<'static>> {
        Some(ParamCommand::Eval(Evaluation::Set {
            name: name.into(),
            expr,
        }))
    }

    #[test]
    fn the_four_forms_parse() {
        assert_eq!(parse(""), Some(ParamCommand::List));
        assert_eq!(parse(" list "), Some(ParamCommand::List));
        assert_eq!(parse("clear"), Some(ParamCommand::Clear));
        assert_eq!(
            parse("{a: 1}"),
            Some(ParamCommand::Eval(Evaluation::Map("{a: 1}")))
        );
        assert_eq!(parse("x => 1 + 2"), set("x", "1 + 2"));
        assert_eq!(parse("x=>1"), set("x", "1"));
        assert_eq!(parse("`odd name` => 'v'"), set("odd name", "'v'"));
        assert_eq!(parse("`a``b` => 1"), set("a`b", "1"));
        assert_eq!(parse("`naïve` => 1"), set("naïve", "1"));
    }

    #[test]
    fn every_other_shape_is_a_usage_error() {
        for bad in [
            "x",
            "x =>",
            "=> 1",
            "1x => 1",
            "x = 1",
            "`` => 1",
            "`open => 1",
            "clear all",
            "list x",
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn an_empty_set_lists_as_an_empty_map() {
        assert_eq!(render(&BTreeMap::new()), "{}");
    }

    #[test]
    fn the_listing_is_sorted_and_keeps_types() {
        let mut params = BTreeMap::new();
        params.insert("b".to_string(), Value::Int(1));
        params.insert("a".to_string(), Value::String("x".into()));
        params.insert("odd name".to_string(), Value::Bool(true));
        assert_eq!(render(&params), "{a: 'x', b: 1, `odd name`: true}");
    }
}
