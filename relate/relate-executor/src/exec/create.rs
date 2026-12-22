//! `CREATE`/`MERGE` pattern materialization and property sanitization.

use std::collections::BTreeMap;

use relate_core::{Error, ErrorKind, NodeId, Path, RelId, Result, Value};
use relate_ir::{Direction, Expr, LabelExpr, NodePattern, PathPattern, PatternElement, RelPattern};
use relate_names::{NamedToken, SmallName};

use crate::eval::{eval, resolve_label_list, WriteLabelForm};
use crate::overlay::ExecGraph;
use crate::pattern_walk::PatternMapRole;
use crate::row::Row;

use super::pushdown::anon_name;
use crate::pattern_walk::pattern_props;

pub(crate) fn create_patterns(
    graph: &ExecGraph<'_>,
    row: &mut Row,
    patterns: &[PathPattern],
    params: &BTreeMap<String, Value>,
) -> Result<()> {
    for p in patterns {
        let mut node_ids: Vec<NodeId> = Vec::new();
        for np in &p.nodes {
            // A declaration (standalone, or a node that adds labels or
            // properties) takes the name fresh, shadowing an enclosing
            // binding — the `FOREACH` body's fresh scope (Neo4j
            // `ForeachAcceptance` "Shadow outer variable in CREATE/MERGE");
            // only a bare node beside a relationship references the existing
            // binding. The planner's binder reads the same predicate.
            let fresh = !p.node_reuses_binding(np);
            let id = create_or_bind_node(graph, row, np, fresh, params)?;
            node_ids.push(id);
        }
        let mut rel_ids = Vec::new();
        for (i, rp) in p.rels.iter().enumerate() {
            let start = node_ids[i];
            let end = node_ids[i + 1];
            rel_ids.push(create_rel(graph, row, rp, start, end, params)?);
        }
        if let Some(name) = &p.variable {
            let nodes: Vec<_> = node_ids
                .iter()
                .map(|id| graph.node(*id).expect("node just created by this CREATE"))
                .collect();
            let rels: Vec<_> = rel_ids
                .iter()
                .map(|id| graph.rel(*id).expect("rel just created by this CREATE"))
                .collect();
            row.insert(name.to_string(), Value::from_path(Path { nodes, rels }));
        }
    }
    Ok(())
}

pub(crate) fn resolve_create_patterns(
    graph: &ExecGraph<'_>,
    row: &Row,
    patterns: &[PathPattern],
    params: &BTreeMap<String, Value>,
) -> Result<Vec<PathPattern>> {
    let mut patterns = patterns.to_vec();
    for path in &mut patterns {
        for node in &mut path.nodes {
            if let Some(properties) = &node.properties {
                node.properties = Some(Expr::RuntimeValue(eval(graph, row, properties, params)?));
            }
            if let Some((labels, label_expr)) =
                resolve_element_names(graph, row, params, node.label_expr.as_ref())?
            {
                node.labels = labels;
                node.label_expr = Some(label_expr);
            }
        }
        for rel in &mut path.rels {
            if let Some(properties) = &rel.properties {
                rel.properties = Some(Expr::RuntimeValue(eval(graph, row, properties, params)?));
            }
            if let Some((types, type_expr)) =
                resolve_element_names(graph, row, params, rel.type_expr.as_ref())?
            {
                rel.types = types;
                rel.type_expr = Some(type_expr);
            }
        }
    }
    Ok(patterns)
}

/// The CREATE element's one name-vocabulary resolve-and-rebuild (F-1-9):
/// resolve a node's label (or a rel's type) expression once into the
/// interner-facing names, returning the classified name list plus the
/// rebuilt static conjunction — the block the node and rel loops of
/// [`resolve_create_patterns`] each spelled inline. `None` — an
/// element without an expression, or a resolution that names no
/// labels — leaves the element untouched: the constructor's one
/// empty-list decline is this boundary's single "no requirement"
/// answer for both.
fn resolve_element_names<K>(
    graph: &ExecGraph<'_>,
    row: &Row,
    params: &BTreeMap<String, Value>,
    expr: Option<&LabelExpr>,
) -> Result<Option<(Vec<NamedToken<K>>, LabelExpr)>> {
    let names = resolve_creation_labels(graph, row, params, expr)?;
    // The resolved (String, interner-facing) label list enters the IR
    // pattern's name fields here, classified once — strings interned
    // through the one bridge (`relate_names::intern_all`), the
    // requirement rebuilt through the one constructor, the retained
    // list derived through the one conversion every pairing reads.
    let names = relate_names::intern_all(&names);
    let Some(rebuilt) = LabelExpr::conjunction_of(names.iter().cloned()) else {
        return Ok(None);
    };
    let names: Vec<NamedToken<K>> = relate_names::unresolved_all(names);
    Ok(Some((names, rebuilt)))
}

pub(crate) fn patterns_have_graph_sensitive_expr(patterns: &[PathPattern]) -> bool {
    patterns.iter().any(|path| {
        path.nodes
            .iter()
            .any(|node| node.properties.as_ref().is_some_and(expr_graph_sensitive))
            || path
                .rels
                .iter()
                .any(|rel| rel.properties.as_ref().is_some_and(expr_graph_sensitive))
    })
}

pub(crate) fn expr_graph_sensitive(expr: &Expr) -> bool {
    // `is_scope_bearing` owns the vocabulary (pattern-carrying and
    // subquery forms); consulting it keeps this walk from re-listing the
    // variants a future `Expr` addition would silently miss.
    expr.any(&mut |e| e.is_scope_bearing())
}

/// A CREATE/MERGE pattern's label expression, resolved through the one
/// shared label-list resolver ([`resolve_label_list`]) — the
/// conjunctions-allowed position. The `$any()` arm is the backstop: the
/// front's battery (`validate_dynamic_label_no_any`) owns the
/// row-independent rule.
pub(crate) fn resolve_creation_labels(
    graph: &ExecGraph<'_>,
    row: &Row,
    params: &BTreeMap<String, Value>,
    expr: Option<&LabelExpr>,
) -> Result<Vec<String>> {
    resolve_label_list(graph, row, params, expr, WriteLabelForm::CreateMerge)
}

/// The pattern MERGE matches (and null-checks) against: a property-map
/// entry that is a pure self-reference to the element's own variable
/// (`MERGE (a {prop: a.prop})`, the deprecated form `MergeAcceptance` [6]
/// pins) is a tautology for every candidate — the candidate's own value on
/// both sides — so it is dropped from the match constraint. The original
/// pattern still drives the create path, where the same self-reference has
/// no entity to read and fails closed with `UndefinedVariable`.
///
/// Both pattern views are reduced in lockstep: `nodes`/`rels` and the
/// lossless `elements` sequence (MERGE rejects quantified elements, so the
/// elements are the same alternating node/relationship shapes).
pub(crate) fn merge_match_pattern(pattern: &PathPattern) -> PathPattern {
    let mut reduced = pattern.clone();
    for np in &mut reduced.nodes {
        np.properties = without_self_tautologies(&np.properties, np.variable.as_ref());
    }
    for rp in &mut reduced.rels {
        rp.properties = without_self_tautologies(&rp.properties, rp.variable.as_ref());
    }
    for element in &mut reduced.elements {
        match element {
            PatternElement::Node(np) => {
                np.properties = without_self_tautologies(&np.properties, np.variable.as_ref());
            }
            PatternElement::Relationship(rp) => {
                rp.properties = without_self_tautologies(&rp.properties, rp.variable.as_ref());
            }
            PatternElement::Quantified(_) => {}
        }
    }
    reduced
}

/// One element's property map with its self-referencing tautologies
/// (`v.key` where `key` is the map key and `v` is the element's own
/// variable) removed. Any other self-reference is kept, so it still fails
/// with `UndefinedVariable` rather than silently dropping a real
/// constraint.
fn without_self_tautologies(
    properties: &Option<Expr>,
    variable: Option<&SmallName>,
) -> Option<Expr> {
    let (Some(Expr::Map(pairs)), Some(variable)) = (properties, variable) else {
        return properties.clone();
    };
    let kept: Vec<(String, Expr)> = pairs
        .iter()
        .filter(|(key, value)| {
            !matches!(
                value,
                Expr::Property { expr, key: read, .. }
                    if read == key.as_str()
                        && matches!(expr.as_ref(), Expr::Variable(v) if v == variable)
            )
        })
        .cloned()
        .collect();
    if kept.len() == pairs.len() {
        return properties.clone();
    }
    (!kept.is_empty()).then_some(Expr::Map(kept))
}

pub(crate) fn reject_null_merge_props(
    graph: &ExecGraph<'_>,
    row: &Row,
    pattern: &PathPattern,
    params: &BTreeMap<String, Value>,
) -> Result<()> {
    let maps = pattern
        .nodes
        .iter()
        .filter_map(|n| n.properties.as_ref())
        .chain(pattern.rels.iter().filter_map(|r| r.properties.as_ref()));
    for expr in maps {
        match eval(graph, row, expr, params)? {
            Value::Map(m) if m.values().any(Value::is_null) => {
                return Err(Error::execution(
                    "MergeReadOwnWrites: cannot MERGE with null properties",
                ));
            }
            // NaN never equals itself, so a MERGE onto it could never match
            // (live 2026.10: SemanticError "Cannot merge … because of NaN
            // property value for '<key>'").
            Value::Map(m) if m.values().any(is_nan_float) => {
                return Err(Error::execution(
                    "MergeReadOwnWrites: cannot MERGE with NaN properties",
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Whether `value` is the NaN float — the one predicate both MERGE property
/// prechecks read (a NaN property value can never match itself).
fn is_nan_float(value: &Value) -> bool {
    matches!(value, Value::Float(f) if f.is_nan())
}

pub(crate) fn create_or_bind_node(
    graph: &ExecGraph<'_>,
    row: &mut Row,
    np: &NodePattern,
    fresh: bool,
    params: &BTreeMap<String, Value>,
) -> Result<NodeId> {
    let labels = resolve_creation_labels(graph, row, params, np.label_expr.as_ref())?;
    let props = pattern_props(
        graph,
        row,
        np.properties.as_ref(),
        PatternMapRole::Create,
        params,
    )?;
    if let Some((variable, value)) = reusable_binding(np, row, fresh) {
        // A relationship pattern's node position reuses the row's binding, so
        // it must *be* a node: a null left by an `OPTIONAL MATCH` is Neo4j
        // 2026.10.1's 22G03 ArgumentError ("node `a` is missing"), while any
        // other runtime non-node is its 22G03 TypeError. Neither spelling
        // may silently create a fresh node. Live-verified on 2026.10.1 under
        // Cypher 25 for both the CREATE and the MERGE spelling.
        let Value::Node(node) = value else {
            let detail = relate_core::expected_value_type_detail("NODE", value);
            return Err(if matches!(value, Value::Null) {
                Error::argument_value_kind(ErrorKind::InvalidArgumentValue, detail)
            } else {
                Error::ty(detail)
            });
        };
        let id = node.id;
        graph.add_labels(id, &labels);
        graph.merge_properties_node(id, &props);
        // Only re-attach the node into the row when this CREATE actually mutated it;
        // bare reused endpoints stay stubs without materializing full properties.
        if !labels.is_empty() || !props.is_empty() {
            row.insert(variable.to_string(), graph.node_value(id));
        }
        return Ok(id);
    }
    let id = graph.create_node(labels, props)?;
    let name = np
        .variable
        .clone()
        .unwrap_or_else(|| SmallName::from_name(&anon_name(graph)));
    row.insert(name.to_string(), graph.node_value(id));
    Ok(id)
}

/// The row binding a non-fresh CREATE/MERGE node position reuses, when it has
/// one: `(variable, value)`. The three nested guards are one lookup.
fn reusable_binding<'a>(
    np: &'a NodePattern,
    row: &'a Row,
    fresh: bool,
) -> Option<(&'a SmallName, &'a Value)> {
    if fresh {
        return None;
    }
    let variable = np.variable.as_ref()?;
    Some((variable, row.get_name(variable)?))
}

pub(crate) fn create_rel(
    graph: &ExecGraph<'_>,
    row: &mut Row,
    rp: &RelPattern,
    start: NodeId,
    end: NodeId,
    params: &BTreeMap<String, Value>,
) -> Result<RelId> {
    let (s, e) = match rp.direction {
        Direction::Outgoing | Direction::Both => (start, end),
        Direction::Incoming => (end, start),
    };
    let types = resolve_creation_labels(graph, row, params, rp.type_expr.as_ref())?;
    let Ok([rel_type]) = <[_; 1]>::try_from(types) else {
        return Err(Error::syntax("CREATE relationship requires a type"));
    };
    let props = pattern_props(
        graph,
        row,
        rp.properties.as_ref(),
        PatternMapRole::Create,
        params,
    )?;
    let id = graph.create_rel(s, e, rel_type, props)?;
    if let Some(v) = &rp.variable {
        row.insert(v.to_string(), graph.rel_value(id));
    }
    Ok(id)
}
