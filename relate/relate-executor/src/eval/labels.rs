//! Dynamic label/property-key evaluation and label-expression matching.

use std::collections::{BTreeMap, HashSet};

use relate_core::{Error, Result, Value};
use relate_ir::{DynamicLabelQuantifier, Expr, LabelExpr};

use crate::overlay::ExecGraph;
use crate::row::Row;

use super::eval;

pub(crate) fn dynamic_property_key(value: Value) -> Result<String> {
    // The type and token-name rule lives in `relate-core::dynamic`, the
    // one module the front's compile-time fold shares (LABS-709).
    relate_core::dynamic_property_key(&value).map_err(Error::from)
}

pub(crate) fn dynamic_label_names(
    graph: &ExecGraph<'_>,
    row: &Row,
    params: &BTreeMap<String, Value>,
    expr: &Expr,
) -> Result<Vec<String>> {
    let value = eval(graph, row, expr, params)?;
    // Same shared rule as `dynamic_property_key` (STRING or LIST<STRING>,
    // non-empty, NUL-free), reused rather than restated.
    relate_core::dynamic_label_names(&value).map_err(Error::from)
}

pub(crate) fn label_expr_matches(
    graph: &ExecGraph<'_>,
    row: &Row,
    params: &BTreeMap<String, Value>,
    expr: &LabelExpr,
    labels: &[impl AsRef<str>],
    is_rel: bool,
) -> Result<bool> {
    Ok(match expr {
        LabelExpr::Label(name) => labels.iter().any(|label| name == label.as_ref()),
        LabelExpr::Wildcard => is_rel || !labels.is_empty(),
        LabelExpr::Dynamic { expr, quantifier } => {
            let names = dynamic_label_names(graph, row, params, expr)?;
            match quantifier {
                DynamicLabelQuantifier::Any => names
                    .iter()
                    .any(|name| labels.iter().any(|label| label.as_ref() == name.as_str())),
                DynamicLabelQuantifier::Default | DynamicLabelQuantifier::All => names
                    .iter()
                    .all(|name| labels.iter().any(|label| label.as_ref() == name.as_str())),
            }
        }
        LabelExpr::Not(inner) => !label_expr_matches(graph, row, params, inner, labels, is_rel)?,
        LabelExpr::And(items) => {
            let mut matched = true;
            for item in items {
                if !label_expr_matches(graph, row, params, item, labels, is_rel)? {
                    matched = false;
                    break;
                }
            }
            matched
        }
        LabelExpr::Or(items) => {
            let mut matched = false;
            for item in items {
                if label_expr_matches(graph, row, params, item, labels, is_rel)? {
                    matched = true;
                    break;
                }
            }
            matched
        }
    })
}

/// The two write positions a label list resolves in — a CREATE/MERGE
/// pattern's label expression and a SET/REMOVE label list — owning
/// everything the positions differ by in one table
/// ([`WriteLabelForm::rules`]): whether conjunctions belong to the
/// grammar, and the two authored rejection texts.
#[derive(Clone, Copy)]
pub(crate) enum WriteLabelForm {
    /// A CREATE/MERGE pattern's label expression: conjunctions allowed.
    CreateMerge,
    /// A SET/REMOVE label list: flat atoms by the parser's own contract
    /// (see `SetItem::labels`).
    SetRemove,
}

/// What one [`WriteLabelForm`] decides, read from the one table — the
/// conjunction arm of [`resolve_label_list`]'s walk and the two
/// rejection texts — so the positions can never disagree.
struct WriteLabelRules {
    /// Whether `And` is part of the position's grammar (recursed into)
    /// or an unsupported shape (rejected with `shape_err`).
    conjunctions: bool,
    /// The `$any()` quantifier's rejection text.
    any_err: &'static str,
    /// The unsupported-shape rejection text.
    shape_err: &'static str,
}

impl WriteLabelForm {
    /// The one match over the position vocabulary.
    fn rules(self) -> WriteLabelRules {
        match self {
            WriteLabelForm::CreateMerge => WriteLabelRules {
                conjunctions: true,
                any_err: "InvalidLabelExpression: $any() is not allowed in CREATE/MERGE",
                shape_err: "InvalidLabelExpression: CREATE/MERGE only supports conjunctions",
            },
            WriteLabelForm::SetRemove => WriteLabelRules {
                conjunctions: false,
                any_err: "InvalidLabelExpression: $any() is not allowed in SET/REMOVE",
                shape_err:
                    "InvalidLabelExpression: SET/REMOVE only supports plain or dynamic labels",
            },
        }
    }
}

/// The one label-list resolver every write position shares
/// (stellar F-2-2: the creation and SET/REMOVE halves were two copies of
/// one leaf policy): a static atom pushes its name, a dynamic atom
/// resolves through the shared dynamic-label rule, a conjunction recurses
/// where the position's grammar admits it, and `$any()` plus every
/// unsupported shape fails with the position's authored texts. The
/// collected list dedups in first-occurrence order.
pub(crate) fn resolve_label_list<'a>(
    graph: &ExecGraph<'_>,
    row: &Row,
    params: &BTreeMap<String, Value>,
    items: impl IntoIterator<Item = &'a LabelExpr>,
    form: WriteLabelForm,
) -> Result<Vec<String>> {
    let rules = form.rules();
    let mut labels = Vec::new();
    for item in items {
        rules.append(graph, row, params, item, &mut labels)?;
    }
    let mut seen = HashSet::new();
    labels.retain(|label| seen.insert(label.clone()));
    Ok(labels)
}

impl WriteLabelRules {
    /// The leaf walk: one item of one position's list into `out`.
    fn append(
        &self,
        graph: &ExecGraph<'_>,
        row: &Row,
        params: &BTreeMap<String, Value>,
        expr: &LabelExpr,
        out: &mut Vec<String>,
    ) -> Result<()> {
        match expr {
            LabelExpr::Label(name) => out.push(name.to_string()),
            LabelExpr::And(items) if self.conjunctions => {
                for item in items {
                    self.append(graph, row, params, item, out)?;
                }
            }
            LabelExpr::Dynamic { expr, quantifier } => {
                if *quantifier == DynamicLabelQuantifier::Any {
                    // The backstop, not the authority: the front's
                    // battery rejects `$any()` for SET/REMOVE before
                    // lowering (validate_set_remove_label_no_any —
                    // row-independent, live 2026.10 rejects at parse
                    // time), so a lowered write never carries it; this
                    // arm only fails loud if that guarantee is ever
                    // bypassed.
                    return Err(Error::semantic(self.any_err));
                }
                out.extend(dynamic_label_names(graph, row, params, expr)?);
            }
            _ => return Err(Error::semantic(self.shape_err)),
        }
        Ok(())
    }
}

/// A SET/REMOVE label list, resolved through the one shared
/// [`resolve_label_list`] (the flat-atom position: conjunctions are not
/// part of its grammar). The `$any()` arm of the shared walk is the
/// backstop — the front's battery owns the row-independent rule.
pub(crate) fn resolve_write_labels(
    graph: &ExecGraph<'_>,
    row: &Row,
    params: &BTreeMap<String, Value>,
    items: &[LabelExpr],
) -> Result<Vec<String>> {
    resolve_label_list(graph, row, params, items, WriteLabelForm::SetRemove)
}
