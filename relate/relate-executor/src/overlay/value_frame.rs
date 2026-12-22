use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use relate_names::SmallName;

use crate::overlay::ExecGraph;

/// One active VALUE scope frame: the VALUE names in force and the star
/// exclusion they carry — the named, invariant-carrying value every
/// boundary hands across (the clause loop's and stages' publications,
/// the evaluator's reads), never a positional pair of sets a call site
/// could transpose. "No VALUE names" is never materialized by a
/// publication ([`ActiveValueStack::push`] publishes nothing for an
/// empty name set); the one frame that can carry an empty name set is a
/// shadow's ([`ActiveValueStack::push_shadowed`]), whose purpose is
/// exactly to suppress the names.
#[derive(Clone, Default)]
pub(crate) struct ActiveValueFrame {
    pub(crate) value_names: HashSet<String>,
    pub(crate) star_excluded: HashSet<String>,
}

#[derive(Default)]
pub(super) struct ActiveValueStack {
    frames: RefCell<Vec<Rc<ActiveValueFrame>>>,
}

pub(crate) struct ValueScopeGuard<'a> {
    stack: &'a ActiveValueStack,
    pushed: bool,
}

impl Drop for ValueScopeGuard<'_> {
    fn drop(&mut self) {
        if self.pushed {
            self.stack.frames.borrow_mut().pop();
        }
    }
}

impl ActiveValueStack {
    /// Whether every publication has been popped — the statement-entry
    /// invariant: each publication is an RAII guard that pops in `Drop`,
    /// so an empty stack at entry is by construction, and this is the
    /// one observation that proves it (never a reset that would paper
    /// over a leaked guard).
    pub(super) fn is_empty(&self) -> bool {
        self.frames.borrow().is_empty()
    }

    /// Publish one scope frame: the VALUE names in force and the star
    /// exclusion they carry, as the one typed value. An empty name set
    /// is "no VALUE names" — published as no frame at all (the guard
    /// pops nothing), so every reader sees exactly one representation
    /// of absence and never a frame whose name set is empty.
    pub(super) fn push(&self, frame: ActiveValueFrame) -> ValueScopeGuard<'_> {
        if frame.value_names.is_empty() {
            return ValueScopeGuard {
                stack: self,
                pushed: false,
            };
        }
        self.frames.borrow_mut().push(Rc::new(frame));
        ValueScopeGuard {
            stack: self,
            pushed: true,
        }
    }

    /// The one VALUE-shadow guard a scope-binding construct pushes while
    /// its bound names are in play — a quantifier's or comprehension's
    /// element variable, a reduce's accumulator and loop variable: the
    /// names drop out of the active VALUE scope for the guard's
    /// lifetime, so the construct's own bindings shadow the definitions.
    /// `None` (no active VALUE scope naming any of them) means no guard.
    /// The names cross as themselves (`SmallName`), compared through the
    /// frame's own text bridge — never stringified by the caller.
    ///
    /// A shadow frame publishes even when shadowing empties its name
    /// set: unlike [`Self::push`]'s publications, its purpose is to
    /// suppress the names, and publishing nothing would leave the
    /// underlying frame still naming them.
    pub(super) fn push_shadowed<'a>(
        &'a self,
        shadowed: &[&SmallName],
    ) -> Option<ValueScopeGuard<'a>> {
        let next = {
            let frames = self.frames.borrow();
            let top = frames.last()?;
            if !shadowed
                .iter()
                .any(|name| name.with_str(|text| top.value_names.contains(text)))
            {
                return None;
            }
            let mut value_names = top.value_names.clone();
            let mut star_excluded = top.star_excluded.clone();
            for name in shadowed {
                name.with_str(|text| {
                    value_names.remove(text);
                    star_excluded.remove(text);
                });
            }
            ActiveValueFrame {
                value_names,
                star_excluded,
            }
        };
        self.frames.borrow_mut().push(Rc::new(next));
        Some(ValueScopeGuard {
            stack: self,
            pushed: true,
        })
    }

    pub(super) fn update_top_star_excluded(&self, star_excluded: &HashSet<String>) {
        if let Some(top) = self.frames.borrow_mut().last_mut() {
            Rc::make_mut(top).star_excluded = star_excluded.clone();
        }
    }

    /// The active VALUE frame — `None` when no frame is published (the
    /// one absence representation at the publication boundary). A
    /// published frame carries VALUE names except a shadow's, whose
    /// empty name set answers the same as no frame at every reader.
    pub(super) fn current(&self) -> Option<Rc<ActiveValueFrame>> {
        self.frames.borrow().last().cloned()
    }
}

/// The VALUE scope's ambient channel to the expression evaluator: the
/// clause loop and the seeding prelude publish the one owned
/// [`crate::exec::scope::ExecScope`] here (a push per entry, the
/// WITH-boundary advance through
/// [`crate::exec::scope::ExecScope::advance_for_with`]), and the
/// evaluator's own scope-bearing constructs — a nested expression
/// subquery, a comprehension's or quantifier's shadowed name — read and
/// narrow it. The frame is therefore the scope's published view, never a
/// second authority: every mutation rides a scope-owned operation.
impl<'a> ExecGraph<'a> {
    pub(crate) fn push_value_scope(&self, frame: ActiveValueFrame) -> ValueScopeGuard<'_> {
        self.active_values.push(frame)
    }

    pub(crate) fn push_shadowed_value_names(
        &self,
        shadowed: &[&SmallName],
    ) -> Option<ValueScopeGuard<'_>> {
        self.active_values.push_shadowed(shadowed)
    }

    pub(crate) fn update_top_star_excluded(&self, star_excluded: &HashSet<String>) {
        self.active_values.update_top_star_excluded(star_excluded);
    }

    pub(crate) fn current_value_scope(&self) -> Option<Rc<ActiveValueFrame>> {
        self.active_values.current()
    }
}
