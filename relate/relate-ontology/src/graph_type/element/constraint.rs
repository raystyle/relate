//! The constraint correspondence of the element compiler (ADR-0667,
//! on the published model since ADR-0744 §4): one constraint
//! entry's kind classified once, and the standalone definition's
//! construction. Split from `element.rs` so the element compiler,
//! the token classification and the constraint correspondence sit
//! one per file.

use ontology_graph_spec::model::types::ConstraintType;
use relate_names::SmallName;
use relate_parser::{
    GraphTypeConstraintSpec, GraphTypeConstraintVerb, GraphTypeElementRef, OptionsForm,
};

/// One constraint entry's compiled form — the entry's kind classified
/// once ([`constraint_form`]), so the definition loop reads one answer
/// instead of re-deriving the same vocabulary through a guard and a
/// verb lookup: the kinds a standalone graph-type constraint
/// definition expresses, the one kind whose requirement is compiled
/// elsewhere, and everything the body cannot express.
pub(super) enum ConstraintForm {
    /// A `KEY`/`UNIQUE` entry: the verb its standalone definition
    /// carries.
    Definition(GraphTypeConstraintVerb),
    /// An `EXISTS` entry: its requirement is already compiled into its
    /// properties' declarations — the type's `NOT NULL`, or `ANY NOT
    /// NULL` for a required property whose type the body cannot
    /// express — so it contributes no definition.
    FoldedIntoDeclarations,
    /// `PROPERTY_TYPE`, and any kind a later crate release adds: no
    /// graph-type body form — refused loudly, the refusal self-naming
    /// the kind through `as_str()`. The payload is the refusal's
    /// explanation, owned by the classification ([`constraint_form`])
    /// so the refusing arm never re-states the kind: the published
    /// kind's own reason, a kind-agnostic one for a kind a later
    /// release adds.
    Unrepresentable(&'static str),
}

/// The ONE constraint-kind classification (see [`ConstraintForm`]):
/// `KEY`/`UNIQUE` carry their definition's verb, `EXISTS` folds into
/// the property declarations, and `PROPERTY_TYPE` — plus any kind a
/// later crate release adds, the published enum being
/// `#[non_exhaustive]` — is unrepresentable as a standalone
/// constraint: visible in the refusal, never silently dropped.
pub(super) fn constraint_form(kind: ConstraintType) -> ConstraintForm {
    match kind {
        ConstraintType::Key => ConstraintForm::Definition(GraphTypeConstraintVerb::Key),
        ConstraintType::Unique => ConstraintForm::Definition(GraphTypeConstraintVerb::Unique),
        ConstraintType::Exists => ConstraintForm::FoldedIntoDeclarations,
        ConstraintType::PropertyType => {
            ConstraintForm::Unrepresentable("a property-type constraint object")
        }
        // A kind a later crate release adds: refused just as loudly,
        // the kind self-naming through `as_str()` in the refusal — the
        // one wording this wildcard can truthfully give is
        // kind-agnostic.
        _ => ConstraintForm::Unrepresentable("this kind of constraint object"),
    }
}

/// One standalone graph-type constraint, in the target shape the
/// parser's own inline-constraint rewrite produces (`FOR (:Label =>)`):
/// the target reference the caller built where the element's
/// body-membership was decided, `is_edge` marking relationship-owned
/// constraints.
pub(super) fn constraint_spec(
    name: Option<String>,
    is_edge: bool,
    properties: Vec<String>,
    kind: GraphTypeConstraintVerb,
    target: GraphTypeElementRef,
) -> GraphTypeConstraintSpec {
    GraphTypeConstraintSpec {
        name: name.as_ref().map(|n| SmallName::from_name(n.as_str())),
        target,
        is_edge,
        properties: properties
            .iter()
            .map(|p| SmallName::from_name(p.as_str()))
            .collect(),
        kind,
        property_type: None,
        options: OptionsForm::Absent,
    }
}
