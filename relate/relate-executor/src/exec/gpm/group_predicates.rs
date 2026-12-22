//! A quantified group's predicates, classified once per pattern
//! ([`relate_ir::qpp_predicate_split`], the one policy every engine
//! reads): the eager ones run per hop inside the quantification DFS, the
//! deferred ones — reading a name only a later element of the path
//! declares — ride every accepted state ([`DeferredQpp`], in the state's
//! deferred predicates beside the inline deferrals) and run at
//! completion, once per accepted iteration, against that iteration's
//! element bindings and the final binding of the later name.

use std::collections::BTreeMap;
use std::sync::Arc;

use relate_core::{Result, Value};
use relate_ir::{qpp_predicate_split, Expr, PatternElement};

use super::*;

/// The classified predicates of one quantified element, owned so they can
/// ride the states the walk accepts.
pub(crate) struct GroupPredicates {
    eager: Vec<Expr>,
    deferred: Vec<Expr>,
    /// The group's rebinding vocabulary (`gpm_group_vocabulary`), the
    /// names whose accumulated lists the deferred predicates read an
    /// iteration's entry of.
    names: Vec<String>,
}

impl GroupPredicates {
    /// Classify the quantified element at `elements[index]`.
    pub(super) fn of(elements: &[PatternElement], index: usize) -> Self {
        let split = qpp_predicate_split(elements, index)
            .expect("the group filter table is built for a quantified element");
        let qpp = match &elements[index] {
            PatternElement::Quantified(qpp) => Some(qpp),
            PatternElement::Node(_) | PatternElement::Relationship(_) => None,
        }
        .expect("qpp_predicate_split answered, so the element is quantified");
        let mut names = Vec::new();
        gpm_group_vocabulary(qpp, &mut names);
        GroupPredicates {
            eager: split.eager.into_iter().cloned().collect(),
            deferred: split.deferred.into_iter().cloned().collect(),
            names,
        }
    }

    /// The per-hop check: every eager predicate holds on the iteration row.
    pub(super) fn eager_hold(
        &self,
        graph: &ExecGraph<'_>,
        row: &Row,
        params: &BTreeMap<String, Value>,
    ) -> Result<bool> {
        predicates_hold(graph, row, &self.eager, params)
    }

    /// Whether accepted states carry a [`DeferredQpp`] claim.
    pub(super) fn defers(&self) -> bool {
        !self.deferred.is_empty()
    }
}

/// One accepted state's claim on its quantification's deferred
/// predicates: they run once per each of its `count` iterations.
#[derive(Clone)]
pub(crate) struct DeferredQpp {
    group: Arc<GroupPredicates>,
    count: u32,
}

impl DeferredQpp {
    pub(super) fn new(group: &Arc<GroupPredicates>, count: u32) -> Self {
        DeferredQpp {
            group: Arc::clone(group),
            count,
        }
    }
}

/// The accumulated list a complete accepted state binds under a group
/// name: the accept binds every vocabulary name as a list, so anything
/// else is an invariant break.
fn group_list<'r>(row: &'r Row, name: &str) -> &'r Arc<Vec<Value>> {
    row.get(name)
        .and_then(|value| match value {
            Value::List(list) => Some(list),
            _ => None,
        })
        .expect("an accepted quantified state binds every group name as a list")
}

fn predicates_hold(
    graph: &ExecGraph<'_>,
    row: &Row,
    predicates: &[Expr],
    params: &BTreeMap<String, Value>,
) -> Result<bool> {
    for predicate in predicates {
        if !crate::eval::predicate_value_holds(&eval(graph, row, predicate, params)?)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The deferred predicates of every claim on a complete state
/// (`inline_predicates::deferred_predicates_hold` hands over the state's
/// claims), evaluated against the state's final row. Each iteration's entries are written
/// over the group names in place and the accumulated lists restored
/// afterwards, so no row or name is cloned per iteration.
pub(super) fn group_claims_hold(
    graph: &ExecGraph<'_>,
    row: &mut Row,
    claims: &[DeferredQpp],
    params: &BTreeMap<String, Value>,
) -> Result<bool> {
    for claim in claims {
        let GroupPredicates {
            deferred, names, ..
        } = &*claim.group;
        let lists: Vec<Arc<Vec<Value>>> = names
            .iter()
            .map(|name| Arc::clone(group_list(row, name)))
            .collect();
        let verdict = claim_holds(graph, row, names, &lists, claim.count, deferred, params);
        for (name, list) in names.iter().zip(lists) {
            *row.get_mut(name)
                .expect("the group name was bound as a list above") = Value::List(list);
        }
        if !verdict? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// One claim's iterations: write iteration `i`'s entry of every group
/// list over its name, then run the deferred predicates.
fn claim_holds(
    graph: &ExecGraph<'_>,
    row: &mut Row,
    names: &[String],
    lists: &[Arc<Vec<Value>>],
    count: u32,
    deferred: &[Expr],
    params: &BTreeMap<String, Value>,
) -> Result<bool> {
    for i in 0..count as usize {
        for (name, list) in names.iter().zip(lists) {
            *row.get_mut(name)
                .expect("the group name was bound as a list above") = list
                .get(i)
                .expect("a group list holds one entry per accepted iteration")
                .clone();
        }
        if !predicates_hold(graph, row, deferred, params)? {
            return Ok(false);
        }
    }
    Ok(true)
}
