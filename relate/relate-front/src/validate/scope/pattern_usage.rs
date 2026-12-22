//! The MATCH pattern-usage phase of the variable-type check: the variable
//! usages one MATCH introduces, collected before any type is committed, then
//! checked against earlier clauses and earlier usages of the same pattern
//! list. The type vocabulary ([`VarType`], [`reuse_error_kind`]) is the
//! parent's; this module owns the pattern walk and its conflict rules —
//! and, as the one home of that walk, the shared surface every other
//! consumer reads it through: [`bind_clause_var_infos`], the per-clause
//! kind fold the constraints walk's kind-tagged scope binds with (the
//! walk without the conflict rules, which stay this module's own).

use crate::ident_hash::IdentHashMap;
use relate_core::StaticArgKind;
use relate_error::{EngineError, ErrorKind};
use relate_model::HasSpan;
use relate_model::Spanned;
use relate_names::SmallName;
use relate_parser::{Clause, PatternElement, PatternPath};

use super::{reuse_error_kind, NameInfo, VarType};
use crate::ast::collect::clause_patterns;

/// The clause-level hook into the canonical kind classification: every
/// variable a pattern-bearing clause binds — through
/// [`clause_patterns`]'s one clause→pattern-list mapping — with the kind
/// its pattern position gives it (a node element's a Node, a
/// relationship element's a Relationship — var-length and
/// quantified-group alike — a path's own name a Path), folded into the
/// constraints carrier's entry map *together*: one entry per name, the
/// kind from the position — undecided (`None`) for a quantified group's
/// subpath variable (which binds a list of the sub-paths its group
/// matched, a value the planner binds as `Binding::List`, while a
/// quantified path pattern's inner node and relationship names commit
/// their Node/Relationship `VarType` here and stay undecided only in
/// [`bind_clause_arg_kinds`]) — never carrying: a pattern never binds a
/// VALUE constant. One fold over the one enumeration
/// ([`collect_pattern_usages`]), so presence and kind cannot come from
/// two walks. [`validate_match_patterns`]'s conflict rules stay this
/// module's own; the fold is the same walk, pure, for the passes that
/// consume the classification per clause. A clause with no pattern
/// binds nothing.
pub(crate) fn bind_clause_var_infos(
    clause: &Clause,
    entries: &mut IdentHashMap<SmallName, NameInfo>,
) -> Result<(), EngineError> {
    for_each_clause_usage(clause, &mut |usage| {
        let info = entries.entry(usage.name).or_default();
        if let Some(kind) = usage.kind.var_type() {
            info.kind = Some(kind);
        }
    })
}

/// The argument-kind fold over the same one pattern walk: every usage's
/// [`UsageKind::arg_kind`] — the statically-typed builtin arguments'
/// view of the same positions, where a variable-length relationship's
/// variable binds the list of relationships it matched (live 2026.10.1:
/// `labels(r)` over `-[r*1..2]->` is `… but was List<Relationship>`) and
/// every name inside a quantified path pattern stays undecided (its
/// group variables' shapes are unprobed; an undecided kind is the
/// runtime's to answer). The conflict rules never read this fold; the
/// two payloads are collected by the one [`collect_pattern_usages`]
/// walk, so they cannot disagree about a position.
pub(crate) fn bind_clause_arg_kinds(
    clause: &Clause,
    kinds: &mut IdentHashMap<SmallName, StaticArgKind>,
) -> Result<(), EngineError> {
    for_each_clause_usage(clause, &mut |usage| {
        if let Some(kind) = usage.kind.arg_kind() {
            kinds.insert(usage.name, kind);
        }
    })
}

/// The one per-clause fold over the pattern walk: the clause's pattern
/// list through [`clause_patterns`]'s one clause→list mapping, every
/// usage of the one [`collect_pattern_usages`] walk handed to `visit`
/// in binding order — the per-clause kind folds
/// ([`bind_clause_var_infos`], [`bind_clause_arg_kinds`]) ride it, so
/// the guard and the walk are spelled once and the two payloads cannot
/// disagree about a position. A clause with no pattern binds nothing.
fn for_each_clause_usage(
    clause: &Clause,
    visit: &mut impl FnMut(PatternUsage),
) -> Result<(), EngineError> {
    let Some(patterns) = clause_patterns(clause) else {
        return Ok(());
    };
    for usage in collect_pattern_usages(patterns)? {
        visit(usage);
    }
    Ok(())
}

/// Validate match patterns for variable type conflicts.
///
/// Checks each pattern path in a MATCH clause. For each variable:
/// - Node positions => VarType::Node
/// - Relationship positions => VarType::Relationship
/// - Named path variables => VarType::Path
///
/// If a variable already has a different type, it's a conflict. An
/// undecided position (a quantified group's subpath variable) commits
/// nothing and conflicts with nothing — its shape is the runtime's.
pub(super) fn validate_match_patterns(
    patterns: &[Spanned<PatternPath>],
    entries: &mut IdentHashMap<SmallName, NameInfo>,
) -> Result<(), EngineError> {
    let usages = collect_pattern_usages(patterns)?;
    let decided = decided_usages(usages);
    check_usage_conflicts(&decided, entries)?;
    for usage in &decided {
        entries.entry(usage.name.clone()).or_default().kind = Some(usage.kind.var_type());
    }
    Ok(())
}

fn decided_usages(usages: Vec<PatternUsage>) -> Vec<DecidedUsage> {
    usages
        .into_iter()
        .filter_map(|usage| {
            let kind = usage.kind.decided()?;
            Some(DecidedUsage {
                name: usage.name,
                kind,
                span: usage.span,
            })
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum RelUsage {
    Single,
    VarLen,
    QppInner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum UsageKind {
    Path,
    Node(ElementContext),
    Relationship(RelUsage),
    SubpathGroup,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum DecidedKind {
    Path,
    Node,
    SingleRelationship,
    VarLenRelationship,
}

impl DecidedKind {
    fn var_type(self) -> VarType {
        match self {
            Self::Path => VarType::Path,
            Self::Node => VarType::Node,
            Self::SingleRelationship | Self::VarLenRelationship => VarType::Relationship,
        }
    }

    fn allows_scalar_rebind(self) -> bool {
        matches!(self, Self::VarLenRelationship)
    }
}

impl UsageKind {
    fn decided(self) -> Option<DecidedKind> {
        match self {
            Self::Path => Some(DecidedKind::Path),
            Self::Node(_) => Some(DecidedKind::Node),
            Self::Relationship(RelUsage::Single | RelUsage::QppInner) => {
                Some(DecidedKind::SingleRelationship)
            }
            Self::Relationship(RelUsage::VarLen) => Some(DecidedKind::VarLenRelationship),
            Self::SubpathGroup => None,
        }
    }

    fn var_type(self) -> Option<VarType> {
        self.decided().map(DecidedKind::var_type)
    }

    fn arg_kind(self) -> Option<StaticArgKind> {
        match self {
            Self::Path => Some(StaticArgKind::Path),
            Self::Node(ElementContext::TopLevel) => Some(StaticArgKind::Node),
            Self::Relationship(RelUsage::Single) => Some(StaticArgKind::Relationship),
            Self::Relationship(RelUsage::VarLen) => Some(StaticArgKind::List(Some(Box::new(
                StaticArgKind::Relationship,
            )))),
            Self::Node(ElementContext::QppInner)
            | Self::Relationship(RelUsage::QppInner)
            | Self::SubpathGroup => None,
        }
    }
}

#[cfg(test)]
impl UsageKind {
    const ALL: [Self; 7] = [
        Self::Path,
        Self::Node(ElementContext::TopLevel),
        Self::Node(ElementContext::QppInner),
        Self::Relationship(RelUsage::Single),
        Self::Relationship(RelUsage::VarLen),
        Self::Relationship(RelUsage::QppInner),
        Self::SubpathGroup,
    ];

    const fn variant_index(self) -> usize {
        match self {
            Self::Path => 0,
            Self::Node(ElementContext::TopLevel) => 1,
            Self::Node(ElementContext::QppInner) => 2,
            Self::Relationship(RelUsage::Single) => 3,
            Self::Relationship(RelUsage::VarLen) => 4,
            Self::Relationship(RelUsage::QppInner) => 5,
            Self::SubpathGroup => 6,
        }
    }

    fn all() -> &'static [Self] {
        const _: () = {
            let mut seen = [false; UsageKind::ALL.len()];
            let mut i = 0;
            while i < UsageKind::ALL.len() {
                let idx = UsageKind::ALL[i].variant_index();
                assert!(!seen[idx]);
                seen[idx] = true;
                i += 1;
            }
        };
        &Self::ALL
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ElementContext {
    TopLevel,
    QppInner,
}

struct DecidedUsage {
    name: SmallName,
    kind: DecidedKind,
    span: Option<relate_model::Span>,
}

struct PatternUsage {
    span: Option<relate_model::Span>,
    name: SmallName,
    kind: UsageKind,
}

/// Collect pattern usages in binding order: element variables precede their
/// enclosing path's variable so `check_usage_conflicts` keys on the later
/// reuse (`VariableAlreadyBound` vs `VariableTypeConflict`).
fn collect_pattern_usages(
    patterns: &[Spanned<PatternPath>],
) -> Result<Vec<PatternUsage>, EngineError> {
    let mut usages = Vec::new();
    for path in patterns {
        for elem in &path.elements {
            collect_element_usages(elem, ElementContext::TopLevel, &mut usages)?;
        }

        for name in path.path_names() {
            usages.push(PatternUsage {
                span: path.span(),
                name: name.clone(),
                kind: UsageKind::Path,
            });
        }
    }
    Ok(usages)
}

fn collect_element_usages(
    elem: &PatternElement,
    ctx: ElementContext,
    usages: &mut Vec<PatternUsage>,
) -> Result<(), EngineError> {
    match elem {
        PatternElement::Node(np) => {
            if let Some(var) = &np.variable {
                usages.push(PatternUsage {
                    span: np.variable_span.0,
                    name: var.clone(),
                    kind: UsageKind::Node(ctx),
                });
            }
            Ok(())
        }
        PatternElement::Relationship(rp) => {
            if let Some(var) = &rp.variable {
                let rel = match ctx {
                    ElementContext::QppInner => RelUsage::QppInner,
                    ElementContext::TopLevel if rp.is_variable_length() => RelUsage::VarLen,
                    ElementContext::TopLevel => RelUsage::Single,
                };
                usages.push(PatternUsage {
                    span: rp.variable_span.0,
                    name: var.clone(),
                    kind: UsageKind::Relationship(rel),
                });
            }
            Ok(())
        }
        PatternElement::Quantified(qpp) => {
            if ctx == ElementContext::QppInner {
                return Err(EngineError::semantic(
                    ErrorKind::SyntaxError,
                    "NestedQuantification: quantified path patterns cannot be nested".to_string(),
                ));
            }
            for inner in &qpp.elements {
                collect_element_usages(inner, ElementContext::QppInner, usages)?;
            }
            if let Some(var) = &qpp.subpath_variable {
                usages.push(PatternUsage {
                    span: qpp.body_span.0,
                    name: var.clone(),
                    kind: UsageKind::SubpathGroup,
                });
            }
            Ok(())
        }
    }
}

#[derive(Clone, Copy)]
enum ConflictOrigin {
    EarlierClause,
    SamePattern,
}

fn check_prior_type(
    usage: &DecidedUsage,
    prior_type: VarType,
    origin: ConflictOrigin,
) -> Result<(), EngineError> {
    let new_type = usage.kind.var_type();
    if prior_type == new_type {
        return Ok(());
    }
    if matches!(origin, ConflictOrigin::EarlierClause)
        && prior_type == VarType::Scalar
        && usage.kind.allows_scalar_rebind()
    {
        return Ok(());
    }
    let message = match origin {
        ConflictOrigin::EarlierClause => format!(
            "variable '{}' is already used as a {} but is used as a {} here",
            usage.name,
            prior_type.name(),
            new_type.name(),
        ),
        ConflictOrigin::SamePattern => format!(
            "variable '{}' is used as both a {} and a {} in the same pattern",
            usage.name,
            new_type.name(),
            prior_type.name(),
        ),
    };
    Err(EngineError::semantic(reuse_error_kind(new_type), message).located(usage.span))
}

fn check_usage_conflicts(
    decided: &[DecidedUsage],
    entries: &IdentHashMap<SmallName, NameInfo>,
) -> Result<(), EngineError> {
    let mut seen_in_match: IdentHashMap<&SmallName, VarType> = IdentHashMap::default();
    for usage in decided {
        if let Some(existing) = entries.get(&usage.name).and_then(|info| info.kind) {
            check_prior_type(usage, existing, ConflictOrigin::EarlierClause)?;
        }
        let first = *seen_in_match
            .entry(&usage.name)
            .or_insert_with(|| usage.kind.var_type());
        check_prior_type(usage, first, ConflictOrigin::SamePattern)?;
    }
    Ok(())
}

/// The hand-built nested-quantified-path statement — the LABS-70
/// fixture, stated once for every pin that drives a pass directly with
/// the shape the parser refuses: a MATCH whose single pattern path's
/// only element is a quantified path pattern nested inside another. The
/// scope pass's typed-error pin and the statically-typed-argument
/// pass's no-abort pin both call it, so the two fixtures cannot drift.
#[cfg(test)]
pub(in crate::validate) fn nested_quantified_path_statement() -> relate_parser::Statement {
    use relate_parser::{
        MatchClause, MatchMode, PathQuantifier, PatternElement, PatternPath, QuantifiedPathPattern,
        Statement,
    };
    let nested_qpp = |elements: Vec<PatternElement>| {
        PatternElement::Quantified(relate_model::Spanned::synthetic(QuantifiedPathPattern {
            subpath_variable: None,
            body_span: Default::default(),
            elements,
            where_expr: None,
            quantifier: PathQuantifier { min: 1, max: None },
        }))
    };
    Statement {
        clauses: vec![relate_parser::Clause::Match(Spanned::synthetic(
            MatchClause {
                optional: false,
                match_mode: MatchMode::DifferentRelationships,
                using_scan: Vec::new(),
                using_index: Vec::new(),
                using_join: Vec::new(),
                pattern: vec![relate_model::Spanned::synthetic(PatternPath {
                    variable: None,
                    subpath_variable: None,
                    elements: vec![nested_qpp(vec![nested_qpp(vec![])])],
                    where_expr: None,
                    mode: None,
                    selector: None,
                    is_shortest_path_function: false,
                })],
                where_expr: None,
                search: None,
            },
        ))],
        ..Statement::default()
    }
}

#[cfg(test)]
mod tests;
