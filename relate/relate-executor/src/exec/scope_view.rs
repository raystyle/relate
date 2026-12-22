//! The borrowed scope view every clause consumer takes ([`Scope`]): an
//! absent scope, an importing body's borrowed row, or the VALUE
//! definitions in force. Split from [`super::scope`] so that module keeps
//! its row-scope helpers under the file-size bound; the owned carrier it
//! borrows stays there ([`super::scope::ExecScope`]).

use std::borrow::Cow;
use std::collections::HashSet;

use crate::overlay::{ExecGraph, ValueScopeGuard};
use crate::row::Row;

use super::scope::{carry_scope_bindings, empty_name_set, ExecScope};

/// The scope a clause run reads, as the value every consumer takes: nothing
/// to carry (the common query), an importing body's borrowed row, or the
/// VALUE definitions in force. `None` answers every question with "nothing"
/// (the empty row, the empty sets, no frame to publish), so a consumer never
/// branches on whether a scope exists, and the two cheap forms borrow what
/// the caller already holds: no construction, no copy, no drop. Only a
/// statement with VALUE definitions ever builds an owned [`ExecScope`].
#[derive(Clone, Copy)]
pub(crate) enum Scope<'a> {
    /// No importing row and no VALUE definitions.
    None,
    /// An importing body's seed row, kept visible across the body's `WITH`s.
    Imports(&'a Row),
    /// VALUE definitions in force (with whatever bindings they carry).
    Values(&'a ExecScope),
}

impl<'a> Scope<'a> {
    /// Whether there is nothing to carry.
    pub(crate) fn is_empty(self) -> bool {
        match self {
            Scope::None => true,
            Scope::Imports(row) => row.is_empty(),
            Scope::Values(scope) => scope.is_empty(),
        }
    }

    /// The bindings kept visible across the clauses that run under it.
    pub(crate) fn bindings(self) -> &'a Row {
        match self {
            Scope::None => crate::ctx::empty_row(),
            Scope::Imports(row) => row,
            Scope::Values(scope) => scope.bindings(),
        }
    }

    /// The preceding `NEXT` stage's exported column names (only a
    /// [`Scope::Values`] carries them; the cheap forms are chosen only when
    /// there are none).
    pub(crate) fn seed_columns(self) -> &'a [String] {
        match self {
            Scope::Values(scope) => scope.seed_columns(),
            Scope::None | Scope::Imports(_) => &[],
        }
    }

    /// The star exclusion the VALUE names carry (none for the cheap forms).
    pub(crate) fn star_excluded(self) -> &'a HashSet<String> {
        match self {
            Scope::Values(scope) => scope.star_excluded(),
            Scope::None | Scope::Imports(_) => empty_name_set(),
        }
    }

    /// The VALUE definitions' own bindings as the scope-constant row the
    /// predicate compilers read: borrowed and empty unless VALUE names exist.
    pub(crate) fn value_consts_row(self) -> Cow<'a, Row> {
        match self {
            Scope::Values(scope) => Cow::Owned(scope.value_consts_row()),
            Scope::None | Scope::Imports(_) => Cow::Borrowed(crate::ctx::empty_row()),
        }
    }

    /// Publish the VALUE frame for the clauses that run under this scope;
    /// the cheap forms carry no VALUE names, so there is no frame.
    pub(crate) fn publish<'g>(self, graph: &'g ExecGraph<'_>) -> Option<ValueScopeGuard<'g>> {
        match self {
            Scope::Values(scope) => Some(scope.publish(graph)),
            Scope::None | Scope::Imports(_) => None,
        }
    }

    /// The owned scope when VALUE definitions are in force: the view for a
    /// consumer that reads only VALUE state (the two cheap forms carry none).
    pub(crate) fn values(self) -> Option<&'a ExecScope> {
        match self {
            Scope::Values(scope) => Some(scope),
            Scope::None | Scope::Imports(_) => None,
        }
    }

    /// The imports a projection or fold carries across its boundary:
    /// absent when the scope carries no bindings, so a consumer that takes an
    /// optional row never re-derives "empty means nothing to carry".
    pub(crate) fn import_row(self) -> Option<&'a Row> {
        let bindings = self.bindings();
        (!bindings.is_empty()).then_some(bindings)
    }

    /// Re-attach the scope's bindings into `rows`.
    pub(crate) fn carry_into(self, rows: &mut [Row]) {
        let bindings = self.bindings();
        if !bindings.is_empty() {
            carry_scope_bindings(rows, bindings);
        }
    }

    /// This view as an owned scope a consumer can hold past the borrow
    /// (a `FOREACH` body's or a streamed `WITH`'s inner scope): `None` and
    /// an empty scope stay `None`, an imports view becomes an owned
    /// bindings-only scope, a values view is cloned.
    pub(crate) fn to_owned_scope(self) -> Option<ExecScope> {
        match self {
            Scope::None => None,
            Scope::Imports(row) if row.is_empty() => None,
            Scope::Imports(row) => Some(ExecScope::from_imports(row)),
            Scope::Values(scope) if scope.is_empty() => None,
            Scope::Values(scope) => Some(scope.clone()),
        }
    }
}

/// The shim for a caller still holding an optional owned scope: an absent
/// or empty scope is [`Scope::None`], one with only bindings borrows them
/// as [`Scope::Imports`], one with VALUE names or inherited stage columns is [`Scope::Values`].
impl<'a> From<Option<&'a ExecScope>> for Scope<'a> {
    fn from(scope: Option<&'a ExecScope>) -> Self {
        match scope {
            None => Scope::None,
            Some(scope) if scope.is_empty() => Scope::None,
            Some(scope) if scope.value_names().is_empty() && scope.seed_columns().is_empty() => {
                Scope::Imports(scope.bindings())
            }
            Some(scope) => Scope::Values(scope),
        }
    }
}
