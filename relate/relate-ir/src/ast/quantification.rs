//! Relationship quantification state machine ([`RelQuantification`]).

/// Explicit quantification state of a [`super::RelPattern`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RelQuantification {
    /// Plain single fixed hop (`-[r:T]->`), or the clamped inner hop of a
    /// legacy `-[r:T*m..n]->` lifted into a [`super::QuantifiedPathPattern`].
    #[default]
    SingleFixed,
    /// Legacy bracket variable-length relationship (`-[r:T*m..n]->`).
    VarLength { min: u32, max: Option<u32> },
    /// Postfix-quantified relationship carrying its written hop bounds
    /// (`-[r:T]->{m,n}`, `->*`, `->+`) before QPP lifting and in the compact
    /// `rels` view.
    PostfixVarLength { min: u32, max: Option<u32> },
    /// Clamped single-hop inner relationship of a postfix-quantified spelling
    /// inside a [`super::QuantifiedPathPattern`]; the hop bounds live on the
    /// enclosing group while this state retains per-traversed-edge inline
    /// `WHERE` semantics.
    PostfixQuantified,
}

impl RelQuantification {
    /// Hop bounds `(min, max)` when variable-length, or `None` for single-hop
    /// states (`SingleFixed`, `PostfixQuantified`).
    pub fn bounds(self) -> Option<(u32, Option<u32>)> {
        match self {
            Self::VarLength { min, max } | Self::PostfixVarLength { min, max } => Some((min, max)),
            Self::SingleFixed | Self::PostfixQuantified => None,
        }
    }

    /// Whether this relationship carries variable-length hop bounds.
    pub fn is_var_length(self) -> bool {
        self.bounds().is_some()
    }

    /// Whether this relationship originated from a postfix quantifier,
    /// before or after QPP lifting.
    pub fn is_postfix(self) -> bool {
        match self {
            Self::PostfixVarLength { .. } | Self::PostfixQuantified => true,
            Self::SingleFixed | Self::VarLength { .. } => false,
        }
    }

    /// Whether this relationship is a plain, unquantified single fixed hop.
    pub fn is_plain_single(self) -> bool {
        matches!(self, Self::SingleFixed)
    }

    /// Whether this relationship has an open upper hop bound (`max == None`).
    pub fn is_unbounded(self) -> bool {
        self.bounds().is_some_and(|(_, max)| max.is_none())
    }

    /// Lift a variable-length state onto an enclosing
    /// [`super::QuantifiedPathPattern`], returning `(min, max, inner)` where
    /// `inner` is the clamped single-hop state (`SingleFixed` for legacy
    /// `*m..n`, `PostfixQuantified` for postfix `->{m,n}`). Returns `None` for
    /// single-hop states.
    pub fn lift_to_group(self) -> Option<(u32, Option<u32>, Self)> {
        match self {
            Self::VarLength { min, max } => Some((min, max, Self::SingleFixed)),
            Self::PostfixVarLength { min, max } => Some((min, max, Self::PostfixQuantified)),
            Self::SingleFixed | Self::PostfixQuantified => None,
        }
    }
}
