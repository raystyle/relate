//! Safe mode's whole-store-write provenance analysis (ADR-1009).
//!
//! Runs inside the planner's clause-level semantic validation over the lowered
//! statement, before any rewrite. Each binding in scope carries a provenance
//! entry (`Narrowed < Unknown < Whole`) threaded through the same scope
//! transitions the binding environment already owns (`WITH`, `UNWIND`,
//! `FOREACH`, `CALL` subqueries, `UNION`, `Conditional`, `NEXT`, `VALUE`).
//! Any `DELETE`, `SET` (including `MERGE ... ON CREATE/ON MATCH SET`), or
//! `REMOVE` targeting an expression whose provenance is not `Narrowed` is
//! refused with `SafeModeViolation`.

use std::collections::HashMap;

use relate_core::{Error, Result};
use relate_ir::{
    node_pattern_narrowing, path_has_local_narrowing, predicate_narrows_var, rel_pattern_narrowing,
    BinaryOp, Clause, Expr, LabelNarrowing, MapProjectionItem, PathPattern, PatternElement,
    Projection, Query, RemoveItem, SearchClause, SetItem,
};
use relate_names::SmallName;

use crate::expr_text::expr_text;

/// Lattice of entity provenance (ADR-1009): `Narrowed < Unknown < Whole`.
/// Combining sources takes the worst (`Ord::max`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Provenance {
    Narrowed,
    Unknown,
    Whole,
}

/// Where a non-narrowed provenance originated, for diagnostic messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProvSource {
    Narrowed,
    UnfilteredMatch(String),
    DynamicLabel(String),
    ProcedureYield(String),
    UnmodeledFunction(String),
}

/// Provenance fact carried per binding when safe mode is enabled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProvEntry {
    pub(crate) level: Provenance,
    pub(crate) source: ProvSource,
}

impl ProvEntry {
    pub(crate) fn narrowed() -> Self {
        Self {
            level: Provenance::Narrowed,
            source: ProvSource::Narrowed,
        }
    }

    pub(crate) fn whole_match(name: impl Into<String>) -> Self {
        Self {
            level: Provenance::Whole,
            source: ProvSource::UnfilteredMatch(name.into()),
        }
    }

    pub(crate) fn dynamic_label(name: impl Into<String>) -> Self {
        Self {
            level: Provenance::Unknown,
            source: ProvSource::DynamicLabel(name.into()),
        }
    }

    pub(crate) fn procedure_yield(proc_name: impl Into<String>) -> Self {
        Self {
            level: Provenance::Unknown,
            source: ProvSource::ProcedureYield(proc_name.into()),
        }
    }

    pub(crate) fn unmodeled_function(fn_name: impl Into<String>) -> Self {
        Self {
            level: Provenance::Unknown,
            source: ProvSource::UnmodeledFunction(fn_name.into()),
        }
    }

    pub(crate) fn join(self, other: Self) -> Self {
        if other.level > self.level {
            other
        } else {
            self
        }
    }
}

pub(crate) type ProvEnv = HashMap<String, ProvEntry>;

/// Join `other` into `acc` per binding name (for `UNION` arms and `Conditional`
/// branches).
pub(crate) fn join_prov_envs(acc: &mut ProvEnv, other: ProvEnv) {
    for (name, entry) in other {
        acc.entry(name)
            .and_modify(|existing| {
                *existing = existing.clone().join(entry.clone());
            })
            .or_insert(entry);
    }
}

/// Update `prov` after a `MATCH` or `OPTIONAL MATCH` clause.
pub(crate) fn record_match_provenance(
    prov: &mut ProvEnv,
    optional: bool,
    patterns: &[PathPattern],
    where_clause: Option<&Expr>,
    search: Option<&SearchClause>,
) {
    let where_exprs: Vec<&Expr> = where_clause
        .into_iter()
        .chain(search.and_then(|s| s.post_where.as_ref()))
        .collect();

    // Collect each pattern's variable names and local narrowing status.
    let pat_vars: Vec<Vec<SmallName>> = patterns.iter().map(pattern_var_names).collect();
    let mut pat_narrowed: Vec<bool> = patterns
        .iter()
        .zip(&pat_vars)
        .map(|(p, vars)| {
            search.is_some_and(|s| vars.iter().any(|v| v == &s.binding_var))
                || path_has_local_narrowing(p)
                || vars.iter().any(|v| {
                    where_exprs.iter().any(|w| predicate_narrows_var(w, v))
                        || v.with_str(|name| {
                            prov.get(name)
                                .is_some_and(|e| e.level == Provenance::Narrowed)
                        })
                })
        })
        .collect();

    // Fixed-point propagation across comma-separated patterns that share a
    // variable (connected components within one MATCH clause).
    loop {
        let mut changed = false;
        for i in 0..patterns.len() {
            if pat_narrowed[i] {
                continue;
            }
            let shares_narrowed = pat_vars[i]
                .iter()
                .any(|v| (0..patterns.len()).any(|j| pat_narrowed[j] && pat_vars[j].contains(v)));
            if shares_narrowed {
                pat_narrowed[i] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Commit pattern variables into `prov`.
    for (p, (vars, &is_narrowed)) in patterns.iter().zip(pat_vars.iter().zip(&pat_narrowed)) {
        let fallback_entry = if is_narrowed {
            None
        } else {
            Some(un_narrowed_pattern_entry(p, vars))
        };
        for var in vars {
            let name = var.to_string();
            if optional && prov.contains_key(&name) {
                // An OPTIONAL MATCH never narrows an already-bound outer variable.
                continue;
            }
            if is_narrowed {
                prov.insert(name, ProvEntry::narrowed());
            } else {
                prov.entry(name.clone()).or_insert_with(|| {
                    fallback_entry
                        .clone()
                        .unwrap_or_else(|| ProvEntry::whole_match(name))
                });
            }
        }
    }

    // A non-optional MATCH's WHERE can also narrow an already-bound variable
    // from an earlier clause.
    if !optional && !where_exprs.is_empty() {
        let existing_names: Vec<String> = prov.keys().cloned().collect();
        for name in existing_names {
            let sn = SmallName::from_name(&name);
            if where_exprs.iter().any(|w| predicate_narrows_var(w, &sn)) {
                prov.insert(name, ProvEntry::narrowed());
            }
        }
    }
}

/// Choose `DynamicLabel` (Unknown) vs `UnfilteredMatch` (Whole) for an
/// un-narrowed pattern.
fn un_narrowed_pattern_entry(p: &PathPattern, vars: &[SmallName]) -> ProvEntry {
    let label = vars
        .first()
        .map(ToString::to_string)
        .unwrap_or_else(|| "pattern".to_string());
    let has_dynamic = pattern_has_dynamic_label_or_type(p);
    let has_whole = pattern_has_whole_element(p);
    if has_dynamic && !has_whole {
        ProvEntry::dynamic_label(label)
    } else {
        ProvEntry::whole_match(label)
    }
}

fn pattern_has_dynamic_label_or_type(p: &PathPattern) -> bool {
    if !p.elements.is_empty() {
        elements_any_narrowing(&p.elements, LabelNarrowing::Unknown)
    } else {
        p.nodes
            .iter()
            .any(|n| node_pattern_narrowing(n) == LabelNarrowing::Unknown)
            || p.rels
                .iter()
                .any(|r| rel_pattern_narrowing(r) == LabelNarrowing::Unknown)
    }
}

fn pattern_has_whole_element(p: &PathPattern) -> bool {
    if !p.elements.is_empty() {
        elements_any_narrowing(&p.elements, LabelNarrowing::Whole)
    } else {
        p.nodes
            .iter()
            .any(|n| node_pattern_narrowing(n) == LabelNarrowing::Whole)
            || p.rels
                .iter()
                .any(|r| rel_pattern_narrowing(r) == LabelNarrowing::Whole)
    }
}

fn elements_any_narrowing(elements: &[PatternElement], target: LabelNarrowing) -> bool {
    elements.iter().any(|el| match el {
        PatternElement::Node(n) => node_pattern_narrowing(n) == target,
        PatternElement::Relationship(r) => rel_pattern_narrowing(r) == target,
        PatternElement::Quantified(q) => elements_any_narrowing(&q.elements, target),
    })
}

/// Every variable bound by `p` (path names, nodes, relationships, QPP elements).
fn pattern_var_names(p: &PathPattern) -> Vec<SmallName> {
    let mut out = Vec::new();
    for name in p.path_names() {
        if !out.contains(name) {
            out.push(name.clone());
        }
    }
    if !p.elements.is_empty() {
        collect_element_vars(&p.elements, &mut out);
    } else {
        for n in &p.nodes {
            if let Some(v) = &n.variable {
                if !out.contains(v) {
                    out.push(v.clone());
                }
            }
        }
        for r in &p.rels {
            if let Some(v) = &r.variable {
                if !out.contains(v) {
                    out.push(v.clone());
                }
            }
        }
    }
    out
}

fn collect_element_vars(elements: &[PatternElement], out: &mut Vec<SmallName>) {
    for el in elements {
        match el {
            PatternElement::Node(n) => {
                if let Some(v) = &n.variable {
                    if !out.contains(v) {
                        out.push(v.clone());
                    }
                }
            }
            PatternElement::Relationship(r) => {
                if let Some(v) = &r.variable {
                    if !out.contains(v) {
                        out.push(v.clone());
                    }
                }
            }
            PatternElement::Quantified(q) => {
                collect_element_vars(&q.elements, out);
                if let Some(v) = &q.subpath_variable {
                    if !out.contains(v) {
                        out.push(v.clone());
                    }
                }
            }
        }
    }
}

/// Record newly created/merged pattern bindings as `Narrowed` (without
/// overwriting already-bound entities whose provenance comes from earlier
/// clauses).
pub(crate) fn record_create_provenance(prov: &mut ProvEnv, patterns: &[PathPattern]) {
    for p in patterns {
        for var in pattern_var_names(p) {
            prov.entry(var.to_string())
                .or_insert_with(ProvEntry::narrowed);
        }
    }
}

/// Record procedure `YIELD` bindings as `Unknown`, then lower any binding
/// narrowed by the `YIELD ... WHERE` predicate to `Narrowed`.
pub(crate) fn record_call_yield_provenance(
    prov: &mut ProvEnv,
    proc_name: &SmallName,
    yield_names: impl Iterator<Item = SmallName>,
    where_clause: Option<&Expr>,
) {
    let proc_str = proc_name.to_string();
    for name in yield_names {
        let narrowed = where_clause.is_some_and(|w| predicate_narrows_var(w, &name));
        let entry = if narrowed {
            ProvEntry::narrowed()
        } else {
            ProvEntry::procedure_yield(proc_str.clone())
        };
        prov.insert(name.to_string(), entry);
    }
}

/// Compute projected provenances for a `WITH` or `RETURN` item list, applying
/// `LIMIT` and `WHERE` narrowing.
pub(crate) fn project_provenance(
    incoming: &ProvEnv,
    items: &[Projection],
    limit: Option<&Expr>,
    where_clause: Option<&Expr>,
) -> ProvEnv {
    let has_star = items.iter().any(|item| matches!(item.expr, Expr::Star));
    let mut out = if has_star {
        incoming.clone()
    } else {
        ProvEnv::new()
    };
    let has_limit = limit.is_some();
    if has_limit && has_star {
        for entry in out.values_mut() {
            *entry = ProvEntry::narrowed();
        }
    }
    for (i, item) in items.iter().enumerate() {
        if matches!(item.expr, Expr::Star) {
            continue;
        }
        let name = item.output_name(i);
        let entry = if has_limit && !expr_contains_collect(&item.expr) {
            ProvEntry::narrowed()
        } else {
            expr_provenance(&item.expr, incoming)
        };
        out.insert(name, entry);
    }
    if let Some(w) = where_clause {
        let names: Vec<String> = out.keys().cloned().collect();
        for name in names {
            let sn = SmallName::from_name(&name);
            if predicate_narrows_var(w, &sn) {
                out.insert(name, ProvEntry::narrowed());
            }
        }
    }
    out
}

fn expr_contains_collect(expr: &Expr) -> bool {
    match expr {
        Expr::Function { name, args, .. } => {
            *name == "collect" || args.iter().any(expr_contains_collect)
        }
        Expr::List(items) | Expr::PathConstruct { elements: items } => {
            items.iter().any(expr_contains_collect)
        }
        Expr::Map(entries) => entries.iter().any(|(_, v)| expr_contains_collect(v)),
        Expr::Property { expr, .. }
        | Expr::Unary { expr, .. }
        | Expr::Subscript { expr, .. }
        | Expr::Slice { expr, .. } => expr_contains_collect(expr),
        Expr::DynamicProperty { expr, key } => {
            expr_contains_collect(expr) || expr_contains_collect(key)
        }
        Expr::Binary { left, right, .. } => {
            expr_contains_collect(left) || expr_contains_collect(right)
        }
        Expr::Case {
            when_then,
            else_expr,
            ..
        } => {
            when_then.iter().any(|(_, t)| expr_contains_collect(t))
                || else_expr.as_deref().is_some_and(expr_contains_collect)
        }
        Expr::ListComp {
            list, projection, ..
        } => expr_contains_collect(list) || expr_contains_collect(projection),
        Expr::MapComp {
            source, value_expr, ..
        } => expr_contains_collect(source) || expr_contains_collect(value_expr),
        Expr::Reduce {
            initial,
            list,
            expression,
            ..
        }
        | Expr::AllReduce {
            initial,
            list,
            expression,
            ..
        } => {
            expr_contains_collect(initial)
                || expr_contains_collect(list)
                || expr_contains_collect(expression)
        }
        Expr::MapProjection { expr, items } => {
            expr_contains_collect(expr)
                || items.iter().any(|item| match item {
                    MapProjectionItem::KeyValue { value, .. } => expr_contains_collect(value),
                    _ => false,
                })
        }
        _ => false,
    }
}

/// Evaluate the provenance of `expr` under `prov`.
pub(crate) fn expr_provenance(expr: &Expr, prov: &ProvEnv) -> ProvEntry {
    match expr {
        Expr::Null
        | Expr::Bool(_)
        | Expr::Int(_)
        | Expr::Float(_)
        | Expr::String(_)
        | Expr::Parameter(_)
        | Expr::RuntimeValue(_)
        | Expr::DistanceMetric(_)
        | Expr::CountStar
        | Expr::CaseOperand
        | Expr::Star
        | Expr::Unary { .. }
        | Expr::LabelPredicate { .. }
        | Expr::IsType { .. }
        | Expr::IsNormalized { .. }
        | Expr::ChronoCompare { .. }
        | Expr::Quantifier { .. }
        | Expr::PatternPred { .. }
        | Expr::ExistsSubquery { .. }
        | Expr::CountSubquery { .. } => ProvEntry::narrowed(),

        Expr::Variable(v) => v
            .with_str(|name| prov.get(name).cloned())
            .unwrap_or_else(ProvEntry::narrowed),

        Expr::Property { expr, .. }
        | Expr::DynamicProperty { expr, .. }
        | Expr::Subscript { expr, .. }
        | Expr::Slice { expr, .. } => expr_provenance(expr, prov),

        Expr::Binary {
            op: BinaryOp::Add | BinaryOp::Concat,
            left,
            right,
        } => expr_provenance(left, prov).join(expr_provenance(right, prov)),
        Expr::Binary { .. } => ProvEntry::narrowed(),

        Expr::List(items) | Expr::PathConstruct { elements: items } => {
            items.iter().fold(ProvEntry::narrowed(), |acc, item| {
                acc.join(expr_provenance(item, prov))
            })
        }

        Expr::Map(entries) => entries.iter().fold(ProvEntry::narrowed(), |acc, (_, v)| {
            acc.join(expr_provenance(v, prov))
        }),

        Expr::MapProjection { expr, items } => {
            let mut acc = expr_provenance(expr, prov);
            for item in items {
                match item {
                    MapProjectionItem::KeyValue { value, .. } => {
                        acc = acc.join(expr_provenance(value, prov));
                    }
                    MapProjectionItem::Variable { name } => {
                        let entry = name
                            .with_str(|n| prov.get(n).cloned())
                            .unwrap_or_else(ProvEntry::narrowed);
                        acc = acc.join(entry);
                    }
                    MapProjectionItem::Property { .. } | MapProjectionItem::AllProperties => {}
                }
            }
            acc
        }

        Expr::Case {
            when_then,
            else_expr,
            ..
        } => {
            let mut acc = ProvEntry::narrowed();
            for (_, then_expr) in when_then {
                acc = acc.join(expr_provenance(then_expr, prov));
            }
            if let Some(else_e) = else_expr {
                acc = acc.join(expr_provenance(else_e, prov));
            }
            acc
        }

        Expr::ListComp {
            ident,
            list,
            predicate,
            projection,
        } => {
            let list_prov = expr_provenance(list, prov);
            let elem_prov = if predicate
                .as_deref()
                .is_some_and(|pred| predicate_narrows_var(pred, ident))
            {
                ProvEntry::narrowed()
            } else {
                list_prov
            };
            let mut child = prov.clone();
            child.insert(ident.to_string(), elem_prov);
            expr_provenance(projection, &child)
        }

        Expr::MapComp {
            key_ident,
            value_ident,
            source,
            predicate,
            value_expr,
            ..
        } => {
            let src_prov = expr_provenance(source, prov);
            let val_prov = if predicate
                .as_deref()
                .is_some_and(|pred| predicate_narrows_var(pred, value_ident))
            {
                ProvEntry::narrowed()
            } else {
                src_prov
            };
            let mut child = prov.clone();
            if let Some(k) = key_ident {
                child.insert(k.to_string(), ProvEntry::narrowed());
            }
            child.insert(value_ident.to_string(), val_prov);
            expr_provenance(value_expr, &child)
        }

        Expr::Reduce {
            accumulator,
            initial,
            ident,
            list,
            expression,
        }
        | Expr::AllReduce {
            accumulator,
            initial,
            ident,
            list,
            expression,
            ..
        } => {
            let init_prov = expr_provenance(initial, prov);
            let list_prov = expr_provenance(list, prov);
            let mut child = prov.clone();
            child.insert(accumulator.to_string(), init_prov.clone());
            child.insert(ident.to_string(), list_prov);
            init_prov.join(expr_provenance(expression, &child))
        }

        Expr::ShortestPath { path, .. } => {
            if path_has_local_narrowing(path) {
                ProvEntry::narrowed()
            } else {
                let vars = pattern_var_names(path);
                if vars.iter().any(|v| {
                    v.with_str(|n| prov.get(n).is_some_and(|e| e.level == Provenance::Narrowed))
                }) {
                    ProvEntry::narrowed()
                } else {
                    un_narrowed_pattern_entry(path, &vars)
                }
            }
        }

        Expr::CollectSubquery { query, .. } => collect_subquery_provenance(query, prov),

        Expr::Function { name, args, .. } => {
            let args_prov = args.iter().fold(ProvEntry::narrowed(), |acc, arg| {
                acc.join(expr_provenance(arg, prov))
            });
            if is_passthrough_function(name) {
                args_prov
            } else if is_scalar_function(name) {
                ProvEntry::narrowed()
            } else {
                args_prov.join(ProvEntry::unmodeled_function(name.to_string()))
            }
        }
    }
}

/// Evaluate the provenance of the value returned by a `COLLECT { ... }`
/// subquery expression.
fn collect_subquery_provenance(query: &Query, outer: &ProvEnv) -> ProvEntry {
    let mut acc = ProvEntry::narrowed();
    for part in &query.parts {
        let mut env = outer.clone();
        for clause in &part.clauses {
            match clause {
                Clause::Match {
                    optional,
                    patterns,
                    where_clause,
                    search,
                    ..
                } => {
                    record_match_provenance(
                        &mut env,
                        *optional,
                        patterns,
                        where_clause.as_ref(),
                        search.as_deref(),
                    );
                }
                Clause::With {
                    items,
                    limit,
                    where_clause,
                    ..
                } => {
                    env = project_provenance(&env, items, limit.as_ref(), where_clause.as_ref());
                }
                Clause::Unwind { expression, alias } => {
                    let p = expr_provenance(expression, &env);
                    env.insert(alias.to_string(), p);
                }
                Clause::Call {
                    name,
                    yield_items,
                    where_clause,
                    ..
                } => {
                    record_call_yield_provenance(
                        &mut env,
                        name,
                        yield_items.effective_names().cloned(),
                        where_clause.as_ref(),
                    );
                }
                Clause::Return { items, limit, .. } => {
                    let projected = project_provenance(&env, items, limit.as_ref(), None);
                    for entry in projected.into_values() {
                        acc = acc.join(entry);
                    }
                }
                _ => {}
            }
        }
    }
    acc
}

/// Functions that preserve entity/container provenance from arguments to result.
fn is_passthrough_function(name: &relate_names::FunctionName) -> bool {
    const PASSTHROUGH: &[&str] = &[
        "collect",
        "head",
        "last",
        "tail",
        "reverse",
        "coalesce",
        "nullif",
        "nodes",
        "relationships",
        "startnode",
        "endnode",
        "path",
        "min",
        "max",
    ];
    PASSTHROUGH.iter().any(|f| *name == *f)
}

/// Built-in functions known to return only scalar (non-entity) values.
fn is_scalar_function(name: &relate_names::FunctionName) -> bool {
    const SCALAR: &[&str] = &[
        "id",
        "elementid",
        "count",
        "sum",
        "avg",
        "size",
        "length",
        "type",
        "labels",
        "keys",
        "properties",
        "tostring",
        "tostringornull",
        "tointeger",
        "tointegerornull",
        "tofloat",
        "tofloatornull",
        "toboolean",
        "tobooleanornull",
        "tobooleanlist",
        "tofloatlist",
        "tointegerlist",
        "tostringlist",
        "abs",
        "ceil",
        "floor",
        "round",
        "sign",
        "rand",
        "sqrt",
        "exp",
        "log",
        "log10",
        "sin",
        "cos",
        "tan",
        "asin",
        "acos",
        "atan",
        "atan2",
        "cot",
        "degrees",
        "radians",
        "haversin",
        "pi",
        "e",
        "left",
        "right",
        "substring",
        "replace",
        "split",
        "tolower",
        "toupper",
        "trim",
        "ltrim",
        "rtrim",
        "btrim",
        "normalize",
        "char_length",
        "character_length",
        "octet_length",
        "isempty",
        "range",
        "point",
        "point.distance",
        "point.withinbbox",
        "date",
        "time",
        "datetime",
        "localtime",
        "localdatetime",
        "duration",
        "timestamp",
        "percentiledisc",
        "percentilecont",
        "stdev",
        "stdevp",
        "valuetype",
        "vector",
        "vector_distance",
        "vector_norm",
        "vector_dimension_count",
        "randomuuid",
        "isnan",
    ];
    SCALAR.iter().any(|f| *name == *f)
}

/// Refuse `DELETE`/`DETACH DELETE` on any expression whose provenance is not
/// `Narrowed`.
pub(crate) fn check_delete_provenance(prov: &ProvEnv, expressions: &[Expr]) -> Result<()> {
    for expr in expressions {
        let entry = expr_provenance(expr, prov);
        if entry.level != Provenance::Narrowed {
            return Err(whole_store_violation("DELETE", &expr_text(expr), &entry));
        }
    }
    Ok(())
}

/// Refuse `SET` (and `MERGE ... ON CREATE/ON MATCH SET`) on any target whose
/// provenance is not `Narrowed`.
pub(crate) fn check_set_provenance(prov: &ProvEnv, items: &[SetItem]) -> Result<()> {
    for item in items {
        let target = match item {
            SetItem::Property { target, .. } => base_entity_expr(target),
            SetItem::ReplaceAll { target, .. }
            | SetItem::MergeMap { target, .. }
            | SetItem::Labels { target, .. }
            | SetItem::LabelsFunction { target, .. } => target,
        };
        let entry = expr_provenance(target, prov);
        if entry.level != Provenance::Narrowed {
            return Err(whole_store_violation("SET", &expr_text(target), &entry));
        }
    }
    Ok(())
}

/// Refuse `REMOVE` on any target whose provenance is not `Narrowed`.
pub(crate) fn check_remove_provenance(prov: &ProvEnv, items: &[RemoveItem]) -> Result<()> {
    for item in items {
        let target = match item {
            RemoveItem::Property { target } => base_entity_expr(target),
            RemoveItem::Labels { target, .. } => target,
        };
        let entry = expr_provenance(target, prov);
        if entry.level != Provenance::Narrowed {
            return Err(whole_store_violation("REMOVE", &expr_text(target), &entry));
        }
    }
    Ok(())
}

fn base_entity_expr(target: &Expr) -> &Expr {
    match target {
        Expr::Property { expr, .. } | Expr::DynamicProperty { expr, .. } => expr,
        other => other,
    }
}

fn whole_store_violation(verb: &str, target: &str, entry: &ProvEntry) -> Error {
    let (source_desc, remedy) = match &entry.source {
        ProvSource::UnfilteredMatch(src) => (
            format!("unfiltered match `{src}`"),
            "add a label, relationship type, property/WHERE filter, or `LIMIT` so the write names the elements it changes",
        ),
        ProvSource::DynamicLabel(src) => (
            format!("dynamic label or type on `{src}`"),
            "add a static label, relationship type, property/WHERE filter, or `LIMIT` so the write names the elements it changes",
        ),
        ProvSource::ProcedureYield(proc_name) => (
            format!("procedure `{proc_name}` YIELD"),
            "add a label or property `WHERE` filter on the `YIELD` (or a `LIMIT`) so the write names the elements it changes",
        ),
        ProvSource::UnmodeledFunction(fn_name) => (
            format!("function `{fn_name}(...)`"),
            "add a label or property `WHERE` filter (or a `LIMIT`) so the write names the elements it changes",
        ),
        ProvSource::Narrowed => unreachable!("narrowed provenance never refuses"),
    };
    let shape = format!(
        "a whole-store write (`{verb}` on `{target}` deriving from {source_desc}) \
         may change every node or relationship in the store"
    );
    Error::semantic(format!(
        "SafeModeViolation: This statement is not allowed in safe mode: {shape}. Safe mode \
         refuses shapes an agent commonly gets wrong — {remedy}. This is a policy, not a \
         database limit; reopen without --safe to allow it."
    ))
}

#[cfg(test)]
mod tests {
    use crate::plan::plan_checked;
    use crate::NoPatternStats;

    fn plan_safe(cypher: &str, safe_mode: bool) -> Result<(), String> {
        let query = relate_front::parse_and_lower(cypher)
            .unwrap_or_else(|e| panic!("lower `{cypher}`: {e}"));
        plan_checked(query, &mut |_| false, &NoPatternStats, None, safe_mode)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    #[test]
    fn whole_store_and_unknown_writes_are_refused_through_data_flow() {
        for query in [
            "MATCH (n) DETACH DELETE n",
            "MATCH (n) WITH n DETACH DELETE n",
            "MATCH (n) WITH n AS m SET m.x = 1",
            "MATCH (n) WITH collect(n) AS l DETACH DELETE l[0]",
            "MATCH (n) WITH collect(n) AS ns UNWIND ns AS m DETACH DELETE m",
            "MATCH (n) WITH collect(n) AS ns FOREACH (m IN ns | DETACH DELETE m)",
            "MATCH (n) CALL { WITH n SET n.x = 1 } RETURN count(*) AS c",
            "CALL { MATCH (n) RETURN n } DETACH DELETE n",
            "CALL { MATCH (n:P) RETURN n UNION MATCH (n) RETURN n } DETACH DELETE n",
            "MATCH (n) WHERE true DETACH DELETE n",
            "MATCH (n) WHERE $all OR n.k = 1 DETACH DELETE n",
            "MATCH (n) WHERE n.x = n.x DETACH DELETE n",
            "MATCH (n) WHERE n IS NOT NULL DETACH DELETE n",
            "MATCH (n) WHERE n.x IS NULL OR n.x IS NOT NULL DETACH DELETE n",
            "MATCH (n) WHERE n.x = 1 OR NOT (n.x = 1) DETACH DELETE n",
            "MATCH (n) WHERE id(n) >= 1000 DETACH DELETE n",
            "MATCH (n) WHERE elementId(n) > '0' DETACH DELETE n",
            "MATCH (n:!Archived) SET n.seen = true",
            "MATCH (n:%) DETACH DELETE n",
            "MATCH (n:$($label)) DELETE n",
            "MATCH (n)-[]-() DETACH DELETE n",
            "MATCH ()-[r]->() DELETE r",
            "MATCH ()-[r]->() SET r.weight = 1",
            "MATCH ()-[r]->() REMOVE r.weight",
            "MATCH (n) MERGE (n)-[:R]->(:Log) ON MATCH SET n.seen = true",
            "MATCH (n) MERGE (m:Log) ON CREATE SET n.seen = true",
            "OPTIONAL MATCH (n) DELETE n",
            "MATCH (n) OPTIONAL MATCH (n)-[:R]->() DETACH DELETE n",
            "CALL db.index.fulltext.queryNodes('notes', 'draft') YIELD node DETACH DELETE node",
            "WITH COLLECT { MATCH (n) RETURN n } AS ns UNWIND ns AS m DETACH DELETE m",
            "MATCH (n) RETURN n NEXT DETACH DELETE n",
        ] {
            let err =
                plan_safe(query, true).expect_err(&format!("must refuse in safe mode: {query}"));
            assert!(
                err.contains("SafeModeViolation") && err.contains("a whole-store write"),
                "{query}: {err}"
            );
            plan_safe(query, false)
                .unwrap_or_else(|e| panic!("must allow with safe mode off: {query}: {e}"));
        }
    }

    #[test]
    fn narrowed_writes_and_remedies_are_allowed() {
        for query in [
            "MATCH (n:Temp) DETACH DELETE n",
            "MATCH (n:P|Q) DETACH DELETE n",
            "MATCH (n:P&Q) SET n.x = 1",
            "MATCH (n {id: 1}) DELETE n",
            "MATCH (n) WHERE n.id = $id DETACH DELETE n",
            "MATCH (n) WHERE n.x IS NULL DETACH DELETE n",
            "MATCH (n) WHERE NOT (n.x = 1) DETACH DELETE n",
            "MATCH (n) WHERE id(n) = 42 DETACH DELETE n",
            "MATCH (n) WHERE elementId(n) IN $ids DETACH DELETE n",
            "MATCH (n) WITH n LIMIT $k DETACH DELETE n",
            "MATCH (a:P)--(b) DETACH DELETE b",
            "MATCH (n)-[:R]-() DETACH DELETE n",
            "MATCH ()-[r:R]->() SET r.weight = 1",
            "MATCH ()-[r {k: 1}]->() DELETE r",
            "MATCH (n) MATCH (n)-[:R]->() DELETE n",
            "MATCH (n) WITH collect(n) AS ns WITH [x IN ns WHERE x:P | x] AS ps UNWIND ps AS p DETACH DELETE p",
            "CALL db.index.fulltext.queryNodes('notes', 'draft') YIELD node WHERE node:Note DETACH DELETE node",
            "MATCH (n) MERGE (m:Log) ON CREATE SET m.seen = true",
            "MATCH (n) CREATE (:Log {id: id(n)})",
            "CREATE (n:Temp) WITH n MATCH (n) SET n.x = 1",
        ] {
            plan_safe(query, true)
                .unwrap_or_else(|e| panic!("must allow in safe mode: {query}: {e}"));
        }
    }
}
