//! The one edge table of [`Expr`]: its expression children and its
//! structural (non-expression) children in one visit-ordered enumeration,
//! in a shared and a mutable spelling generated from a single definition.

use super::{
    Expr, ExprKind, InterpPart, LabelExpr, MapProjectionItem, PatternPath, PropertyKey, Statement,
    SubscriptKind,
};
use relate_model::Spanned;

/// One direct child of an [`Expr`] node, in the table's visit order.
///
/// The visit order is part of the contract: a pattern or subquery edge comes
/// before the node's expression children and a label edge after them, so a
/// walker that visits edges as they arrive reproduces the documented order
/// without a second pass.
#[derive(Debug)]
pub enum ExprEdge<'a> {
    /// An expression child: operand, argument, list/map item, CASE arm,
    /// comprehension or reduce body, subscript part, interpolation embed.
    Expr(&'a Expr),
    /// The pattern of a pattern comprehension, pattern predicate or
    /// `shortestPath()`.
    Pattern(&'a Spanned<PatternPath>),
    /// The nested statement of an `EXISTS`/`COUNT`/`COLLECT` subquery.
    Subquery(&'a Statement),
    /// The label expression of a `HasLabel`.
    Label(&'a LabelExpr),
}

/// Mutable twin of [`ExprEdge`].
#[derive(Debug)]
pub enum ExprEdgeMut<'a> {
    /// See [`ExprEdge::Expr`].
    Expr(&'a mut Expr),
    /// See [`ExprEdge::Pattern`].
    Pattern(&'a mut Spanned<PatternPath>),
    /// See [`ExprEdge::Subquery`].
    Subquery(&'a mut Statement),
    /// See [`ExprEdge::Label`].
    Label(&'a mut LabelExpr),
}

/// Expands the one exhaustive `Expr` match into the shared or the mutable
/// edge enumeration: `$r` is the borrow (`&` or `&mut`), `$iter` the matching
/// iterator method, `$edge` the output enum (`ExprEdge` or `ExprEdgeMut`), `$f` the
/// fallible sink. Every edge, expression or structural, is listed once and
/// in visit order, so the two spellings cannot drift and nothing is dropped.
macro_rules! edge_table {
    (@expr $f:ident, $edge:ident, $e:expr) => { $f($edge::Expr($e))? };
    (@exprs $f:ident, $edge:ident, $e:expr) => {
        for x in $e {
            $f($edge::Expr(x))?;
        }
    };
    (@opt $f:ident, $edge:ident, $e:expr) => {
        if let Some(x) = $e {
            $f($edge::Expr(x))?;
        }
    };
    ($self:expr, [$($r:tt)+], $iter:ident, $edge:ident, $f:ident) => {
        match $self {
            ExprKind::Literal(_)
            | ExprKind::Variable(_)
            | ExprKind::Parameter(_)
            | ExprKind::OptionValuePlaceholder
            | ExprKind::CaseOperand
            | ExprKind::CountStar
            | ExprKind::Star => {}
            ExprKind::List(items) | ExprKind::PathConstruct(items) => {
                edge_table!(@exprs $f, $edge, items.$iter())
            }
            ExprKind::Map(pairs) => {
                edge_table!(@exprs $f, $edge, pairs.$iter().map(|p| $($r)+ p.value))
            }
            ExprKind::StringInterp(parts) => {
                for part in parts.$iter() {
                    match part {
                        InterpPart::Interp(e) => edge_table!(@expr $f, $edge, $($r)+ **e),
                        InterpPart::Text(_) => {}
                    }
                }
            }
            ExprKind::Property(p) => {
                edge_table!(@expr $f, $edge, $($r)+ p.expr);
                if let PropertyKey::Dynamic(key) = $($r)+ p.key {
                    edge_table!(@expr $f, $edge, key);
                }
            }
            ExprKind::FunctionCall(fc) => edge_table!(@exprs $f, $edge, fc.args.$iter()),
            ExprKind::Binary(b) => edge_table!(@exprs $f, $edge, [$($r)+ b.left, $($r)+ b.right]),
            ExprKind::Unary(u) => edge_table!(@expr $f, $edge, $($r)+ u.expr),
            ExprKind::Comparison(c) => {
                edge_table!(@exprs $f, $edge, [$($r)+ c.left, $($r)+ c.right])
            }
            ExprKind::In(i) => edge_table!(@exprs $f, $edge, [$($r)+ i.expr, $($r)+ i.list]),
            ExprKind::IsNull(x) => edge_table!(@expr $f, $edge, $($r)+ x.expr),
            ExprKind::IsType(x) => edge_table!(@expr $f, $edge, $($r)+ x.expr),
            ExprKind::IsNormalized(x) => edge_table!(@expr $f, $edge, $($r)+ x.expr),
            ExprKind::ChronologicalCompare(c) => {
                edge_table!(@exprs $f, $edge, [$($r)+ c.left, $($r)+ c.right])
            }
            ExprKind::StringMatch(m) => {
                edge_table!(@exprs $f, $edge, [$($r)+ m.left, $($r)+ m.right])
            }
            ExprKind::Case(c) => {
                edge_table!(@opt $f, $edge, $($r)+ c.operand);
                for w in c.whens.$iter() {
                    edge_table!(@exprs $f, $edge, [$($r)+ w.condition, $($r)+ w.result]);
                }
                edge_table!(@opt $f, $edge, $($r)+ c.else_expr);
            }
            ExprKind::ListComprehension(lc) => {
                edge_table!(@expr $f, $edge, $($r)+ lc.list_expr);
                edge_table!(@opt $f, $edge, $($r)+ lc.where_expr);
                edge_table!(@opt $f, $edge, $($r)+ lc.map_expr);
            }
            ExprKind::MapComprehension(mc) => {
                edge_table!(@expr $f, $edge, $($r)+ mc.source_expr);
                edge_table!(@opt $f, $edge, $($r)+ mc.where_expr);
                edge_table!(@exprs $f, $edge, [$($r)+ mc.key_expr, $($r)+ mc.value_expr]);
            }
            ExprKind::PatternComprehension(pc) => {
                $f($edge::Pattern($($r)+ pc.pattern))?;
                edge_table!(@opt $f, $edge, $($r)+ pc.where_expr);
                edge_table!(@expr $f, $edge, $($r)+ pc.map_expr);
            }
            ExprKind::Reduce(r) => edge_table!(@exprs $f, $edge,
                [$($r)+ r.init_expr, $($r)+ r.list_expr, $($r)+ r.expression]),
            ExprKind::AllReduce(r) => edge_table!(@exprs $f, $edge,
                [$($r)+ r.init_expr, $($r)+ r.list_expr, $($r)+ r.expression, $($r)+ r.predicate]),
            ExprKind::Subscript(s) => {
                edge_table!(@expr $f, $edge, $($r)+ s.expr);
                match $($r)+ s.kind {
                    SubscriptKind::Index(index) => edge_table!(@expr $f, $edge, index),
                    SubscriptKind::Slice { from, to } => {
                        edge_table!(@opt $f, $edge, from);
                        edge_table!(@opt $f, $edge, to);
                    }
                }
            }
            ExprKind::Quantifier(q) => {
                edge_table!(@expr $f, $edge, $($r)+ q.list);
                edge_table!(@opt $f, $edge, $($r)+ q.predicate);
            }
            ExprKind::HasLabel(h) => {
                edge_table!(@expr $f, $edge, $($r)+ h.expr);
                $f($edge::Label($($r)+ h.label_expr))?;
            }
            ExprKind::Paren(inner) => edge_table!(@expr $f, $edge, $($r)+ **inner),
            ExprKind::MapProjection(mp) => {
                edge_table!(@expr $f, $edge, $($r)+ mp.expr);
                for item in mp.items.$iter() {
                    match item {
                        MapProjectionItem::KeyValue(_, v) => edge_table!(@expr $f, $edge, v),
                        MapProjectionItem::AllProperties
                        | MapProjectionItem::Property(_)
                        | MapProjectionItem::Variable(_) => {}
                    }
                }
            }
            ExprKind::ExistsSubquery(s) => $f($edge::Subquery($($r)+ s.statement))?,
            ExprKind::CountSubquery(s) => $f($edge::Subquery($($r)+ s.statement))?,
            ExprKind::CollectSubquery(s) => $f($edge::Subquery($($r)+ s.statement))?,
            ExprKind::ShortestPath(s) => $f($edge::Pattern($($r)+ s.pattern))?,
            ExprKind::PatternPredicate(p) => $f($edge::Pattern($($r)+ p.pattern))?,
        }
    };
}

impl Expr {
    /// Feeds every direct child of this node to `f`, in visit order, stopping
    /// at the first error. The one enumeration of the model's edges: a
    /// pattern or subquery edge precedes the expression children, a label
    /// edge follows them, and expression children appear in source order
    /// (operands, arguments, list/map items, CASE arms, comprehension and
    /// reduce bodies, subscript parts, interpolation embeds). A walker that
    /// consumes edges as they arrive needs no allocation and no second pass.
    /// The underlying match is exhaustive (no catch-all), so a later variant
    /// fails compilation.
    pub fn try_for_each_edge<'a, E>(
        &'a self,
        mut f: impl FnMut(ExprEdge<'a>) -> Result<(), E>,
    ) -> Result<(), E> {
        edge_table!(&self.kind, [&], iter, ExprEdge, f);
        Ok(())
    }

    /// Mutable twin of [`Self::try_for_each_edge`], generated from the same
    /// table.
    pub fn try_for_each_edge_mut<'a, E>(
        &'a mut self,
        mut f: impl FnMut(ExprEdgeMut<'a>) -> Result<(), E>,
    ) -> Result<(), E> {
        edge_table!(&mut self.kind, [&mut], iter_mut, ExprEdgeMut, f);
        Ok(())
    }
}
