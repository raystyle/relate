//! The front's interpreter of the preview registry's typed gate sites
//! (ADR-0371, ADR-0662): which `ParseOptions` the enabled features switch on,
//! and the admission loop that fails closed on a detected gated construct.

use std::cell::{Cell, RefCell};

use relate_core::{
    DetectorKind, GateOwner, ParseOption, PreviewFeatures, Result, PREVIEW_FEATURES,
};

use relate_parser::lexer::ParseOptions;
use relate_parser::Statement;

use crate::ast::tree::{walk_statement_tree, walker_error};
use crate::validate;

/// Switch on the `ParseOptions` field a parse-site feature names. Total over
/// [`ParseOption`]: a new option must say which field it sets.
fn apply_parse_option(option: ParseOption, options: &mut ParseOptions) {
    match option {
        ParseOption::ObfuscatedLiterals => options.obfuscated_literals = true,
        ParseOption::MixedLabelSyntax => options.mixed_label_syntax = true,
        ParseOption::CypherAnnotations => options.cypher_annotations = true,
        ParseOption::VarlenParamBounds => options.varlen_param_bounds = true,
    }
}

/// A zero-allocation bitset representing a set of [`DetectorKind`]s.
#[derive(Clone, Copy, Default)]
struct DetectorSet(u8);

impl DetectorSet {
    const fn bit(kind: DetectorKind) -> u8 {
        match kind {
            DetectorKind::HybridSearch => 1 << 0,
            DetectorKind::LocalCallables => 1 << 1,
            DetectorKind::Float16 => 1 << 2,
            DetectorKind::PathConstruction => 1 << 3,
            DetectorKind::GqlValue => 1 << 4,
            DetectorKind::SimplePathMode => 1 << 5,
        }
    }

    fn insert(&mut self, kind: DetectorKind) {
        self.0 |= Self::bit(kind);
    }

    fn contains(self, kind: DetectorKind) -> bool {
        (self.0 & Self::bit(kind)) != 0
    }

    fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// The parse-affecting options derived from the store's preview set: each
/// enabled feature's parse-owned sites set their `ParseOptions` field.
pub(crate) fn parse_options(preview: PreviewFeatures) -> ParseOptions {
    let mut options = ParseOptions::default();
    for feature in PREVIEW_FEATURES {
        if !preview.enabled(*feature) {
            continue;
        }
        for site in feature.gate_sites() {
            // The owner vocabulary, not the site vocabulary: a site the
            // front does not own lands in one no-op arm here whatever it
            // is, so a new site kind names its consumer in
            // `GateSite::owner` and this match stays untouched.
            match site.owner() {
                GateOwner::Parse(option) => apply_parse_option(option, &mut options),
                // Detected after parsing ([`require_detected_gates`]) or
                // owned by a consumer outside the front.
                GateOwner::Detect(_) | GateOwner::GraphTypeWalk | GateOwner::External => {}
            }
        }
    }
    options
}

/// The collected set of detected preview gates from a single AST walk.
#[derive(Default)]
pub(crate) struct DetectedGates {
    detectors: DetectorSet,
    graph_type_gates: validate::GraphTypeGates,
}

impl DetectedGates {
    pub(crate) fn uses_detector(&self, kind: DetectorKind) -> bool {
        self.detectors.contains(kind)
    }

    pub(crate) fn uses_graph_type_feature(&self, feature: relate_core::PreviewFeature) -> bool {
        self.graph_type_gates.contains(&feature)
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.detectors.is_empty() && self.graph_type_gates.is_empty()
    }
}

/// Single-pass detection of all disabled preview-gated constructs across the
/// statement's AST tree. If all `Detect` and `GraphTypeWalk` preview features
/// are already enabled in `preview`, the AST walk is skipped completely.
pub(crate) fn scan_detected_gates(
    stmt: &Statement,
    preview: PreviewFeatures,
) -> Result<DetectedGates> {
    let mut needed = DetectorSet::default();
    let mut need_graph_type = false;

    for feature in PREVIEW_FEATURES {
        if preview.enabled(*feature) {
            continue;
        }
        for site in feature.gate_sites() {
            match site.owner() {
                GateOwner::Detect(kind) => needed.insert(kind),
                GateOwner::GraphTypeWalk => need_graph_type = true,
                GateOwner::Parse(_) | GateOwner::External => {}
            }
        }
    }

    if needed.is_empty() && !need_graph_type {
        return Ok(DetectedGates::default());
    }

    let hits = Cell::new(DetectorSet::default());
    let hit_graph_type_gates = RefCell::new(validate::GraphTypeGates::new());

    let record_hit = |kind| {
        let mut current = hits.get();
        current.insert(kind);
        hits.set(current);
    };

    walk_statement_tree(
        stmt,
        &mut |node| {
            if needed.contains(DetectorKind::LocalCallables)
                && !hits.get().contains(DetectorKind::LocalCallables)
                && !node.definitions().is_empty()
            {
                record_hit(DetectorKind::LocalCallables);
            }
            if needed.contains(DetectorKind::GqlValue)
                && !hits.get().contains(DetectorKind::GqlValue)
                && validate::node_uses_gql_value(node)
            {
                record_hit(DetectorKind::GqlValue);
            }
            if needed.contains(DetectorKind::SimplePathMode)
                && !hits.get().contains(DetectorKind::SimplePathMode)
                && validate::node_uses_simple_path_mode(node)
            {
                record_hit(DetectorKind::SimplePathMode);
            }
            Ok(())
        },
        &mut |clause| {
            if needed.contains(DetectorKind::HybridSearch)
                && !hits.get().contains(DetectorKind::HybridSearch)
                && validate::clause_uses_hybrid_search(clause)
            {
                record_hit(DetectorKind::HybridSearch);
            }
            if needed.contains(DetectorKind::Float16)
                && !hits.get().contains(DetectorKind::Float16)
                && validate::clause_uses_float16_property_type(clause)
            {
                record_hit(DetectorKind::Float16);
            }
            if need_graph_type {
                validate::inspect_clause_graph_type_gates(
                    clause,
                    &mut hit_graph_type_gates.borrow_mut(),
                );
            }
            Ok(())
        },
        &mut |expr| {
            if needed.contains(DetectorKind::Float16)
                && !hits.get().contains(DetectorKind::Float16)
                && validate::expr_uses_float16(expr)
            {
                record_hit(DetectorKind::Float16);
            }
            if needed.contains(DetectorKind::PathConstruction)
                && !hits.get().contains(DetectorKind::PathConstruction)
                && validate::expr_uses_path_construction(expr)
            {
                record_hit(DetectorKind::PathConstruction);
            }
            if needed.contains(DetectorKind::SimplePathMode)
                && !hits.get().contains(DetectorKind::SimplePathMode)
                && validate::expr_uses_simple_path_mode(expr)
            {
                record_hit(DetectorKind::SimplePathMode);
            }
            Ok(())
        },
    )
    .map_err(walker_error)?;

    Ok(DetectedGates {
        detectors: hits.get(),
        graph_type_gates: hit_graph_type_gates.into_inner(),
    })
}

/// The one gate loop, derived from the registry itself: each row's sites
/// are classified by [`GateSite::owner`], and only the `Detect` and
/// `GraphTypeWalk` owners act here — a new site kind names its consumer
/// in `owner()` and this loop stays untouched. A gated construct whose
/// row declares no detecting site is not detected here: the registry row
/// is where a new gate is declared.
///
/// Gates are detected in a single AST traversal via [`scan_detected_gates`],
/// skipping the walk entirely when all features are already enabled, and
/// iterated in [`PREVIEW_FEATURES`] order to preserve exact error precedence.
pub(crate) fn require_detected_gates(stmt: &Statement, preview: PreviewFeatures) -> Result<()> {
    let detected = scan_detected_gates(stmt, preview)?;
    for feature in PREVIEW_FEATURES {
        for site in feature.gate_sites() {
            // The owner vocabulary again: only the front's detectors and
            // graph-type walk can act here, whatever sites a row declares.
            let uses = match site.owner() {
                GateOwner::Detect(kind) => detected.uses_detector(kind),
                GateOwner::GraphTypeWalk => detected.uses_graph_type_feature(*feature),
                // Decided before parsing ([`parse_options`]) or owned by a
                // consumer outside the front.
                GateOwner::Parse(_) | GateOwner::External => false,
            };
            if uses {
                preview.require(*feature)?;
            }
        }
    }
    Ok(())
}
