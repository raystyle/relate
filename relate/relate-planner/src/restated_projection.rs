//! Substitute restated grouping expressions in implicit-grouping and `DISTINCT`
//! `WITH`/`RETURN` subclauses (`ORDER BY` and `WHERE`).
//!
//! When a `WITH` or `RETURN` aggregates implicitly (no explicit `GROUP BY`) or
//! carries `DISTINCT`, pre-projection variables not projected by name leave
//! scope after the projection, yet openCypher allows `ORDER BY` and `WHERE` to
//! restate a non-aggregating projection item verbatim (e.g.
//! `WITH size([(n)-[:KNOWS]->(m) | 1]) AS s, count(*) AS c WHERE size([(n)-[:KNOWS]->(m) | 1]) > 1`).
//! Rewriting each restated occurrence to its projected column variable keeps
//! every downstream executor path working solely against post-projection rows.
//!
//! Matching runs in linear time via a bottom-up structural Merkle
//! [`Fingerprint`] `(siphash, node_count)` keyed per clause with
//! [`RandomState`], with identical projection expressions deduplicated into a
//! single candidate entry.

use std::collections::hash_map::RandomState;
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::hash::{BuildHasher, Hash, Hasher};

use relate_ir::{
    clause_patterns, expr_vars, for_each_payload_field, is_agg_call, is_agg_expr,
    try_map_scope_children, walk_pattern_payloads, walk_query, Bearing, ChildScope, Clause, Expr,
    LabelExpr, MapProjectionItem, OrderItem, PathPattern, PatternPayload, Projection, Query,
    SubqueryOrigin, TypeExpr,
};
use relate_names::SmallName;

use crate::agg::projection_aggregates;

/// Structural Merkle fingerprint of an expression: keyed SipHash paired with
/// exact deep AST node count. Equal expressions always share a fingerprint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Fingerprint {
    hash: u64,
    nodes: usize,
}

fn hash_label_expr(label_expr: &LabelExpr, hasher: &mut impl Hasher) {
    std::mem::discriminant(label_expr).hash(hasher);
    match label_expr {
        LabelExpr::Label(name) => name.hash(hasher),
        LabelExpr::Wildcard => {}
        LabelExpr::Dynamic { quantifier, .. } => {
            std::mem::discriminant(quantifier).hash(hasher);
        }
        LabelExpr::Not(inner) => hash_label_expr(inner, hasher),
        LabelExpr::And(items) | LabelExpr::Or(items) => {
            items.len().hash(hasher);
            for item in items {
                hash_label_expr(item, hasher);
            }
        }
    }
}

fn hash_type_expr(type_expr: &TypeExpr, hasher: &mut impl Hasher) {
    std::mem::discriminant(type_expr).hash(hasher);
    match type_expr {
        TypeExpr::Predefined { kind, not_null } => {
            std::mem::discriminant(kind).hash(hasher);
            not_null.hash(hasher);
        }
        TypeExpr::List { element, not_null } => {
            not_null.hash(hasher);
            hash_type_expr(element, hasher);
        }
        TypeExpr::PropertyValue { not_null } => not_null.hash(hasher),
        TypeExpr::Union(items) => {
            items.len().hash(hasher);
            for item in items {
                hash_type_expr(item, hasher);
            }
        }
        TypeExpr::Vector {
            coord,
            dimension,
            not_null,
        } => {
            coord.hash(hasher);
            dimension.hash(hasher);
            not_null.hash(hasher);
        }
    }
}

fn hash_subquery_origin(origin: &SubqueryOrigin, hasher: &mut impl Hasher) {
    std::mem::discriminant(origin).hash(hasher);
    if let SubqueryOrigin::Comprehension { path_shadow } = origin {
        path_shadow.hash(hasher);
    }
}

fn hash_expr_tag(expr: &Expr, hasher: &mut impl Hasher) {
    std::mem::discriminant(expr).hash(hasher);
    match expr {
        Expr::RuntimeValue(value) => std::mem::discriminant(value).hash(hasher),
        Expr::Null
        | Expr::Star
        | Expr::CountStar
        | Expr::CaseOperand
        | Expr::DynamicProperty { .. }
        | Expr::Subscript { .. }
        | Expr::PatternPred { .. } => {}
        Expr::Bool(b) => b.hash(hasher),
        Expr::Int(n) => n.hash(hasher),
        Expr::Float(v) => {
            // Normalize -0.0 and +0.0 to the same bits so PartialEq equality
            // always implies equal hashes (NaN never equals itself).
            let bits = if *v == 0.0 { 0u64 } else { v.to_bits() };
            bits.hash(hasher);
        }
        Expr::String(s) | Expr::Parameter(s) => s.hash(hasher),
        Expr::Variable(name) => name.hash(hasher),
        Expr::Property { key, .. } => key.hash(hasher),
        Expr::LabelPredicate {
            label_expr, strict, ..
        } => {
            strict.hash(hasher);
            hash_label_expr(label_expr, hasher);
        }
        Expr::Map(entries) => {
            entries.len().hash(hasher);
            for (key, _) in entries {
                key.hash(hasher);
            }
        }
        Expr::List(items) => items.len().hash(hasher),
        Expr::PathConstruct { elements } => elements.len().hash(hasher),
        Expr::Unary { op, .. } => std::mem::discriminant(op).hash(hasher),
        Expr::Binary { op, .. } => std::mem::discriminant(op).hash(hasher),
        Expr::Function {
            name,
            distinct,
            args,
        } => {
            name.hash(hasher);
            distinct.hash(hasher);
            args.len().hash(hasher);
        }
        Expr::Case {
            operand,
            when_then,
            else_expr,
        } => {
            operand.is_some().hash(hasher);
            when_then.len().hash(hasher);
            else_expr.is_some().hash(hasher);
        }
        Expr::Slice { start, end, .. } => {
            start.is_some().hash(hasher);
            end.is_some().hash(hasher);
        }
        Expr::ListComp {
            ident, predicate, ..
        } => {
            ident.hash(hasher);
            predicate.is_some().hash(hasher);
        }
        Expr::MapComp {
            key_ident,
            value_ident,
            predicate,
            ..
        } => {
            key_ident.hash(hasher);
            value_ident.hash(hasher);
            predicate.is_some().hash(hasher);
        }
        Expr::Quantifier { kind, ident, .. } => {
            std::mem::discriminant(kind).hash(hasher);
            ident.hash(hasher);
        }
        Expr::Reduce {
            accumulator, ident, ..
        }
        | Expr::AllReduce {
            accumulator, ident, ..
        } => {
            accumulator.hash(hasher);
            ident.hash(hasher);
        }
        Expr::IsType {
            type_expr, negated, ..
        } => {
            negated.hash(hasher);
            hash_type_expr(type_expr, hasher);
        }
        Expr::IsNormalized { form, negated, .. } => {
            form.hash(hasher);
            negated.hash(hasher);
        }
        Expr::ChronoCompare { op, negated, .. } => {
            std::mem::discriminant(op).hash(hasher);
            negated.hash(hasher);
        }
        Expr::MapProjection { items, .. } => {
            items.len().hash(hasher);
            for item in items {
                std::mem::discriminant(item).hash(hasher);
                match item {
                    MapProjectionItem::KeyValue { key, .. }
                    | MapProjectionItem::Property { key } => key.hash(hasher),
                    MapProjectionItem::Variable { name } => name.hash(hasher),
                    MapProjectionItem::AllProperties => {}
                }
            }
        }
        Expr::DistanceMetric(metric) => std::mem::discriminant(metric).hash(hasher),
        Expr::ShortestPath { all, .. } => all.hash(hasher),
        Expr::ExistsSubquery { origin, .. }
        | Expr::CountSubquery { origin, .. }
        | Expr::CollectSubquery { origin, .. } => hash_subquery_origin(origin, hasher),
    }
}

fn hash_pattern_payload_tag(payload: PatternPayload<'_>, hasher: &mut impl Hasher) {
    std::mem::discriminant(&payload).hash(hasher);
    payload.variable().hash(hasher);
    match payload {
        PatternPayload::Node(node) => {
            node.properties.is_some().hash(hasher);
            node.where_clause.is_some().hash(hasher);
            if let Some(label_expr) = &node.label_expr {
                true.hash(hasher);
                hash_label_expr(label_expr, hasher);
            } else {
                false.hash(hasher);
                node.labels.len().hash(hasher);
                for (name, _) in &node.labels {
                    name.hash(hasher);
                }
            }
        }
        PatternPayload::Relationship(rel) => {
            std::mem::discriminant(&rel.direction).hash(hasher);
            rel.quantification.hash(hasher);
            rel.properties.is_some().hash(hasher);
            rel.where_clause.is_some().hash(hasher);
            if let Some(type_expr) = &rel.type_expr {
                true.hash(hasher);
                hash_label_expr(type_expr, hasher);
            } else {
                false.hash(hasher);
                rel.types.len().hash(hasher);
                for (name, _) in &rel.types {
                    name.hash(hasher);
                }
            }
        }
        PatternPayload::Quantified(qpp) => {
            qpp.min.hash(hasher);
            qpp.max.hash(hasher);
            qpp.where_clause.is_some().hash(hasher);
        }
    }
}

fn hash_pattern(path: &PathPattern, state: &RandomState, hasher: &mut impl Hasher) -> usize {
    path.variable.hash(hasher);
    let mut nodes = 0usize;
    walk_pattern_payloads(path, &mut |payload| {
        nodes = nodes.saturating_add(1);
        hash_pattern_payload_tag(payload, hasher);
        for_each_payload_field(payload, &mut |field_expr| {
            let fp = fingerprint_expr(field_expr, state);
            fp.hash(hasher);
            nodes = nodes.saturating_add(fp.nodes);
        });
    });
    nodes
}

#[derive(Default)]
struct QueryFold {
    nodes: usize,
    hash: u64,
}

impl QueryFold {
    fn absorb<'a>(
        &mut self,
        state: &RandomState,
        write_identity: impl FnOnce(&mut std::collections::hash_map::DefaultHasher),
        patterns: impl IntoIterator<Item = &'a PathPattern>,
    ) {
        self.nodes = self.nodes.saturating_add(1);
        let mut local = state.build_hasher();
        write_identity(&mut local);
        for path in patterns {
            let count = hash_pattern(path, state, &mut local);
            self.nodes = self.nodes.saturating_add(count);
        }
        self.hash = self.hash.rotate_left(7) ^ local.finish();
    }
}

fn hash_query(query: &Query, state: &RandomState, hasher: &mut impl Hasher) -> usize {
    let mut clauses = QueryFold::default();
    let mut exprs = QueryFold::default();
    walk_query(
        query,
        &mut |clause| {
            clauses.absorb(
                state,
                |local| std::mem::discriminant(clause).hash(local),
                clause_patterns(clause),
            );
        },
        &mut |expr| {
            exprs.absorb(
                state,
                |local| hash_expr_tag(expr, local),
                expr.pattern_path(),
            );
        },
        &mut |_| {},
    );
    clauses.hash.hash(hasher);
    exprs.hash.hash(hasher);
    clauses.nodes.saturating_add(exprs.nodes)
}

fn fingerprint_bearing(expr: &Expr, bearing: Bearing<'_>, state: &RandomState) -> Fingerprint {
    let mut hasher = state.build_hasher();
    hash_expr_tag(expr, &mut hasher);
    let child_nodes = match bearing {
        Bearing::Subquery { query, .. } => hash_query(query, state, &mut hasher),
        Bearing::Pattern(path) => hash_pattern(path, state, &mut hasher),
    };
    Fingerprint {
        hash: hasher.finish(),
        nodes: 1usize.saturating_add(child_nodes),
    }
}

/// The one non-bearing fingerprint fold: hashes `expr`'s tag, lets `visit`
/// traverse its direct children feeding each child's [`Fingerprint`] into the
/// shared accumulator, and returns both `visit`'s output and the completed
/// [`Fingerprint`]. Both [`fingerprint_expr`] and [`rewrite_expr`] ride this
/// fold so read and rewrite fingerprints cannot diverge.
fn fold_expr_fingerprint<T>(
    expr: &Expr,
    state: &RandomState,
    visit: impl FnOnce(&mut dyn FnMut(Fingerprint)) -> T,
) -> (T, Fingerprint) {
    let mut hasher = state.build_hasher();
    hash_expr_tag(expr, &mut hasher);
    let mut child_nodes = 0usize;
    let out = visit(&mut |child_fp| {
        child_fp.hash(&mut hasher);
        child_nodes = child_nodes.saturating_add(child_fp.nodes);
    });
    let fp = Fingerprint {
        hash: hasher.finish(),
        nodes: 1usize.saturating_add(child_nodes),
    };
    (out, fp)
}

fn fingerprint_expr(expr: &Expr, state: &RandomState) -> Fingerprint {
    if let Some(bearing) = expr.bearing() {
        return fingerprint_bearing(expr, bearing, state);
    }
    fold_expr_fingerprint(expr, state, |record| {
        expr.each_child(&mut |child| record(fingerprint_expr(child, state)));
    })
    .1
}

/// Deduplicated candidate entry: one unique expression with its referenced
/// variables and all projected aliases bound to it (preserving projection
/// order so the first unshadowed alias wins).
struct CandidateGroup<'a> {
    expr: &'a Expr,
    vars: HashSet<SmallName>,
    aliases: Vec<SmallName>,
}

struct RestatedIndex<'a> {
    state: RandomState,
    by_fingerprint: HashMap<Fingerprint, Vec<CandidateGroup<'a>>>,
}

impl<'a> RestatedIndex<'a> {
    /// Collect non-aggregating projection items that reference at least one
    /// pre-projection variable dropped by this projection.
    fn from_projections(items: &'a [Projection]) -> Option<Self> {
        let named: Vec<(SmallName, &'a Projection)> = items
            .iter()
            .enumerate()
            .filter(|(_, item)| !matches!(item.expr, Expr::Star))
            .map(|(i, item)| (SmallName::from_name(&item.output_name(i)), item))
            .collect();
        let projected: HashSet<&SmallName> = named.iter().map(|(alias, _)| alias).collect();

        let state = RandomState::new();
        let mut by_fingerprint: HashMap<Fingerprint, Vec<CandidateGroup<'a>>> = HashMap::new();

        for (alias, item) in &named {
            if is_agg_expr(&item.expr) {
                continue;
            }
            let mut raw_vars = HashSet::new();
            expr_vars(&item.expr, &mut raw_vars);
            let vars: HashSet<SmallName> = raw_vars
                .into_iter()
                .map(|v| SmallName::from_name(&v))
                .collect();
            if !vars.iter().any(|v| !projected.contains(v)) {
                continue;
            }
            let fp = fingerprint_expr(&item.expr, &state);
            let bucket = by_fingerprint.entry(fp).or_default();
            if let Some(group) = bucket.iter_mut().find(|g| g.expr == &item.expr) {
                if !group.aliases.contains(alias) {
                    group.aliases.push(alias.clone());
                }
            } else {
                bucket.push(CandidateGroup {
                    expr: &item.expr,
                    vars,
                    aliases: vec![alias.clone()],
                });
            }
        }

        (!by_fingerprint.is_empty()).then_some(Self {
            state,
            by_fingerprint,
        })
    }

    fn find_alias(
        &self,
        original: &Expr,
        fp: Fingerprint,
        shadowed: &[Vec<SmallName>],
    ) -> Option<&SmallName> {
        let is_shadowed = |name: &SmallName| shadowed.iter().any(|frame| frame.contains(name));
        let group = self
            .by_fingerprint
            .get(&fp)?
            .iter()
            .find(|g| g.expr == original)?;
        if group.vars.iter().any(is_shadowed) {
            return None;
        }
        group.aliases.iter().find(|alias| !is_shadowed(alias))
    }
}

fn rewrite_expr_with_fp(
    expr: &Expr,
    index: &RestatedIndex<'_>,
    frames: &mut Vec<Vec<SmallName>>,
) -> (Expr, Fingerprint) {
    // Aggregate calls re-evaluate over pre-projection rows; their arguments
    // must stay pre-projection and no candidate contains an aggregate.
    if is_agg_call(expr) {
        return (expr.clone(), fingerprint_expr(expr, &index.state));
    }
    let (rebuilt, fp) = if let Some(bearing) = expr.bearing() {
        (
            expr.clone(),
            fingerprint_bearing(expr, bearing, &index.state),
        )
    } else {
        fold_expr_fingerprint(expr, &index.state, |record| {
            let Ok(mapped) = try_map_scope_children::<Infallible>(expr, &mut |child, scope| {
                let (child_expr, child_fp) = match scope {
                    ChildScope::Enclosing => rewrite_expr_with_fp(child, index, frames),
                    ChildScope::Element(names) => {
                        frames.push(names);
                        let res = rewrite_expr_with_fp(child, index, frames);
                        frames.pop();
                        res
                    }
                };
                record(child_fp);
                Ok(child_expr)
            });
            mapped
        })
    };
    let out = match index.find_alias(expr, fp, frames) {
        Some(alias) => Expr::Variable(alias.clone()),
        None => rebuilt,
    };
    (out, fp)
}

fn rewrite_expr(expr: &Expr, index: &RestatedIndex<'_>, frames: &mut Vec<Vec<SmallName>>) -> Expr {
    rewrite_expr_with_fp(expr, index, frames).0
}

fn subclause_slots_mut(
    clause: &mut Clause,
) -> Option<(&[Projection], &mut [OrderItem], Option<&mut Expr>)> {
    match clause {
        Clause::With {
            items,
            group_by: None,
            distinct,
            order,
            where_clause,
            ..
        } if (!order.is_empty() || where_clause.is_some())
            && projection_aggregates(items, None, *distinct) =>
        {
            Some((items, order, where_clause.as_mut()))
        }
        Clause::Return {
            items,
            group_by: None,
            distinct,
            order,
            ..
        } if !order.is_empty() && projection_aggregates(items, None, *distinct) => {
            Some((items, order, None))
        }
        _ => None,
    }
}

/// Substitute restated non-aggregating projection items referencing dropped
/// pre-projection variables in implicit-grouping or `DISTINCT` `WITH`/`RETURN`
/// `ORDER BY` and `WHERE` subclauses with their projected column variable.
pub(crate) fn rewrite_clause(clause: &mut Clause) {
    let Some((items, order, where_clause)) = subclause_slots_mut(clause) else {
        return;
    };
    let Some(index) = RestatedIndex::from_projections(items) else {
        return;
    };
    let mut frames = Vec::new();
    for expr in order
        .iter_mut()
        .map(|item| &mut item.expr)
        .chain(where_clause)
    {
        *expr = rewrite_expr(expr, &index, &mut frames);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use relate_ir::BinaryOp;

    fn planned_clauses(cypher: &str) -> Vec<Clause> {
        let [part] = crate::plan_of(cypher)
            .parts
            .try_into()
            .unwrap_or_else(|parts: Vec<_>| {
                panic!("{cypher}: expected 1 part, got {}", parts.len())
            });
        part.clauses
    }

    #[test]
    fn rewrites_restated_grouping_expr_in_with_where_and_order_by() {
        let clauses = planned_clauses(
            "MATCH (n:Person) \
             WITH size([(n)-[:KNOWS]->(m) | 1]) AS s, count(*) AS c \
             WHERE size([(n)-[:KNOWS]->(m) | 1]) > 1 \
             RETURN s, c",
        );
        let Clause::With { where_clause, .. } = &clauses[1] else {
            panic!("expected WITH");
        };
        assert_eq!(
            where_clause.as_ref(),
            Some(&Expr::Binary {
                op: BinaryOp::Gt,
                left: Box::new(Expr::Variable(SmallName::from_name("s"))),
                right: Box::new(Expr::Int(1)),
            })
        );

        let clauses = planned_clauses(
            "MATCH (n:Person) \
             WITH size([(n)-[:KNOWS]->(m) | 1]) AS s, count(*) AS c \
             ORDER BY size([(n)-[:KNOWS]->(m) | 1]) + 1 DESC \
             RETURN s, c",
        );
        let Clause::With { order, .. } = &clauses[1] else {
            panic!("expected WITH");
        };
        assert_eq!(
            order[0].expr,
            Expr::Binary {
                op: BinaryOp::Add,
                left: Box::new(Expr::Variable(SmallName::from_name("s"))),
                right: Box::new(Expr::Int(1)),
            }
        );
    }

    #[test]
    fn skips_restated_rewrite_when_alias_shadows_or_group_by_explicit() {
        let clauses = planned_clauses(
            "UNWIND [{a: {p: 1}, b: {p: 20}, c: 10}] AS r \
             WITH r.a AS a, r.b AS b, r.c AS c \
             WITH a.p AS k, b AS a, sum(c) AS s \
             WHERE a.p > 15 \
             RETURN k, a, s",
        );
        let Clause::With { where_clause, .. } = &clauses[2] else {
            panic!("expected WITH");
        };
        assert!(matches!(
            where_clause.as_ref(),
            Some(Expr::Binary { left, .. }) if matches!(left.as_ref(), Expr::Property { .. })
        ));

        let clauses = planned_clauses(
            "MATCH (n:Person) \
             WITH n.age AS a, count(*) AS c \
             ORDER BY sum(n.age) \
             RETURN a, c",
        );
        let Clause::With { order, .. } = &clauses[1] else {
            panic!("expected WITH");
        };
        assert!(matches!(
            &order[0].expr,
            Expr::Function { args, .. } if matches!(&args[0], Expr::Property { .. })
        ));
    }

    #[test]
    fn indexes_and_rewrites_wide_distinct_and_duplicate_projections() {
        const WIDTH: usize = 3000;
        let distinct_items: Vec<Projection> = (0..WIDTH)
            .map(|i| Projection {
                expr: Expr::property(
                    Expr::Variable("n".into()),
                    SmallName::from_name(&format!("p{i}")),
                ),
                alias: Some(SmallName::from_name(&format!("a{i}"))),
                source_text: None,
            })
            .collect();
        let distinct_index = RestatedIndex::from_projections(&distinct_items)
            .expect("3000 distinct projection items produce candidates");
        assert_eq!(distinct_index.by_fingerprint.len(), WIDTH);
        assert!(distinct_index
            .by_fingerprint
            .values()
            .all(|bucket| bucket.len() == 1));

        // 3000 maps differing only by key name hash into distinct buckets.
        let distinct_maps: Vec<Projection> = (0..WIDTH)
            .map(|i| Projection {
                expr: Expr::Map(vec![(
                    format!("k{i}"),
                    Expr::property(Expr::Variable("n".into()), "p".into()),
                )]),
                alias: Some(SmallName::from_name(&format!("m{i}"))),
                source_text: None,
            })
            .collect();
        let map_index = RestatedIndex::from_projections(&distinct_maps)
            .expect("3000 distinct map projections produce candidates");
        assert_eq!(map_index.by_fingerprint.len(), WIDTH);
        assert!(map_index
            .by_fingerprint
            .values()
            .all(|bucket| bucket.len() == 1));
        let order_expr = Expr::List(distinct_items.iter().map(|p| p.expr.clone()).collect());
        let mut clause = Clause::Return {
            distinct: true,
            items: distinct_items,
            group_by: None,
            order: vec![OrderItem {
                expr: order_expr,
                ascending: true,
            }],
            skip: None,
            limit: None,
        };
        rewrite_clause(&mut clause);
        let Clause::Return { order, .. } = &clause else {
            panic!("expected RETURN");
        };
        let Expr::List(rewritten) = &order[0].expr else {
            panic!("expected list");
        };
        assert_eq!(rewritten.len(), WIDTH);
        assert_eq!(rewritten[0], Expr::Variable("a0".into()));
        assert_eq!(
            rewritten[WIDTH - 1],
            Expr::Variable(SmallName::from_name(&format!("a{}", WIDTH - 1)))
        );

        // 3000 identical expressions deduplicate to one bucket with one group.
        let dup_expr = Expr::property(Expr::Variable("n".into()), "p".into());
        let dup_items: Vec<Projection> = (0..WIDTH)
            .map(|i| Projection {
                expr: dup_expr.clone(),
                alias: Some(SmallName::from_name(&format!("a{i}"))),
                source_text: None,
            })
            .collect();
        let dup_index = RestatedIndex::from_projections(&dup_items)
            .expect("3000 identical items deduplicate to one bucket");
        assert_eq!(dup_index.by_fingerprint.len(), 1);
        assert_eq!(
            dup_index
                .by_fingerprint
                .values()
                .next()
                .expect("single bucket is present")
                .len(),
            1
        );
        let mut dup_clause = Clause::Return {
            distinct: true,
            items: dup_items,
            group_by: None,
            order: vec![OrderItem {
                expr: Expr::List(vec![dup_expr; WIDTH]),
                ascending: true,
            }],
            skip: None,
            limit: None,
        };
        rewrite_clause(&mut dup_clause);
        let Clause::Return { order, .. } = &dup_clause else {
            panic!("expected RETURN");
        };
        let Expr::List(rewritten) = &order[0].expr else {
            panic!("expected list");
        };
        assert!(rewritten.iter().all(|e| *e == Expr::Variable("a0".into())));
    }
}
