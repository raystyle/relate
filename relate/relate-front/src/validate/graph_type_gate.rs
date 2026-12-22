//! ADR-0371 preview-gate predicates for the CIP graph-type family
//! (ADR-0388: CIP-283 optional properties, CIP-262 property default values, CIP-266
//! implied labels identifying node element types; CIP-275 `SHOW CURRENT
//! GRAPH TYPE` display variants): the AST-level checks
//! `parse_and_lower_statement_with_preview` runs before anything of a
//! statement lowers or plans. Each predicate answers "does this statement's
//! own text use the gated construct" from the parsed AST alone;
//! constructs that only materialize against *stored* graph-type state
//! (an `ADD` whose new identifying label is already implied by a stored
//! node element type) stay the executor's to fail closed -- the same
//! authored error, produced where the state lives.
//!
//! The predicates are one family over the same body walk: a single
//! collector runs once per admitted statement and yields the
//! `PreviewFeature`s the statement's bodies use, so admission is one
//! loop over that set -- a later graph-type gate is one more arm here,
//! not a fourth tree walk and a fourth admission branch.

use relate_core::PreviewFeature;
use relate_parser::type_normalize::{type_expr_to_canon, CanonKind};
use relate_parser::{Clause, GraphTypeBody, GraphTypeNodeTypeSpec};

/// The preview features a statement's graph-type bodies use, in registry
/// order (the first arm that finds a construct records it), deduplicated
/// -- the set admission loops over, once per statement.
pub(crate) type GraphTypeGates = Vec<PreviewFeature>;

/// Records `feature` once (a construct found again by a later body of
/// the same statement stays one entry).
fn note(gates: &mut GraphTypeGates, feature: PreviewFeature) {
    if !gates.contains(&feature) {
        gates.push(feature);
    }
}

/// Inspects one clause for preview-gated graph-type constructs, recording
/// any detected features into `gates`.
pub(crate) fn inspect_clause(clause: &Clause, gates: &mut GraphTypeGates) {
    if let Some(body) = clause_graph_type_body(clause) {
        inspect_body(body, gates);
    }
    // CIP-275: the display variants are a property of the SHOW
    // clause itself, not of a body.
    if let Clause::ShowCurrentGraphType(show) = clause {
        if show.variant.is_some() {
            note(gates, PreviewFeature::GraphTypeShowVariants);
        }
    }
}

/// The graph-type body a clause carries: `CREATE GRAPH TYPE`'s own body
/// and `ALTER CURRENT GRAPH TYPE`'s inline body (the `Named` target has
/// no body of its own). Every other clause carries none.
pub(super) fn clause_graph_type_body(clause: &Clause) -> Option<&GraphTypeBody> {
    match clause {
        Clause::CreateGraphType(c) => Some(&c.body),
        Clause::AlterCurrentGraphType(c) => match &c.target {
            relate_parser::AlterCurrentGraphTypeTarget::Body(body) => Some(body),
            relate_parser::AlterCurrentGraphTypeTarget::Named(_) => None,
        },
        _ => None,
    }
}

/// Folds one body's element types into `gates`: a bare `ANY` value type
/// or a `DEFAULT ON COMMIT` clause on any element-type property, and an
/// implied label naming another in-body node element type's identifying
/// label.
fn inspect_body(body: &GraphTypeBody, gates: &mut GraphTypeGates) {
    for node in &body.node_types {
        inspect_properties(&node.properties, gates);
    }
    for edge in &body.edge_types {
        inspect_properties(&edge.properties, gates);
    }
    for node in &body.node_types {
        if node_implied_labels_identify(body, node) {
            note(gates, PreviewFeature::GraphTypeImpliedLabels);
        }
    }
}

/// One element type's property list: the two per-property constructs.
fn inspect_properties(props: &[relate_parser::GraphTypePropertyType], gates: &mut GraphTypeGates) {
    for p in props {
        if p.default_value.is_some() {
            note(gates, PreviewFeature::GraphTypeDefaultValues);
        }
        let canon = type_expr_to_canon(&p.value_type);
        if matches!(
            &canon.kind,
            CanonKind::Predefined(relate_parser::PredefinedKind::Any)
        ) && !canon.not_null
        {
            note(gates, PreviewFeature::GraphTypeOptProps);
        }
    }
}

/// Whether one of `node`'s implied labels names another *in-body* node
/// element type's identifying label (CIP-266 inheritance). The implied
/// label's own node element type -- declared by this same statement or by
/// a later one -- is what makes the label identify an element type in the
/// merged graph type; the in-body half is what the AST can see.
fn node_implied_labels_identify(body: &GraphTypeBody, node: &GraphTypeNodeTypeSpec) -> bool {
    node.implied_labels.iter().any(|implied| {
        body.node_types
            .iter()
            .any(|other| other.identifying_label == *implied && !std::ptr::eq(other, node))
    })
}

#[cfg(test)]
mod tests {
    use relate_core::{PreviewFeature, PreviewFeatures};
    use relate_parser::parse;

    fn gates_of(query: &str) -> crate::preview_gate::DetectedGates {
        let stmt = parse(query).expect("parses");
        crate::preview_gate::scan_detected_gates(&stmt, PreviewFeatures::none()).expect("walks")
    }

    #[test]
    fn the_collector_finds_each_gated_construct() {
        // A plain body gates nothing.
        assert!(gates_of("ALTER CURRENT GRAPH TYPE SET { (:L => {p :: STRING}) }").is_empty());
        // CIP-283: the bare ANY element-type property.
        let detected = gates_of("ALTER CURRENT GRAPH TYPE SET { (:L => {p :: ANY}) }");
        assert!(detected.uses_graph_type_feature(PreviewFeature::GraphTypeOptProps));
        // CIP-262: the DEFAULT ON COMMIT clause.
        let detected = gates_of(
            "ALTER CURRENT GRAPH TYPE SET { (:L => {p :: STRING DEFAULT ON COMMIT 'x'}) }",
        );
        assert!(detected.uses_graph_type_feature(PreviewFeature::GraphTypeDefaultValues));
        // CIP-266: an implied label naming an in-body identifying label.
        let detected =
            gates_of("ALTER CURRENT GRAPH TYPE SET { (:A => {p :: STRING}), (:B => :A) }");
        assert!(detected.uses_graph_type_feature(PreviewFeature::GraphTypeImpliedLabels));
        // One statement using two gated constructs records both, once.
        let detected = gates_of(
            "ALTER CURRENT GRAPH TYPE SET { (:A => {p :: ANY}), (:B => :A {p :: STRING}) }",
        );
        assert!(detected.uses_graph_type_feature(PreviewFeature::GraphTypeOptProps));
        assert!(detected.uses_graph_type_feature(PreviewFeature::GraphTypeImpliedLabels));
        // `ANY NOT NULL` is not the optional property; a plain implied
        // label gates nothing.
        assert!(
            gates_of("ALTER CURRENT GRAPH TYPE SET { (:A => {p :: ANY NOT NULL}) }").is_empty()
        );
        // An independent property type constraint with ANY is not the
        // element-type construct either (it stays its own rejection).
        assert!(gates_of(
            "ALTER CURRENT GRAPH TYPE SET { \
             CONSTRAINT FOR (n:L) REQUIRE n.p IS :: STRING }",
        )
        .is_empty());
    }

    #[test]
    fn the_collector_finds_the_show_variants() {
        // CIP-275: either variant, with or without `AS GRAPH`, records the
        // feature once; the plain forms gate nothing.
        for query in [
            "SHOW CURRENT GRAPH TYPE AS CONSOLIDATED",
            "SHOW CURRENT GRAPH TYPE AS FLATTENED",
            "SHOW CURRENT GRAPH TYPE AS CONSOLIDATED AS GRAPH",
            "SHOW CURRENT GRAPH TYPE AS FLATTENED AS GRAPH SINGLE YIELD nodes",
        ] {
            assert!(
                gates_of(query).uses_graph_type_feature(PreviewFeature::GraphTypeShowVariants),
                "{query}"
            );
        }
        for query in [
            "SHOW CURRENT GRAPH TYPE",
            "SHOW CURRENT GRAPH TYPE AS GRAPH",
            "SHOW CURRENT GRAPH TYPE YIELD specification",
        ] {
            assert!(gates_of(query).is_empty(), "{query}");
        }
    }

    #[test]
    fn admission_fails_closed_for_the_show_variants_ungated() {
        // The row is hidden (ADR-0756). The shared closed-then-enabled
        // pair: the row's own sentence
        // (which only a semantic admission error renders — never a parse
        // error naming the syntax, never the opt-in error), then the same
        // query lowering behind the registry's fixture set.
        for query in [
            "SHOW CURRENT GRAPH TYPE AS CONSOLIDATED",
            "SHOW CURRENT GRAPH TYPE AS FLATTENED",
            "SHOW CURRENT GRAPH TYPE AS CONSOLIDATED AS GRAPH",
            "SHOW CURRENT GRAPH TYPE AS FLATTENED AS GRAPH SEPARATE",
            "SHOW CURRENT GRAPH TYPE AS FLATTENED YIELD specification WHERE true",
        ] {
            crate::test_gates::assert_closed_then_enabled(
                query,
                PreviewFeature::GraphTypeShowVariants,
            );
        }
        for query in [
            "SHOW CURRENT GRAPH TYPE",
            "SHOW CURRENT GRAPH TYPE AS GRAPH",
        ] {
            crate::parse_and_lower_statement_with_preview(query, PreviewFeatures::none())
                .unwrap_or_else(|e| panic!("{query}: {e}"));
        }
    }

    #[test]
    fn admission_fails_closed_with_the_authored_error_ungated() {
        // The trio's rows are hidden (ADR-0756): each construct fails
        // closed with its row's own authored sentence — never the opt-in
        // error, which would teach a scope no source can name — and the
        // enabled set comes from the registry's own fixture constructor,
        // so the enabled path stays tested for the reopening.
        let cases = [
            (
                "ALTER CURRENT GRAPH TYPE SET { (:L => {p :: ANY}) }",
                PreviewFeature::GraphTypeOptProps,
            ),
            (
                "ALTER CURRENT GRAPH TYPE SET { \
                 (:L => {p :: STRING DEFAULT ON COMMIT 'x'}) }",
                PreviewFeature::GraphTypeDefaultValues,
            ),
            (
                "ALTER CURRENT GRAPH TYPE SET { (:A => {p :: STRING}), (:B => :A) }",
                PreviewFeature::GraphTypeImpliedLabels,
            ),
        ];
        for (query, feature) in cases {
            crate::test_gates::assert_closed_then_enabled(query, feature);
        }
    }
}
