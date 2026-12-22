//! The quantified path pattern's predicate classification — the one
//! policy every pattern engine reads: which of a quantification's
//! predicates run per hop (*eager*) and which read a name only a later
//! element of the path declares (*deferred*), and so cannot be decided
//! until that name binds. The binding-name enumerators sit here too: the
//! classification's vocabulary and the executor's group vocabulary are
//! one spelling.

use std::collections::HashSet;

use relate_names::SmallName;

use crate::{Expr, PathPattern, PatternElement, QuantifiedPathPattern};

use super::vars::expr_vars;

/// Every name one pattern element binds — a node's or relationship's
/// variable, a quantified group's whole vocabulary
/// ([`each_group_binding_name`]).
pub fn each_element_binding_name(element: &PatternElement, f: &mut impl FnMut(&SmallName)) {
    match element {
        PatternElement::Node(np) => np.variable.iter().for_each(f),
        PatternElement::Relationship(rp) => rp.variable.iter().for_each(f),
        PatternElement::Quantified(qpp) => each_group_binding_name(qpp, f),
    }
}

/// A quantified group's whole binding vocabulary — its inner elements'
/// names (nested groups included) then its own subpath variable.
pub fn each_group_binding_name(qpp: &QuantifiedPathPattern, f: &mut impl FnMut(&SmallName)) {
    for inner in &qpp.elements {
        each_element_binding_name(inner, f);
    }
    if let Some(name) = &qpp.subpath_variable {
        f(name);
    }
}

/// Every predicate a quantified pattern carries: each inner element's own
/// `WHERE` in pattern order, then the pattern-level `WHERE`.
pub fn qpp_predicates(qpp: &QuantifiedPathPattern) -> impl Iterator<Item = &Expr> {
    qpp.elements
        .iter()
        .filter_map(|element| match element {
            PatternElement::Node(node) => node.where_clause.as_ref(),
            PatternElement::Relationship(rel) => rel.where_clause.as_ref(),
            PatternElement::Quantified(_) => None,
        })
        .chain(qpp.where_clause.as_ref())
}

/// One quantification's predicates, classified once.
pub struct QppPredicateSplit<'a> {
    /// Predicates every name of which is bound when a hop completes
    /// (the group's own names, or names an earlier element or the entering
    /// row binds): checked per hop.
    pub eager: Vec<&'a Expr>,
    /// Predicates reading a name that only an element *after* the
    /// quantification declares and the group itself does not: they are
    /// evaluated per iteration against that name's final binding.
    pub deferred: Vec<&'a Expr>,
}

/// Classify the predicates of the quantified element at `elements[index]`
/// against the elements that follow it. `None` when that element is not a
/// quantification.
pub fn qpp_predicate_split(
    elements: &[PatternElement],
    index: usize,
) -> Option<QppPredicateSplit<'_>> {
    let Some(PatternElement::Quantified(qpp)) = elements.get(index) else {
        return None;
    };
    let mut own = HashSet::new();
    each_group_binding_name(qpp, &mut |name| {
        own.insert(name.to_string());
    });
    let mut later = HashSet::new();
    for element in &elements[index + 1..] {
        each_element_binding_name(element, &mut |name| {
            later.insert(name.to_string());
        });
    }
    let mut split = QppPredicateSplit {
        eager: Vec::new(),
        deferred: Vec::new(),
    };
    for predicate in qpp_predicates(qpp) {
        let mut vars = HashSet::new();
        expr_vars(predicate, &mut vars);
        if vars.iter().any(|v| later.contains(v) && !own.contains(v)) {
            split.deferred.push(predicate);
        } else {
            split.eager.push(predicate);
        }
    }
    Some(split)
}

/// Whether any quantification of `path` carries a deferred predicate
/// ([`qpp_predicate_split`]) — the one decline fact the fast operators
/// (frontier NFA, shortest route, junction split, reversal) read: their
/// per-hop machinery cannot hold a predicate whose name binds after the
/// group, so the GPM walker answers.
pub fn path_defers_qpp_predicates(path: &PathPattern) -> bool {
    (0..path.elements.len()).any(|index| {
        qpp_predicate_split(&path.elements, index).is_some_and(|split| !split.deferred.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NodePattern, RelPattern};

    fn named_node(name: &str) -> NodePattern {
        NodePattern {
            variable: Some(name.into()),
            ..NodePattern::anonymous()
        }
    }

    fn one_hop() -> RelPattern {
        RelPattern::anonymous()
    }

    fn var(name: &str) -> Expr {
        Expr::Variable(name.into())
    }

    /// `(x)((a)-->(b) WHERE <pred>)*(u)` with `pred` over the given name.
    fn path_over(name: &str) -> Vec<PatternElement> {
        let mut group = named_node("a");
        group.where_clause = Some(var(name));
        vec![
            PatternElement::Node(named_node("x")),
            PatternElement::Quantified(QuantifiedPathPattern {
                subpath_variable: None,
                elements: vec![
                    PatternElement::Node(group),
                    PatternElement::Relationship(one_hop()),
                    PatternElement::Node(named_node("b")),
                ],
                where_clause: None,
                min: 0,
                max: None,
            }),
            PatternElement::Node(named_node("u")),
        ]
    }

    #[test]
    fn a_later_declared_name_defers_the_predicate() {
        let elements = path_over("u");
        let split = qpp_predicate_split(&elements, 1).unwrap();
        assert_eq!((split.eager.len(), split.deferred.len()), (0, 1));
    }

    #[test]
    fn group_and_earlier_names_stay_eager() {
        for name in ["a", "b", "x"] {
            let elements = path_over(name);
            let split = qpp_predicate_split(&elements, 1).unwrap();
            assert_eq!((split.eager.len(), split.deferred.len()), (1, 0), "{name}");
        }
    }

    #[test]
    fn a_non_quantified_index_has_no_split() {
        assert!(qpp_predicate_split(&path_over("u"), 0).is_none());
    }
}
