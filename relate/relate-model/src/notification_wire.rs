//! The query-notification vocabulary and its two wire forms (ADR-0363):
//! one table of kinds (code, GQLSTATUS, severity, category, title and
//! canonical remedy), the notification record every surface projects from,
//! and the native and Neo4j-shaped serializers.
//!
//! Lives beside the plan vocabulary in `plan_wire` — whose presentation
//! model lives with its one consumer in the formatter (ADR-0400) — and is
//! re-exported through [`super`] so `wire::Notification` is the one public
//! path, matching that layout.
//!
//! Two shapes exist by design (ADR-0363 decisions 9/11/12):
//!
//! - the **native** form carries `code`, `gql_status`, `severity`,
//!   `category`, `title`, `description`, `remedy` and — on operator-scoped
//!   kinds — `operator_id`, with the diagnosis and the action as separate
//!   fields;
//! - the **Neo4j-shaped** form (Bolt and the HTTP Query API v2) carries
//!   exactly `code`, `title`, `description`, `severity`, `category`; the
//!   remedy folds into `description` as ` (remedy: <remedy>)` and no
//!   `remedy` or `position` key ever appears.

use serde_json::{Map, Value};

/// The severity spellings (ADR-0363 decision 1): Neo4j's two severities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationSeverity {
    /// An informational hint (`INFORMATION`).
    Information,
    /// A warning (`WARNING`).
    Warning,
}

impl NotificationSeverity {
    /// The wire spelling — the one severity vocabulary.
    pub fn as_str(self) -> &'static str {
        match self {
            NotificationSeverity::Information => "INFORMATION",
            NotificationSeverity::Warning => "WARNING",
        }
    }
}

impl std::fmt::Display for NotificationSeverity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The category spellings (ADR-0363 decision 1): the categories in scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationCategory {
    /// A performance hint (`PERFORMANCE`).
    Performance,
    /// A name the catalog does not know (`UNRECOGNIZED`).
    Unrecognized,
    /// A deprecated feature (`DEPRECATION`).
    Deprecation,
    /// A schema DDL note (`SCHEMA`): the informational 00NA0-00NA2 family.
    Schema,
    /// An unfulfilled planner hint (`HINT`): the 01N31/01N30 family.
    Hint,
}

impl NotificationCategory {
    /// The wire spelling — the one category vocabulary.
    pub fn as_str(self) -> &'static str {
        match self {
            NotificationCategory::Performance => "PERFORMANCE",
            NotificationCategory::Unrecognized => "UNRECOGNIZED",
            NotificationCategory::Deprecation => "DEPRECATION",
            NotificationCategory::Schema => "SCHEMA",
            NotificationCategory::Hint => "HINT",
        }
    }
}

impl std::fmt::Display for NotificationCategory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One row of the notification vocabulary (ADR-0363 decision 1). The
/// trigger column of the ADR's table is documentation for the detector
/// nodes; the runtime needs the metadata below.
struct NotificationRow {
    code: &'static str,
    gql_status: &'static str,
    severity: NotificationSeverity,
    category: NotificationCategory,
    title: &'static str,
    remedy: &'static str,
    /// Whether the plan table renders this kind in its `Warnings` column
    /// (ADR-0363 decision 8) — the one membership fact `is_plan_warning`
    /// reads.
    plan_warning: bool,
    /// Whether two notifications of this kind with the same description
    /// are two occurrences that must both be reported (ADR-0363
    /// decision 6) — the one membership fact `dedups_identical` reads.
    /// Neo4j reports one notification per occurrence (a deprecated call,
    /// a clause-shaped deprecation, a per-hint diagnostic), so those kinds
    /// set it; a name-based diagnostic collapses and does not.
    occurrence_scoped: bool,
}

// The one notification vocabulary (ADR-0363 decision 1): every kind's code,
// GQLSTATUS, severity, category, title and canonical remedy, one entry per
// kind. Engine-own kinds use the `Relate.Notification.*` namespace and a `C`
// in GQLSTATUS position 3; a kind whose diagnostic matches Neo4j's keeps
// Neo4j's code and status.
//
// The one macro generates the `NotificationKind` enum, its `ALL` listing and
// the exhaustive variant-to-row binding from this single table, so a new
// kind is one entry and cannot be omitted from any of the three.
macro_rules! notification_vocabulary {
    ($(
        $(#[$doc:meta])*
        $kind:ident {
            code: $code:expr,
            gql_status: $gql_status:expr,
            severity: $severity:expr,
            category: $category:expr,
            title: $title:expr,
            remedy: $remedy:expr,
            plan_warning: $plan_warning:expr,
            occurrence_scoped: $occurrence_scoped:expr $(,)?
        }
    )*) => {
        /// The notification kinds (ADR-0363 decision 1) — the row identities
        /// of the one vocabulary below, generated from its single table.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum NotificationKind {
            $($(#[$doc])* $kind,)*
        }

        impl NotificationKind {
            /// Every kind, in vocabulary order.
            #[cfg(test)]
            pub(crate) const ALL: &'static [NotificationKind] =
                &[$(NotificationKind::$kind),*];

            /// The vocabulary row for this kind — the one lookup every
            /// metadata accessor reads, so no accessor re-spells a code or
            /// status.
            fn row(self) -> &'static NotificationRow {
                match self {
                    $(NotificationKind::$kind => &NotificationRow {
                        code: $code,
                        gql_status: $gql_status,
                        severity: $severity,
                        category: $category,
                        title: $title,
                        remedy: $remedy,
                        plan_warning: $plan_warning,
                        occurrence_scoped: $occurrence_scoped,
                    },)*
                }
            }
        }
    };
}

notification_vocabulary! {
    /// A multi-pattern `MATCH` whose patterns share no join anchor.
    CartesianProduct {
        code: "Neo.ClientNotification.Statement.CartesianProduct",
        gql_status: "03N90",
        severity: NotificationSeverity::Information,
        category: NotificationCategory::Performance,
        title: "Cartesian product",
        remedy: "Give the patterns a join anchor: reuse a node variable across them, or add a \
                 pattern that relates their endpoints; otherwise run them as separate queries.",
        plan_warning: true,
        occurrence_scoped: true,
    }
    /// A variable-length relationship pattern with no upper bound.
    UnboundedVariableLengthPattern {
        code: "Neo.ClientNotification.Statement.UnboundedVariableLengthPattern",
        gql_status: "03N91",
        severity: NotificationSeverity::Information,
        category: NotificationCategory::Performance,
        title: "Unbounded variable-length pattern",
        remedy: "Bound the expansion (`[:R*1..5]`) where arbitrary length is not required, or add \
                 a selective endpoint/label predicate and a `LIMIT`.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// A label-less node scan while a property index exists.
    AllNodesScan {
        code: "Relate.Notification.Statement.AllNodesScan",
        gql_status: "03C90",
        severity: NotificationSeverity::Information,
        category: NotificationCategory::Performance,
        title: "All nodes scan",
        remedy: "Name the label the scan intends (`MATCH (n:<Label>)`); on the index's label the \
                 scan becomes an index-backed lookup.",
        plan_warning: true,
        occurrence_scoped: false,
    }
    /// A static label disjunction no seek serves: the scan answers per
    /// disjunct label (LABS-1083).
    LabelDisjunctionScan {
        code: "Relate.Notification.Statement.LabelDisjunctionScan",
        gql_status: "03C94",
        severity: NotificationSeverity::Information,
        category: NotificationCategory::Performance,
        title: "Label disjunction scan",
        remedy: "Create a range index on each disjunct label's filtered property: the disjunction \
                 then serves as per-label keyed lookups instead of per-label scans.",
        plan_warning: true,
        occurrence_scoped: false,
    }
    /// A label/property equality with no range index on the pair.
    MissingIndex {
        code: "Relate.Notification.Statement.MissingIndex",
        gql_status: "03C91",
        severity: NotificationSeverity::Information,
        category: NotificationCategory::Performance,
        title: "Missing index",
        remedy: "`CREATE INDEX relate_Person__email FOR (n:Person) ON (n.email)` — the exact \
                 runnable statement, with the name derived deterministically from label and \
                 property.",
        plan_warning: false,
        occurrence_scoped: false,
    }
    /// An aggregation whose input estimate reaches the eager threshold.
    EagerAggregation {
        code: "Relate.Notification.Statement.EagerAggregation",
        gql_status: "03C92",
        severity: NotificationSeverity::Information,
        category: NotificationCategory::Performance,
        title: "Eager aggregation",
        remedy: "Reduce the rows reaching the aggregation with a selective label/property \
                 predicate or a `LIMIT` before it; profile again to confirm the buffered input \
                 shrank.",
        plan_warning: false,
        occurrence_scoped: false,
    }
    /// `PROFILE` only: an estimate at least 10x the actual rows.
    EstimationMiss {
        code: "Relate.Notification.Statement.EstimationMiss",
        gql_status: "03C93",
        severity: NotificationSeverity::Information,
        category: NotificationCategory::Performance,
        title: "Estimation miss",
        remedy: "Rework the operator's input so the estimate can see the filter (add the \
                 selective predicate at the scan, or reorder the join); the estimate is a planner \
                 assumption, not a runtime fact.",
        plan_warning: true,
        occurrence_scoped: false,
    }
    /// A node pattern naming a label absent from the catalog.
    UnknownLabelWarning {
        code: "Neo.ClientNotification.Statement.UnknownLabelWarning",
        gql_status: "01N50",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Unrecognized,
        title: "Unknown label",
        remedy: "Check the spelling; the label exists after the first write that creates it, and \
                 no index or constraint uses the unknown name.",
        plan_warning: false,
        occurrence_scoped: false,
    }
    /// A relationship pattern naming a type absent from the catalog.
    UnknownRelationshipTypeWarning {
        code: "Neo.ClientNotification.Statement.UnknownRelationshipTypeWarning",
        gql_status: "01N51",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Unrecognized,
        title: "Unknown relationship type",
        remedy: "Check the spelling; the type exists after the first write that creates it.",
        plan_warning: false,
        occurrence_scoped: false,
    }
    /// A predicate or property access naming an absent property key.
    UnknownPropertyKeyWarning {
        code: "Neo.ClientNotification.Statement.UnknownPropertyKeyWarning",
        gql_status: "01N52",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Unrecognized,
        title: "Unknown property key",
        remedy: "Check the spelling; the key exists after the first write that sets it.",
        plan_warning: false,
        occurrence_scoped: false,
    }
    /// A statement referencing a parameter the caller did not supply.
    ParameterMissing {
        code: "Neo.ClientNotification.Statement.ParameterMissing",
        gql_status: "01N60",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Performance,
        title: "Parameter missing",
        remedy: "Supply the parameter(s): without them the statement can only be \
                 planned, never run.",
        plan_warning: false,
        occurrence_scoped: false,
    }
    /// A function call resolving to a deprecated catalog entry.
    DeprecatedFunction {
        code: "Neo.ClientNotification.Statement.FeatureDeprecationWarning",
        gql_status: "01N01",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Deprecation,
        title: "Deprecated function",
        remedy: "Replace the call with the catalog's `deprecated_by` (`id(n)` → `elementId(n)`).",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// A `CALL` resolving to a deprecated procedure.
    DeprecatedProcedure {
        code: "Neo.ClientNotification.Statement.FeatureDeprecationWarning",
        gql_status: "01N01",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Deprecation,
        title: "Deprecated procedure",
        remedy: "Use the registry's `deprecated_by` replacement instead; the replacement is the \
                 remedy.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// A relationship type list written with the deprecated `|:`
    /// separator (`[:R|:T]`); the plain bar (`[:R|T]`) replaces it.
    DeprecatedRelationshipTypeSeparator {
        code: "Neo.ClientNotification.Statement.FeatureDeprecationWarning",
        gql_status: "01N01",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Deprecation,
        title: "Deprecated relationship type separator",
        remedy: "Separate the relationship types with a single bar: `[:R|T]` instead of `[:R|:T]`.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// A `CALL { … }` subquery with no variable scope clause.
    CallSubqueryWithoutScope {
        code: "Neo.ClientNotification.Statement.FeatureDeprecationWarning",
        gql_status: "01N00",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Deprecation,
        title: "CALL subquery without scope",
        remedy: "Add the scope clause the body imports: `CALL (n) { … }`, or `CALL () { … }` when \
                 it imports nothing.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// A `MERGE` whose property map references the entity it merges.
    MergeSelfReference {
        code: "Neo.ClientNotification.Statement.FeatureDeprecationWarning",
        gql_status: "01N00",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Deprecation,
        title: "Merge self-reference",
        remedy: "Compute the property into a separate variable before the MERGE, or set it \
                 with ON CREATE SET after the merge.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// A projection subclause expression (`ORDER BY`/`WHERE`) referencing a
    /// variable that the projection's own alias re-binds.
    AmbiguousSubclauseReference {
        code: "Neo.ClientNotification.Statement.FeatureDeprecationWarning",
        gql_status: "01N01",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Deprecation,
        title: "Deprecated ambiguous subclause reference",
        remedy: "Reference the projection item by an alias, or use the `GROUP BY` clause.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// A projection subclause expression containing a complex projection
    /// item expression as a proper sub-expression.
    ComplexSubclauseReference {
        code: "Neo.ClientNotification.Statement.FeatureDeprecationWarning",
        gql_status: "01N01",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Deprecation,
        title: "Deprecated complex subclause reference",
        remedy: "Reference the projection item expression by an alias.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// A `CREATE` whose property definition references an entity created in
    /// the same clause.
    CreateSelfReference {
        code: "Neo.ClientNotification.Statement.FeatureDeprecationWarning",
        gql_status: "01N00",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Deprecation,
        title: "Create self-reference",
        remedy: "Create the entity in a separate `CREATE` clause before referencing it, or set \
                 the property afterwards.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// A variable declared in a subquery that shadows an outer variable.
    SubqueryVariableShadowing {
        code: "Neo.ClientNotification.Statement.SubqueryVariableShadowing",
        gql_status: "03N60",
        severity: NotificationSeverity::Information,
        category: NotificationCategory::Unrecognized,
        title: "Subquery variable shadowing",
        remedy: "Import the outer variable with `CALL (name) { … }`, or rename the inner one.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// A dynamic property-key predicate on a variable whose label (or
    /// relationship type) carries an index no static predicate can serve.
    DynamicProperty {
        code: "Neo.ClientNotification.Statement.DynamicProperty",
        gql_status: "03N95",
        severity: NotificationSeverity::Information,
        category: NotificationCategory::Performance,
        title: "Queries using dynamic properties will use neither index seeks nor \
                index scans for those properties",
        remedy: "Use a static property so index lookups stay possible.",
        plan_warning: false,
        occurrence_scoped: false,
    }
    /// A relationship type expression no single type can satisfy.
    UnsatisfiableRelationshipTypeExpression {
        code: "Neo.ClientNotification.Statement.UnsatisfiableRelationshipTypeExpression",
        gql_status: "01N61",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Unrecognized,
        title: "Unsatisfiable relationship type expression",
        remedy: "Request one type or a disjunction of types; a relationship has exactly one type.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// A relationship variable repeated across pattern elements.
    RepeatedRelationshipVariable {
        code: "Neo.ClientNotification.Statement.RepeatedRelationshipVariable",
        gql_status: "01N63",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Unrecognized,
        title: "Repeated relationship pattern variable",
        remedy: "Use a distinct variable per relationship position; a relationship cannot be \
                 traversed twice in one pattern.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// A `SEARCH` index identifier sharing a name with a variable in scope.
    SearchIdentifierShadowingVariable {
        code: "Neo.ClientNotification.Statement.IdentifierShadowingVariable",
        gql_status: "03N63",
        severity: NotificationSeverity::Information,
        category: NotificationCategory::Unrecognized,
        title: "Identifier shadowing variable",
        remedy: "Rename the index or the variable; the index name is taken literally.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// A `shortestPath` whose predicates force exhaustive evaluation.
    ExhaustiveShortestPath {
        code: "Neo.ClientNotification.Statement.ExhaustiveShortestPath",
        gql_status: "03N92",
        severity: NotificationSeverity::Information,
        category: NotificationCategory::Performance,
        title: "Exhaustive shortest path",
        remedy: "Separate the existential predicate from the `MATCH` with `WITH` where possible.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// A schema DDL command that had no effect because an identical or
    /// schema-equivalent index/constraint already exists (`00NA0`).
    SchemaIndexOrConstraintAlreadyExists {
        code: "Neo.ClientNotification.Schema.IndexOrConstraintAlreadyExists",
        gql_status: "00NA0",
        severity: NotificationSeverity::Information,
        category: NotificationCategory::Schema,
        title: "Index or constraint already exists",
        remedy: "Drop the existing index or constraint first, or use a different name or schema.",
        plan_warning: false,
        occurrence_scoped: false,
    }
    /// A `DROP INDEX/CONSTRAINT … IF EXISTS` that had no effect because no
    /// such index/constraint exists (`00NA1`).
    SchemaIndexOrConstraintDoesNotExist {
        code: "Neo.ClientNotification.Schema.IndexOrConstraintDoesNotExist",
        gql_status: "00NA1",
        severity: NotificationSeverity::Information,
        category: NotificationCategory::Schema,
        title: "Index or constraint does not exist",
        remedy: "Check the name; `IF EXISTS` makes a missing index or constraint a no-op.",
        plan_warning: false,
        occurrence_scoped: false,
    }
    /// A `CREATE VECTOR INDEX` that omitted `vector.dimensions` (`00NA2`).
    SchemaVectorIndexDimensionsNotSpecified {
        code: "Neo.ClientNotification.Schema.VectorIndexDimensionsNotSpecified",
        gql_status: "00NA2",
        severity: NotificationSeverity::Information,
        category: NotificationCategory::Schema,
        title: "Vector index dimensions not specified",
        remedy: "Set `vector.dimensions` in `OPTIONS { indexConfig: { … } }` when creating the index.",
        plan_warning: false,
        occurrence_scoped: false,
    }
    /// A `USING INDEX` hint no catalog index can serve (`01N31`).
    HintedIndexNotFound {
        code: "Neo.ClientNotification.Schema.HintedIndexNotFound",
        gql_status: "01N31",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Hint,
        title: "The request (directly or indirectly) referred to an index that \
                does not exist.",
        remedy: "Create the index, or drop the hint.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// A `USING JOIN ON` hint the planner could not fulfil (`01N30`).
    JoinHintUnfulfillable {
        code: "Neo.ClientNotification.Statement.JoinHintUnfulfillableWarning",
        gql_status: "01N30",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Hint,
        title: "The database was unable to plan a hinted join.",
        remedy: "Try a different join key or restructure the query.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// An `OPTIONAL CALL` over a procedure that produces no rows (`03N61`).
    RedundantOptionalProcedure {
        code: "Neo.ClientNotification.Statement.RedundantOptionalProcedure",
        gql_status: "03N61",
        severity: NotificationSeverity::Information,
        category: NotificationCategory::Performance,
        title: "Redundant optional procedure",
        remedy: "Drop `OPTIONAL`: the procedure declares no return columns, so the call yields \
                 the same single row either way.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// An `OPTIONAL CALL { … }` whose body projects no columns (`03N62`).
    RedundantOptionalSubquery {
        code: "Neo.ClientNotification.Statement.RedundantOptionalSubquery",
        gql_status: "03N62",
        severity: NotificationSeverity::Information,
        category: NotificationCategory::Performance,
        title: "Redundant optional subquery",
        remedy: "Drop `OPTIONAL`: the subquery projects no columns, so the call yields the same \
                 single row either way.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// An ontology tool whose Cypher query failed parsing, lowering, or planning (`01C10`).
    OntologyToolInvalidQuery {
        code: "Relate.Notification.Ontology.ToolInvalidQuery",
        gql_status: "01C10",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Schema,
        title: "Ontology tool query failed validation",
        remedy: "Fix the tool's Cypher query syntax or references in the ontology document.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// A `CANONICAL_READ_QUERY` ontology tool whose query classifies as write or schema (`01C11`).
    OntologyToolReadQueryMutates {
        code: "Relate.Notification.Ontology.ToolReadQueryMutates",
        gql_status: "01C11",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Schema,
        title: "Read-only ontology tool query is not read-only",
        remedy: "Use a read-only Cypher query or declare the tool type as `CANONICAL_WRITE_QUERY`.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// An ontology tool with an undeclared `$param` reference or an unused declared parameter (`01C12`).
    OntologyToolParameterMismatch {
        code: "Relate.Notification.Ontology.ToolParameterMismatch",
        gql_status: "01C12",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Schema,
        title: "Ontology tool parameter mismatch",
        remedy: "Ensure every `$parameter` in the tool's query is declared in `parameters` and \
                 every declared parameter is referenced.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// Two ontology tools resolved to the same MCP tool name; the later tool was skipped (`01C13`).
    OntologyToolNameCollision {
        code: "Relate.Notification.Ontology.ToolNameCollision",
        gql_status: "01C13",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Schema,
        title: "Ontology tool name collision",
        remedy: "Rename one of the colliding tools or entities so resolved MCP tool names are unique.",
        plan_warning: false,
        occurrence_scoped: true,
    }
    /// An ontology tool's resolved name required sanitization or 64-character truncation (`01C14`).
    OntologyToolNameSanitized {
        code: "Relate.Notification.Ontology.ToolNameSanitized",
        gql_status: "01C14",
        severity: NotificationSeverity::Warning,
        category: NotificationCategory::Schema,
        title: "Ontology tool name sanitized or truncated",
        remedy: "Use `[a-zA-Z0-9_-]` characters and keep resolved tool names within 64 characters.",
        plan_warning: false,
        occurrence_scoped: true,
    }
}

impl NotificationKind {
    /// Whether two notifications of this kind with the same description are
    /// the same finding (`true`) or two occurrences that must both be
    /// reported (`false`). Name-based diagnostics collapse; every
    /// occurrence-scoped kind — a deprecated call, a clause-shaped
    /// deprecation, a per-pattern performance hint — keeps its duplicates,
    /// because Neo4j reports one notification per occurrence.
    pub fn dedups_identical(self) -> bool {
        !self.row().occurrence_scoped
    }

    /// Whether the plan table already renders this kind (ADR-0363
    /// decision 8): the kinds that project to a `PlanWarning` variant, whose
    /// one text rendering is the plan table's `Warnings` column plus footer
    /// (ADR-0344/0345). The other operator-scoped kinds (`UnboundedVariableLengthPattern`,
    /// `MissingIndex`, `EagerAggregation`) do not join that column, so a
    /// text block carries them. The membership is the row's `plan_warning`
    /// column, so a new kind states its side where it names its metadata.
    pub fn is_plan_warning(self) -> bool {
        self.row().plan_warning
    }

    /// The diagnostic code (`Neo.ClientNotification.*` for a Neo4j analog,
    /// `Relate.Notification.*` for an engine-own kind).
    pub fn code(self) -> &'static str {
        self.row().code
    }

    /// The GQLSTATUS value (`03N90`, `03C90`, `01N50`, …).
    pub fn gql_status(self) -> &'static str {
        self.row().gql_status
    }

    /// The severity (INFORMATION or WARNING).
    pub fn severity(self) -> NotificationSeverity {
        self.row().severity
    }

    /// The category (PERFORMANCE, UNRECOGNIZED or DEPRECATION).
    pub fn category(self) -> NotificationCategory {
        self.row().category
    }

    /// The one canonical human title for this kind — defined here, never
    /// invented by a caller.
    pub fn title(self) -> &'static str {
        self.row().title
    }

    /// The kind's canonical remedy, used when a notification carries no
    /// instance-specific one.
    pub fn remedy(self) -> &'static str {
        self.row().remedy
    }
}

/// One query notification (ADR-0363 decision 1): the record
/// `{ kind, description, remedy, operator_id }`.
///
/// The kind supplies the metadata — code, GQLSTATUS, severity, category,
/// title and the canonical remedy — so the record stores no copy of it and
/// the two cannot drift. `description` carries the instance detail (the
/// unknown name, the index text, the procedure name); an instance-specific
/// `remedy` overrides the kind's canonical text where the detector can name
/// the precise action (the exact `CREATE INDEX`, the `deprecated_by`
/// replacement). `operator_id` is the raising operator's `PlanNode.id`,
/// present only on operator-scoped kinds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    kind: NotificationKind,
    description: String,
    remedy: Option<String>,
    operator_id: Option<usize>,
}

impl Notification {
    /// One notification of `kind` with its instance `description`; no
    /// instance remedy (the kind's canonical remedy applies) and no
    /// operator association (statement-scoped until [`Self::with_operator_id`]).
    pub fn new(kind: NotificationKind, description: impl Into<String>) -> Self {
        Notification {
            kind,
            description: description.into(),
            remedy: None,
            operator_id: None,
        }
    }

    /// Attach an operator association — the raising `PlanNode.id` — the one
    /// way an operator-scoped notification gains `operator_id`.
    pub fn with_operator_id(mut self, operator_id: usize) -> Self {
        self.operator_id = Some(operator_id);
        self
    }

    /// Override the kind's canonical remedy with the instance-specific
    /// action (the exact runnable statement, the replacement name).
    pub fn with_remedy(mut self, remedy: impl Into<String>) -> Self {
        self.remedy = Some(remedy.into());
        self
    }

    /// The notification's kind — the vocabulary row identity.
    pub fn kind(&self) -> NotificationKind {
        self.kind
    }

    /// The instance detail — the unknown name, index text, procedure name
    /// or warning message.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The kind's diagnostic code.
    pub fn code(&self) -> &'static str {
        self.kind.code()
    }

    /// The kind's GQLSTATUS value.
    pub fn gql_status(&self) -> &'static str {
        self.kind.gql_status()
    }

    /// The kind's canonical title.
    pub fn title(&self) -> &'static str {
        self.kind.title()
    }

    /// The kind's severity.
    pub fn severity(&self) -> NotificationSeverity {
        self.kind.severity()
    }

    /// The kind's category.
    pub fn category(&self) -> NotificationCategory {
        self.kind.category()
    }

    /// The effective remedy: the instance-specific one when the detector
    /// supplied it, else the kind's canonical remedy. Every vocabulary kind
    /// carries a remedy, so this is never absent.
    pub fn remedy(&self) -> &str {
        self.remedy.as_deref().unwrap_or_else(|| self.kind.remedy())
    }

    /// The raising operator's `PlanNode.id`, on operator-scoped kinds only.
    pub fn operator_id(&self) -> Option<usize> {
        self.operator_id
    }

    /// The Neo4j-shaped description: the instance detail with the effective
    /// remedy folded in as ` (remedy: <remedy>)` (ADR-0363 decision 12).
    /// The one spelling both the legacy `description` and a status entry's
    /// `status_description` read, so the two cannot disagree.
    pub fn folded_description(&self) -> String {
        format!("{} (remedy: {})", self.description(), self.remedy())
    }

    /// The precedence class of the kind's GQLSTATUS (see
    /// [`GqlStatusClass`]).
    pub fn gql_status_class(&self) -> GqlStatusClass {
        GqlStatusClass::of(self.gql_status())
    }
}

/// The GQLSTATUS classes a status list orders by, in Neo4j's precedence:
/// no data, then warnings, then success, then informational (ADR-0941
/// decision 3). The derived `Ord` is that precedence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GqlStatusClass {
    /// Class `02`: no data.
    NoData,
    /// Class `01`: a warning.
    Warning,
    /// Class `00`: successful completion, including the `00NA*` schema notes.
    Success,
    /// Class `03`: informational.
    Informational,
}

impl GqlStatusClass {
    /// The class of a GQLSTATUS value — its two-character class code. Every
    /// status the engine sends is in the vocabulary or is one of the three
    /// result statuses, all in these four classes (the vocabulary test pins
    /// it), so another class is a broken invariant, not a value to default.
    pub fn of(gql_status: &str) -> GqlStatusClass {
        match gql_status.get(..2) {
            Some("02") => GqlStatusClass::NoData,
            Some("01") => GqlStatusClass::Warning,
            Some("00") => GqlStatusClass::Success,
            Some("03") => GqlStatusClass::Informational,
            _ => panic!("GQLSTATUS {gql_status:?} is outside the classes 00, 01, 02 and 03"),
        }
    }
}

/// The engine-native notification keys (ADR-0363 decision 9) — the
/// vocabulary [`notification_to_wire_json`] emits and every consumer
/// reads, single-sourced like [`super::plan_keys`].
pub mod notification_keys {
    /// The diagnostic code.
    pub const CODE: &str = "code";
    /// The GQLSTATUS value.
    pub const GQL_STATUS: &str = "gql_status";
    /// The severity spelling.
    pub const SEVERITY: &str = "severity";
    /// The category spelling.
    pub const CATEGORY: &str = "category";
    /// The canonical title.
    pub const TITLE: &str = "title";
    /// The instance diagnosis.
    pub const DESCRIPTION: &str = "description";
    /// The effective remedy (always present on the native form).
    pub const REMEDY: &str = "remedy";
    /// The raising operator's id (operator-scoped kinds only).
    pub const OPERATOR_ID: &str = "operator_id";
    /// The response envelope's always-present notification list.
    pub const NOTIFICATIONS: &str = "notifications";
    /// The Bolt ending summary's GQL status list (ADR-0941).
    pub const STATUSES: &str = "statuses";
}

/// The keys of one entry of the Bolt ending summary's `statuses` list and
/// of its `diagnostic_record` (ADR-0941 decision 2) — Neo4j's spellings,
/// single-sourced beside [`notification_keys`] whose `GQL_STATUS` and
/// `TITLE` the entry shares.
pub mod status_keys {
    /// The entry's description text.
    pub const STATUS_DESCRIPTION: &str = "status_description";
    /// The notification code, on a notification entry only.
    pub const NEO4J_CODE: &str = "neo4j_code";
    /// The entry's diagnostic record map.
    pub const DIAGNOSTIC_RECORD: &str = "diagnostic_record";
    /// The record's default `OPERATION` key.
    pub const OPERATION: &str = "OPERATION";
    /// The record's default `OPERATION_CODE` key.
    pub const OPERATION_CODE: &str = "OPERATION_CODE";
    /// The record's default `CURRENT_SCHEMA` key.
    pub const CURRENT_SCHEMA: &str = "CURRENT_SCHEMA";
    /// A notification's severity inside the record.
    pub const SEVERITY: &str = "_severity";
    /// A notification's category inside the record.
    pub const CLASSIFICATION: &str = "_classification";
}

/// The seven diagnostic fields of one notification's engine-native wire
/// object, keyed by the [`notification_keys`] vocabulary — the core
/// [`notification_to_wire_json`] layers the operator id onto, and the exact
/// object the agent-native plan document projects for a node's `warnings`
/// (the node already scopes the operator, so the join key is not repeated
/// there). One spelling of the field set, so a field added to the canonical
/// notification reaches every projection instead of drifting in a second
/// hand-rolled one.
pub(crate) fn notification_fields(notification: &Notification) -> Map<String, Value> {
    let mut obj = Map::new();
    obj.insert(
        notification_keys::CODE.into(),
        Value::String(notification.code().into()),
    );
    obj.insert(
        notification_keys::GQL_STATUS.into(),
        Value::String(notification.gql_status().into()),
    );
    obj.insert(
        notification_keys::SEVERITY.into(),
        Value::String(notification.severity().as_str().into()),
    );
    obj.insert(
        notification_keys::CATEGORY.into(),
        Value::String(notification.category().as_str().into()),
    );
    obj.insert(
        notification_keys::TITLE.into(),
        Value::String(notification.title().into()),
    );
    obj.insert(
        notification_keys::DESCRIPTION.into(),
        Value::String(notification.description().into()),
    );
    obj.insert(
        notification_keys::REMEDY.into(),
        Value::String(notification.remedy().into()),
    );
    obj
}

/// One notification's engine-native wire object (ADR-0363 decision 9):
/// `code`, `gql_status`, `severity`, `category`, `title`, `description`,
/// `remedy` and — on operator-scoped kinds — `operator_id`.
pub fn notification_to_wire_json(notification: &Notification) -> Value {
    let mut obj = notification_fields(notification);
    if let Some(operator_id) = notification.operator_id() {
        obj.insert(
            notification_keys::OPERATOR_ID.into(),
            Value::from(operator_id),
        );
    }
    Value::Object(obj)
}

/// A notification list in the engine-native form — the array the shared
/// success envelope always carries (empty on a plain run).
pub fn notifications_to_wire_json(notifications: &[Notification]) -> Value {
    Value::Array(
        notifications
            .iter()
            .map(notification_to_wire_json)
            .collect(),
    )
}

/// One notification's Neo4j-shaped entries (ADR-0363 decisions 11/12), in
/// Bolt's entry order: `code`, `title`, `description`, `severity`,
/// `category`. The effective remedy is folded into `description` as
/// ` (remedy: <remedy>)`; no `remedy` and no `position` entry is ever
/// emitted. This is the ordered form Bolt packs directly, without building
/// or re-reading a JSON object; [`notification_to_neo4j_json`] is the JSON
/// projection of the same entries.
pub fn notification_to_neo4j_entries(notification: &Notification) -> Vec<(&'static str, String)> {
    vec![
        (notification_keys::CODE, notification.code().to_string()),
        (notification_keys::TITLE, notification.title().to_string()),
        (
            notification_keys::DESCRIPTION,
            notification.folded_description(),
        ),
        (
            notification_keys::SEVERITY,
            notification.severity().as_str().to_string(),
        ),
        (
            notification_keys::CATEGORY,
            notification.category().as_str().to_string(),
        ),
    ]
}

/// One notification's Neo4j-shaped wire object (ADR-0363 decisions 11/12):
/// exactly `code`, `title`, `description`, `severity`, `category`, with the
/// remedy folded into `description` as ` (remedy: <remedy>)` and no `remedy`
/// or `position` key. Built from [`notification_to_neo4j_entries`].
///
/// The object's key order is the entries' order (ADR-0634) — the Neo4j
/// five-key order above. Bolt packs the entries through its own packer
/// and reads [`notification_to_neo4j_entries`] directly.
pub fn notification_to_neo4j_json(notification: &Notification) -> Value {
    let obj: Map<String, Value> = notification_to_neo4j_entries(notification)
        .into_iter()
        .map(|(key, value)| (key.to_owned(), Value::String(value)))
        .collect();
    Value::Object(obj)
}

#[cfg(test)]
#[path = "notification_wire/tests.rs"]
mod tests;
