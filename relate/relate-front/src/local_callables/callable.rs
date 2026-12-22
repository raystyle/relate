//! A registered local callable: its signature and the one body fact a call
//! site dispatches on.

use std::borrow::Cow;

use relate_names::SmallName;
use relate_parser::{Expr, LocalCallableKind, LocalDefinitionBody, LocalParam};

/// One registered local callable: everything a call-site rewrite needs,
/// cloned out of its frame at lookup (a callable may be called many times,
/// and each rewrite consumes its own copy of the body).
///
/// Local callables are deliberately keyed by verbatim authored spelling
/// (`SmallName`), for both procedures and functions — distinct from
/// built-in functions' case-insensitive `FunctionName` identity — so
/// `frame_callable` and `lookup` compare raw authored text (`&str`).
#[derive(Clone)]
pub(super) struct Callable {
    pub(super) kind: LocalCallableKind,
    pub(super) name: SmallName,
    pub(super) params: Vec<LocalParam>,
    pub(super) body: CallableBody,
}

/// A callable's body and how a call site expands it, one fact: the resolved
/// expression into the call site (ADR-0813), the written body resolved there
/// (ADR-0925), or the ADR-0382 subquery rewrite.
#[derive(Clone)]
pub(super) enum CallableBody {
    /// The resolved body is an inlinable expression.
    Inline(Expr),
    /// The body as written is inlinable but resolving it at definition left
    /// a subquery in it: it calls a local function that is itself not
    /// inlinable. The call site expands the written body; the resolved body
    /// stays for the subquery rewrite when the arguments do not expand.
    Authored {
        written: AuthoredBody,
        resolved: LocalDefinitionBody,
    },
    /// Every other body (procedures included), and every function with a
    /// typed parameter or a variable that is not a parameter.
    Subquery(LocalDefinitionBody),
}

/// An expression body as written, with the definitions visible where it was
/// defined: how many callables each frame of the stack held when the
/// definition registered. The vector's length is the number of frames the
/// definition could see; a frame past it (a block opened after the
/// definition) is invisible to the body. The call site resolves the body's own calls
/// against exactly those (a definition written later never changes what an
/// earlier body means).
#[derive(Clone)]
pub(super) struct AuthoredBody {
    pub(super) expr: Expr,
    pub(super) visible: Vec<usize>,
}

impl Callable {
    /// The resolved definition body: what the subquery rewrite consumes (an inlined expression is rebuilt as the
    /// expression body it came from).
    pub(super) fn definition_body(&self) -> Cow<'_, LocalDefinitionBody> {
        match &self.body {
            CallableBody::Inline(expr) => Cow::Owned(LocalDefinitionBody::Expression(expr.clone())),
            CallableBody::Authored { resolved, .. } | CallableBody::Subquery(resolved) => {
                Cow::Borrowed(resolved)
            }
        }
    }
}
