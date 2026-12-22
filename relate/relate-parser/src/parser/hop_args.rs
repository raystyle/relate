//! The bound-parameter view a variable-length hop bound reads
//! (ADR-0869): what `$name` is, as far as a bound needs to know.

/// What a hop-bound parameter resolved to. The caller (the front, which owns
/// the parameter values) maps its own value type onto this one, so the
/// parser carries no value representation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HopArg {
    /// No parameter of that name is bound.
    Unbound,
    /// Bound to NULL.
    Null,
    /// Bound to an integer.
    Int(i64),
    /// Bound to a value that is not an integer; the payload names its type
    /// for the error text.
    NotInteger(String),
}

/// The lookup a parameterized parse carries: parameter name to [`HopArg`].
pub type HopArgs<'a> = &'a dyn Fn(&str) -> HopArg;

/// One variable-length hop bound resolved from a caller parameter during
/// parse (ADR-0869, REL8-3435): recorded so the plan cache can key variants
/// by their resolved integer bounds and reuse plans when those bounds repeat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedHopParam {
    pub name: String,
    pub value: u32,
}

/// A parsed statement together with any variable-length hop bounds resolved
/// from bound parameters during parse, canonicalized (unique by parameter
/// name, sorted by name) so the plan cache can key variants on them.
#[derive(Debug)]
pub struct ParsedStatement {
    pub statement: crate::ast::Statement,
    pub hop_param_bounds: Vec<ResolvedHopParam>,
}

/// Parameterized hop-bound state owned by the parser: `Unbound` outside
/// `parse_with_hop_args`, or `Bound` holding the lookup callback and resolved
/// bounds together so resolved bounds cannot exist without bound args.
#[derive(Default)]
pub(super) enum HopParamState<'a> {
    #[default]
    Unbound,
    Bound {
        args: HopArgs<'a>,
        resolved: Vec<ResolvedHopParam>,
    },
}

impl<'a> HopParamState<'a> {
    pub(super) fn bound(args: HopArgs<'a>) -> Self {
        Self::Bound {
            args,
            resolved: Vec::new(),
        }
    }

    pub(super) fn lookup(&self, name: &str) -> Option<HopArg> {
        match self {
            Self::Unbound => None,
            Self::Bound { args, .. } => Some(args(name)),
        }
    }

    pub(super) fn record(&mut self, name: String, value: u32) {
        match self {
            Self::Bound { resolved, .. } => resolved.push(ResolvedHopParam { name, value }),
            Self::Unbound => unreachable!("record requires HopParamState::Bound"),
        }
    }

    pub(super) fn into_canonical_bounds(self) -> Vec<ResolvedHopParam> {
        match self {
            Self::Unbound => Vec::new(),
            Self::Bound { mut resolved, .. } => {
                resolved.sort_by(|a, b| a.name.cmp(&b.name));
                resolved.dedup_by(|a, b| a.name == b.name);
                resolved
            }
        }
    }
}
