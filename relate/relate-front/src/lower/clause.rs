use super::expr::*;
use super::*;

use relate_names::SmallName;

pub(super) fn lower_clause(c: &cl::Clause) -> Result<mdb::Clause> {
    Ok(match c {
        cl::Clause::Match(m) => {
            // ADR-0678's window split runs before the clause is built, so
            // the SEARCH clause carries its own score half (the entity
            // half stays the MATCH's `where_clause`).
            let halves = split_match_where(m)?;
            mdb::Clause::Match {
                optional: m.optional,
                match_mode: match m.match_mode {
                    cl::MatchMode::DifferentRelationships => mdb::MatchMode::DifferentRelationships,
                    cl::MatchMode::RepeatableElements => mdb::MatchMode::RepeatableElements,
                },
                patterns: {
                    let mut patterns = lower_paths(&m.pattern)?;
                    apply_scan_hints(&mut patterns, &m.using_scan);
                    patterns
                },
                where_clause: halves.entity,
                // Carried for the plan-time hint notifications (ADR-0363); the
                // planner steers nothing by them.
                using_index: m.using_index.clone(),
                using_join: m.using_join.clone(),
                search: lower_boxed(m.search.as_ref(), |search| {
                    lower_search_clause(search, halves.score)
                })?,
            }
        }
        cl::Clause::Create(cr) => mdb::Clause::Create {
            patterns: lower_paths(&cr.pattern)?,
            span: cr.span,
        },
        cl::Clause::Merge(mg) => mdb::Clause::Merge {
            pattern: lower_path(&mg.pattern)?,
            on_create: lower_set_items(&mg.on_create)?,
            on_match: lower_set_items(&mg.on_match)?,
            span: mg.span,
        },
        cl::Clause::Delete(d) => mdb::Clause::Delete {
            detach: d.detach,
            expressions: map_exprs(&d.expressions)?,
            span: d.span,
        },
        cl::Clause::Set(s) => mdb::Clause::Set {
            items: lower_set_items(&s.items)?,
            span: s.span,
        },
        cl::Clause::Remove(r) => mdb::Clause::Remove {
            items: lower_remove_items(&r.items)?,
            span: r.span,
        },
        cl::Clause::Return(r) => mdb::Clause::Return {
            distinct: r.distinct,
            group_by: lower_group_by(&r.group_by, &r.items)?,
            items: lower_projections(&r.items)?,
            order: lower_order(&r.order_by)?,
            skip: r.skip.as_ref().map(lower_expr).transpose()?,
            limit: r.limit.as_ref().map(lower_expr).transpose()?,
        },
        cl::Clause::With(w) => mdb::Clause::With {
            distinct: w.distinct,
            group_by: lower_group_by(&w.group_by, &w.items)?,
            items: lower_projections(&w.items)?,
            order: lower_order(&w.order_by)?,
            skip: w.skip.as_ref().map(lower_expr).transpose()?,
            limit: w.limit.as_ref().map(lower_expr).transpose()?,
            where_clause: w.where_expr.as_ref().map(lower_expr).transpose()?,
            origin: match w.origin {
                cl::WithOrigin::Explicit => mdb::WithOrigin::Explicit,
                cl::WithOrigin::Let => mdb::WithOrigin::Let,
                cl::WithOrigin::Filter => mdb::WithOrigin::Filter,
            },
        },
        cl::Clause::Unwind(u) => mdb::Clause::Unwind {
            expression: lower_expr(&u.expr)?,
            alias: u.alias.clone(),
        },
        cl::Clause::CallProcedure(p) => mdb::Clause::Call {
            name: p.procedure.clone(),
            // The one passing-mode value, lowered once: the explicit
            // positional list or the implicit form — the clause's own
            // fact from here on, never a bool beside a bare slice.
            args: if p.explicit_args {
                mdb::CallArgs::Explicit(map_exprs(&p.args)?)
            } else {
                mdb::CallArgs::Implicit
            },
            yield_items: lower_yield_items(p),
            optional: p.optional,
            where_clause: p.where_expr.as_ref().map(lower_expr).transpose()?,
            span: p.span,
        },
        // Schema DDL and the catalog/SHOW family lower as one unit in
        // `lower_schema_ddl`: the `CREATE/DROP INDEX` shapes the IR models
        // natively, with every other schema/catalog spelling riding to
        // the planner unchanged as the catalog passthrough.
        cl::Clause::CreateIndex(_)
        | cl::Clause::DropIndex(_)
        | cl::Clause::CreateConstraint(_)
        | cl::Clause::DropConstraint(_)
        | cl::Clause::ShowIndexes(_)
        | cl::Clause::ShowFunctions(_)
        | cl::Clause::ShowConstraints(_)
        | cl::Clause::ShowDatabases(_)
        | cl::Clause::ShowRoles(_)
        | cl::Clause::ShowServers(_)
        | cl::Clause::ShowUsers(_)
        | cl::Clause::ShowProcedures(_)
        | cl::Clause::ShowSettings(_)
        | cl::Clause::ShowTransactions(_)
        | cl::Clause::TerminateTransactions(_)
        | cl::Clause::ShowGraphType(_)
        | cl::Clause::ShowCurrentGraphType(_)
        | cl::Clause::CreateGraphType(_)
        | cl::Clause::AlterCurrentGraphType(_)
        | cl::Clause::AlterDatabase(_) => lower_schema_ddl(c)?,
        cl::Clause::Finish(_) => mdb::Clause::Finish,
        cl::Clause::LoadCSV(l) => mdb::Clause::LoadCsv {
            with_headers: l.with_headers,
            url: lower_expr(&l.source)?,
            variable: l.alias.clone(),
            field_terminator: l.field_terminator.clone(),
        },
        cl::Clause::CallSubquery(cs) => mdb::Clause::CallSubquery {
            query: Box::new(lower_statement_impl(&cs.statement)?),
            optional: cs.optional,
            scope: match &cs.scope {
                cl::CallScope::None => mdb::CallScope::None,
                cl::CallScope::Wildcard => mdb::CallScope::Wildcard,
                cl::CallScope::Vars(vars) => mdb::CallScope::Vars(vars.clone()),
            },
            in_transactions: cs
                .in_transactions
                .as_ref()
                .map(lower_in_transactions)
                .transpose()?,
            origin: lower_call_origin(&cs.origin),
        },
        cl::Clause::StandaloneOrderBy(_) => {
            // Never reached: lower_clauses intercepts the paging clause
            // and lowers it as one horizon-preserving WITH * per stage
            // (lower/mod.rs) — that is the one implementation.
            unreachable!("lower_clauses intercepts StandaloneOrderBy before lower_clause")
        }
        cl::Clause::Foreach(f) => mdb::Clause::Foreach {
            variable: f.variable.clone(),
            list: lower_expr(&f.list_expr)?,
            clauses: lower_clauses(&f.clauses)?,
            span: f.span,
        },
        cl::Clause::Conditional(c) => mdb::Clause::Conditional {
            branches: c
                .branches
                .iter()
                .map(|b| Ok((lower_expr(&b.predicate)?, lower_statement_impl(&b.body)?)))
                .collect::<Result<Vec<_>>>()?,
            else_query: lower_boxed(c.else_body.as_ref(), lower_statement_impl)?,
        },
        cl::Clause::Use(use_clause) => mdb::Clause::Use {
            graph: lower_expr(&use_clause.graph_expr)?,
        },
    })
}

/// A `CALL` clause's yield tail, lowered from the one `YieldList` model
/// into the IR's typed `YieldItems`: no `YIELD`, `YIELD *`, or the explicit
/// alias-preserving pairs. No sentinel name crosses the boundary.
fn lower_yield_items(p: &cl::CallProcedureClause) -> mdb::YieldItems {
    match p.yields.mode() {
        relate_parser::YieldMode::Star => mdb::YieldItems::Star,
        relate_parser::YieldMode::Default => mdb::YieldItems::Default,
        relate_parser::YieldMode::Named => mdb::YieldItems::Named(
            p.yields
                .pairs()
                .map(|(name, alias, _)| (name.clone(), alias.cloned()))
                .collect(),
        ),
    }
}

/// The shape the native IR `CreateIndex` clause models: a node index on one
/// label and one property, no extra properties, no `OPTIONS`, RANGE kind, and
/// a literal (or absent) name. Every other `CREATE INDEX` spelling falls to
/// the catalog path, which owns the full shape matrix.
fn is_legacy_range_form(ix: &cl::CreateIndexClause) -> bool {
    ix.entity_type == cl::SchemaEntityType::Node
        && ix.labels.len() == 1
        && ix.properties.len() == 1
        && ix.with_properties.is_empty()
        && matches!(ix.options, cl::OptionsForm::Absent)
        && matches!(&ix.kind, cl::IndexKind::Range)
        && ix
            .name
            .as_ref()
            .is_none_or(|n| matches!(n, cl::SchemaName::Literal(_)))
}

/// Schema DDL and catalog clauses. `CREATE INDEX`/`DROP INDEX` have
/// native IR forms, but only for the shapes the support matrix covers:
/// the single-label, single-property, no-options range index (named with
/// a literal name or unnamed), and the drop targets split between the
/// legacy `ON :Label(property)` spelling and a literal index name. Every
/// other schema/catalog spelling — an unsupported index shape, or any of
/// the constraint/SHOW/administration clauses — passes through to the
/// planner unchanged as the catalog fallback, which routes it to the
/// catalog layer.
fn lower_schema_ddl(c: &cl::Clause) -> Result<mdb::Clause> {
    Ok(match c {
        cl::Clause::CreateIndex(ix) if is_legacy_range_form(ix) => mdb::Clause::CreateIndex {
            name: schema_name_opt(&ix.name)?,
            if_not_exists: ix.if_not_exists,
            label: ix.labels[0].clone(),
            property: ix.properties[0].clone(),
        },
        cl::Clause::DropIndex(ix)
            if ix.legacy_target.is_some() || matches!(ix.name, cl::SchemaName::Literal(_)) =>
        {
            mdb::Clause::DropIndex {
                if_exists: ix.if_exists,
                target: match &ix.legacy_target {
                    Some((label, property)) => mdb::DropIndexTarget::Schema {
                        label: label.clone(),
                        property: property.clone(),
                    },
                    None => mdb::DropIndexTarget::Name(schema_name(&ix.name)?),
                },
            }
        }
        _ => mdb::Clause::Catalog(Box::new(c.clone())),
    })
}

pub(super) fn schema_name(n: &cl::SchemaName) -> Result<String> {
    match n {
        cl::SchemaName::Literal(s) => Ok(s.clone()),
        cl::SchemaName::Parameter(_) => Err(nyi("schema name parameter")),
    }
}

/// The lowering of a `CALL` subquery's origin (parser → IR), one variant
/// to one variant. The parameter-import contract lowers its types through
/// the one [`lower_type_expr`] every type expression lowers through.
fn lower_call_origin(origin: &cl::CallOrigin) -> mdb::CallOrigin {
    match origin {
        cl::CallOrigin::Written => mdb::CallOrigin::Written,
        cl::CallOrigin::BracedBlock => mdb::CallOrigin::BracedBlock,
        cl::CallOrigin::Synthesized => mdb::CallOrigin::Synthesized,
        cl::CallOrigin::LocalProcedure { name, output } => mdb::CallOrigin::LocalProcedure {
            name: name.clone(),
            output: match output {
                cl::ProcedureOutput::Void => mdb::ProcedureOutput::Void,
                cl::ProcedureOutput::Yields => mdb::ProcedureOutput::Yields,
            },
        },
        cl::CallOrigin::LocalCallableImport { imports } => mdb::CallOrigin::LocalCallableImport {
            imports: imports
                .iter()
                .map(|import| mdb::ScopeImport {
                    name: import.name.clone(),
                    param: import.param.clone(),
                    type_expr: lower_type_expr(&import.type_expr),
                })
                .collect(),
        },
    }
}

pub(super) fn lower_in_transactions(t: &cl::InTransactionsClause) -> Result<mdb::InTransactions> {
    Ok(mdb::InTransactions {
        concurrency: match &t.concurrency {
            cl::Concurrency::Sequential => mdb::Concurrency::Sequential,
            cl::Concurrency::DefaultUnspecified => mdb::Concurrency::Default,
            cl::Concurrency::Value(expr) => mdb::Concurrency::Value(lower_expr(expr)?),
        },
        batch_size: t.batch_size.as_ref().map(lower_expr).transpose()?,
        on_error: match &t.on_error {
            cl::OnErrorMode::Fail => mdb::OnError::Fail,
            cl::OnErrorMode::Continue => mdb::OnError::Continue,
            cl::OnErrorMode::Break => mdb::OnError::Break,
            cl::OnErrorMode::Retry { duration, fallback } => mdb::OnError::Retry {
                duration: duration.as_ref().map(lower_expr).transpose()?,
                fallback: match fallback {
                    cl::RetryFallback::Fail => mdb::RetryFallback::Fail,
                    cl::RetryFallback::Continue => mdb::RetryFallback::Continue,
                    cl::RetryFallback::Break => mdb::RetryFallback::Break,
                },
            },
        },
        report_status: t.report_status.clone(),
        disjoint: match t.disjoint.as_ref() {
            Some(disjoint) => lower_disjoint_by(disjoint)?,
            None => mdb::DisjointBy::Absent,
        },
    })
}

pub(super) fn lower_disjoint_by(d: &cl::DisjointBy) -> Result<mdb::DisjointBy> {
    Ok(match d {
        cl::DisjointBy::Expressions(exprs) => {
            mdb::DisjointBy::Expressions(exprs.iter().map(lower_expr).collect::<Result<Vec<_>>>()?)
        }
        cl::DisjointBy::Auto => mdb::DisjointBy::Auto,
        cl::DisjointBy::None => mdb::DisjointBy::None,
    })
}

pub(super) fn schema_name_opt(n: &Option<cl::SchemaName>) -> Result<Option<String>> {
    n.as_ref().map(schema_name).transpose()
}

pub(super) fn lower_projections(items: &[cl::ReturnItem]) -> Result<Vec<mdb::Projection>> {
    items
        .iter()
        .map(|i| {
            Ok(mdb::Projection {
                source_text: i.source_text.clone(),
                expr: lower_expr(&i.expr)?,
                alias: i.alias.clone(),
            })
        })
        .collect()
}

pub fn lower_order(items: &[cl::OrderByItem]) -> Result<Vec<mdb::OrderItem>> {
    items
        .iter()
        .map(|o| {
            Ok(mdb::OrderItem {
                expr: lower_expr(&o.expr)?,
                ascending: !o.descending,
            })
        })
        .collect()
}

pub(super) fn lower_set_items(items: &[cl::SetItem]) -> Result<Vec<mdb::SetItem>> {
    items
        .iter()
        .map(|s| match &s.kind {
            cl::SetItemKind::LabelsFunction { target, op, value } => {
                Ok(mdb::SetItem::LabelsFunction {
                    target: lower_expr(target)?,
                    value: lower_expr(value)?,
                    op: match op {
                        cl::LabelsFunctionOp::Overwrite => mdb::LabelsFunctionOp::Overwrite,
                        cl::LabelsFunctionOp::Extend => mdb::LabelsFunctionOp::Extend,
                        cl::LabelsFunctionOp::Remove => mdb::LabelsFunctionOp::Remove,
                    },
                })
            }
            cl::SetItemKind::Labels(set) => Ok(mdb::SetItem::Labels {
                target: mdb::Expr::Variable(set.variable.clone()),
                labels: set
                    .labels
                    .iter()
                    .map(lower_label_expr)
                    .collect::<Result<_>>()?,
            }),
            cl::SetItemKind::Property { target, value } => Ok(mdb::SetItem::Property {
                target: lower_property(target)?,
                value: lower_expr(value)?,
            }),
            cl::SetItemKind::Variable {
                variable,
                value,
                op,
            } => {
                let target = mdb::Expr::Variable(variable.clone());
                let value = lower_expr(value)?;
                match op {
                    cl::VariableSetOp::Merge => Ok(mdb::SetItem::MergeMap { target, value }),
                    cl::VariableSetOp::Assign => Ok(mdb::SetItem::ReplaceAll { target, value }),
                }
            }
        })
        .collect()
}

pub(super) fn lower_remove_items(items: &[cl::RemoveItem]) -> Result<Vec<mdb::RemoveItem>> {
    items
        .iter()
        .map(|r| match &r.kind {
            cl::RemoveItemKind::Labels(set) => Ok(mdb::RemoveItem::Labels {
                target: mdb::Expr::Variable(set.variable.clone()),
                labels: set
                    .labels
                    .iter()
                    .map(lower_label_expr)
                    .collect::<Result<_>>()?,
            }),
            cl::RemoveItemKind::Property(p) => Ok(mdb::RemoveItem::Property {
                target: lower_property(p)?,
            }),
        })
        .collect()
}

/// The two halves of a searching MATCH's outer WHERE (ADR-0678's window
/// split), each a folded `AND` chain. Which half a conjunct belongs to,
/// and why, is [`split_match_where`]'s one statement of the rule.
struct MatchWhereHalves {
    entity: Option<mdb::Expr>,
    score: Option<mdb::Expr>,
}

/// ADR-0678's window split, one lowering for both halves: a searching
/// MATCH's outer WHERE splits at its top-level `AND` conjuncts (the one
/// canonical [`flatten_binary`](crate::ast::tree::flatten_binary),
/// paren-transparent so `(a AND s)` splits like its paren-free spelling) —
/// the conjuncts that never mention a `SCORE AS` variable stay the
/// MATCH's `where_clause`, the mentioning ones become the SEARCH clause's
/// `post_where`. Which half carries which conjunct, and why the score
/// cannot join the window's count, is `SearchClause::post_where`'s
/// contract — the one statement of the rule (ADR-0678). A MATCH with no
/// SEARCH, no score variable, or a WHERE that never
/// reads it lowers exactly as before — the whole WHERE restricts, no
/// post-filter.
fn split_match_where(m: &cl::MatchClause) -> Result<MatchWhereHalves> {
    let Some(where_expr) = &m.where_expr else {
        return Ok(MatchWhereHalves {
            entity: None,
            score: None,
        });
    };
    let score_vars: Vec<_> = crate::ast::collect::search_score_vars(m).collect();
    if score_vars.is_empty() {
        return Ok(MatchWhereHalves {
            entity: Some(lower_expr(where_expr)?),
            score: None,
        });
    }
    let mut conjuncts = Vec::new();
    crate::ast::tree::flatten_binary(where_expr, "AND", &mut conjuncts);
    // The score half is the whole-tree mention test (ADR-0678's split):
    // a score reference inside a correlated subquery or comprehension
    // body is still a score conjunct — the scope collector would miss
    // it, and the pattern-side probe would then evaluate the conjunct
    // with no score binding at all.
    let (score_side, entity_side): (Vec<&cl::Expr>, Vec<&cl::Expr>) =
        conjuncts.into_iter().partition(|conjunct| {
            score_vars
                .iter()
                .any(|name| crate::ast::collect::expr_mentions_variable(conjunct, name))
        });
    // Each side folds back through the IR's one conjunction constructor
    // (left-associative `AND`: each conjunct becomes the right child of
    // the chain built so far) — `lower_expr` lowers each conjunct
    // unconditionally, with no constant-folding of its own.
    let lowered = |side: Vec<&cl::Expr>| -> Result<Option<mdb::Expr>> {
        Ok(mdb::Expr::conjunction(
            side.into_iter()
                .map(lower_expr)
                .collect::<Result<Vec<_>>>()?,
        ))
    };
    Ok(MatchWhereHalves {
        entity: lowered(entity_side)?,
        score: lowered(score_side)?,
    })
}

/// Lowers a CIP-278 `SEARCH` clause: the bound variable, its source
/// specification, the score variable, and the outer WHERE's
/// score-referencing half (ADR-0678's window split — see
/// [`split_match_where`]).
fn lower_search_clause(
    search: &cl::SearchClause,
    post_where: Option<mdb::Expr>,
) -> Result<mdb::SearchClause> {
    Ok(mdb::SearchClause {
        binding_var: search.binding_var.clone(),
        spec: lower_search_spec(&search.binding_var, &search.spec)?,
        score_var: search.score_var.clone(),
        post_where,
    })
}

/// Lowers a `<source specification clause>`: one index
/// specification or a (possibly nested) combined one.
fn lower_search_spec(binding_var: &SmallName, spec: &cl::SearchSpec) -> Result<mdb::SearchSpec> {
    Ok(match spec {
        cl::SearchSpec::Index(spec) => {
            // The kind rides both the IR (the executor's source dispatch)
            // and the filter lowering (ADR-0714's per-kind predicate
            // grammar) through the one `From` conversion (the
            // `SearchOp`→`BinaryOp` idiom beside it).
            let kind: mdb::SearchKind = spec.kind.into();
            mdb::SearchSpec::Index(Box::new(mdb::SearchIndexSpec {
                kind,
                // Map-bridge feed: the IR's index name is catalog-facing
                // (a stored index reference), rendered once here.
                index_name: spec.index_name.to_string(),
                for_expr: lower_expr(&spec.for_expr)?,
                analyzer: lower_boxed(spec.analyzer.as_ref(), lower_expr)?,
                filters: super::search_filter::lower_search_filters(
                    binding_var,
                    kind,
                    &spec.for_expr,
                    spec.inner_where.as_ref(),
                )?,
                offset_expr: lower_boxed(spec.offset_expr.as_ref(), lower_expr)?,
                limit_expr: lower_expr(&spec.limit_expr)?,
            }))
        }
        cl::SearchSpec::Combine(spec) => mdb::SearchSpec::Combine(mdb::SearchCombineSpec {
            sources: spec
                .sources
                .iter()
                .map(|source| {
                    Ok(mdb::SearchWeightedSource {
                        spec: lower_search_spec(binding_var, &source.spec)?,
                        score_var: source.score_var.clone(),
                        weight_expr: lower_boxed(source.weight_expr.as_ref(), lower_expr)?,
                    })
                })
                .collect::<Result<Vec<_>>>()?,
            constant_expr: lower_boxed(spec.constant_expr.as_ref(), lower_expr)?,
            limit_expr: lower_boxed(spec.limit_expr.as_ref(), lower_expr)?,
        }),
    })
}

#[cfg(test)]
#[path = "clause_tests.rs"]
mod tests;
