//! The structural expression renderer: the one front-side parser-AST →
//! text spelling for error sentences that quote what the user wrote
//! (ADR-0714's search-filter sentence and the grouping-element rejection
//! read it) — an AST-shaped helper beside `naming` and `search_spec`,
//! not a walker.

use relate_core::{escape_unsafe_output, quote_message};
use relate_model::identifier::{parameter_reference, quote_identifier_shaped};
use relate_model::value::float_text;
use relate_names::SmallName;
use relate_parser::{Expr, ExprKind, LiteralValue};

/// Render a parser-AST expression structurally, for error sentences that
/// quote what the user wrote. All-or-nothing: when any part of the term
/// is a shape the renderer does not model, the whole term renders as
/// `fallback` — the caller's named placeholder, never spliced into an
/// otherwise-real predicate. Covers the shapes a predicate term takes:
/// property accesses, variables, parameters (the one parameter spelling
/// that re-parses as itself), literals (a string as the one quoted
/// message term), lists, the boolean and comparison operators, string
/// matches, `IN`, `IS [NOT] NULL`, calls, subscripts and parentheses.
/// Every name and literal passes the output-safety escape, so nothing
/// the renderer quotes reaches a client surface raw.
pub(crate) fn structural_expr_text(expr: &Expr, fallback: &str) -> String {
    render_expr(expr).unwrap_or_else(|| fallback.to_string())
}

/// One name's sentence spelling: the canonical identifier quoting
/// ([`quote_identifier_shaped`] — plain-shaped bare, anything else
/// backtick-quoted, the spelling that re-parses as itself), with any
/// unsafe output character inside escaped visibly — the output-safety
/// escape every client surface shares.
fn escaped_name(text: &str) -> String {
    escape_unsafe_output(&quote_identifier_shaped(text))
}

fn name_text(name: &SmallName) -> String {
    name.with_str(escaped_name)
}

fn not_prefix(negated: bool) -> &'static str {
    if negated {
        "NOT "
    } else {
        ""
    }
}

/// The term's structural spelling, `None` when any part of it is a shape
/// the renderer does not model.
fn render_expr(expr: &Expr) -> Option<String> {
    Some(match &expr.kind {
        ExprKind::Property(property) => match &property.key {
            relate_parser::PropertyKey::Static(name) => {
                format!("{}.{}", render_expr(&property.expr)?, name_text(name))
            }
            relate_parser::PropertyKey::Dynamic(key) => {
                format!("{}[{}]", render_expr(&property.expr)?, render_expr(key)?)
            }
        },
        ExprKind::Variable(name) => name_text(name),
        ExprKind::Parameter(parameter) => escape_unsafe_output(&parameter_reference(parameter)),
        ExprKind::Binary(binary) => format!(
            "{} {} {}",
            render_expr(&binary.left)?,
            binary.op,
            render_expr(&binary.right)?
        ),
        ExprKind::Comparison(comparison) => format!(
            "{} {} {}",
            render_expr(&comparison.left)?,
            comparison.op,
            render_expr(&comparison.right)?
        ),
        ExprKind::ChronologicalCompare(cc) => format!(
            "{} IS {}{} {}",
            render_expr(&cc.left)?,
            not_prefix(cc.negated),
            cc.op.as_str(),
            render_expr(&cc.right)?
        ),
        ExprKind::StringMatch(match_expr) => format!(
            "{} {} {}",
            render_expr(&match_expr.left)?,
            match_expr.op,
            render_expr(&match_expr.right)?
        ),
        ExprKind::In(in_expr) => format!(
            "{} IN {}",
            render_expr(&in_expr.expr)?,
            render_expr(&in_expr.list)?
        ),
        ExprKind::IsNull(is_null) => format!(
            "{} IS {}NULL",
            render_expr(&is_null.expr)?,
            not_prefix(is_null.negated)
        ),
        ExprKind::Unary(unary) => format!("{} {}", unary.op, render_expr(&unary.expr)?),
        ExprKind::Paren(inner) => format!("({})", render_expr(inner)?),
        ExprKind::FunctionCall(call) => {
            let args = call
                .args
                .iter()
                .map(render_expr)
                .collect::<Option<Vec<_>>>()?;
            format!(
                "{}({}{})",
                call.name.with_str(escaped_name),
                if call.distinct { "DISTINCT " } else { "" },
                args.join(", ")
            )
        }
        ExprKind::Subscript(sub) => {
            let base = render_expr(&sub.expr)?;
            match &sub.kind {
                relate_parser::SubscriptKind::Slice { from, to } => {
                    let from = match from {
                        Some(from) => render_expr(from)?,
                        None => String::new(),
                    };
                    let to = match to {
                        Some(to) => render_expr(to)?,
                        None => String::new(),
                    };
                    format!("{base}[{from}..{to}]")
                }
                relate_parser::SubscriptKind::Index(index) => {
                    format!("{base}[{}]", render_expr(index)?)
                }
            }
        }
        ExprKind::Literal(LiteralValue::Null) => "null".to_string(),
        ExprKind::Literal(LiteralValue::Bool(value)) => value.to_string(),
        ExprKind::Literal(LiteralValue::Integer(value)) => value.to_string(),
        ExprKind::Literal(LiteralValue::Float(value)) => float_text(*value),
        // A string literal is the one quoted message term: the
        // output-safety escape plus the frame's own two, wrapped —
        // control characters and quotes render inert, printable text
        // passes through.
        ExprKind::Literal(LiteralValue::String(value)) => quote_message(value),
        ExprKind::List(items) => {
            let items = items.iter().map(render_expr).collect::<Option<Vec<_>>>()?;
            format!("[{}]", items.join(", "))
        }
        _ => return None,
    })
}
