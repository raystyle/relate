//! The per-element compiler of the ontology → graph-type conversion
//! (ADR-0226 §2, re-based on the published model by ADR-0744 §4):
//! [`Element`] — the node or relationship entry that owns the
//! properties and constraints being compiled. The per-token
//! classification its declarations read lives in
//! [`token_mapping`](token::token_mapping), the constraint
//! correspondence its definitions compile through in
//! [`constraint_form`](constraint::constraint_form) — one concern per
//! file under this module.
//!
//! An element carries its id, whether it compiles to an edge type spec
//! (the one encoding of node-vs-relationship), and its properties and
//! constraints in document order — the published model's id-keyed
//! maps, whose values the decode has already brought to longhand: a
//! property's `key`/`unique`/`must_exist` flags arrive as named
//! constraint entries, so one uniform constraint-entry compilation
//! covers the shorthand and the explicit object alike. The methods here
//! derive everything one entry contributes to the body — typed property
//! declarations, standalone constraint definitions and skip reports —
//! leaving the document-level orchestration (entry ordering, endpoint
//! resolution, the relationship-type declaration policy of ADR-0668) to
//! [`to_graph_type_body`](super::to_graph_type_body).
//!
//! A property's type classifies once, at the [`Element::declaration`]
//! boundary: the token module's classification hands the declared token
//! and the property's vector dimension to one
//! [`TokenMapping`](token::TokenMapping) — the forms with
//! no graph-type equivalent carry their skip report's words, the
//! representable forms their CIP-176 value type — so the representable
//! arm re-asserts nothing.

mod constraint;
mod token;

use std::borrow::Cow;
use std::collections::HashSet;

use ontology_graph_spec::model::constraint::Constraint;
use ontology_graph_spec::model::node::Node;
use ontology_graph_spec::model::property::Property;
use ontology_graph_spec::model::relationship::{Relationship, RelationshipTarget};
use ontology_graph_spec::model::types::ConstraintType;
use relate_names::SmallName;
use relate_parser::{
    GraphTypeConstraintSpec, GraphTypeConstraintVerb, GraphTypeElementRef, GraphTypePropertyType,
    PredefinedKind, TypeExpr,
};

use super::SkipReport;
use crate::OntologyError;
use constraint::{constraint_form, constraint_spec, ConstraintForm};
use token::{token_mapping, TokenMapping};

/// The two element kinds a document carries — the one typed encoding of
/// node-vs-relationship the shared element compiler reads, so the
/// kind's word and its is-edge fact cannot drift apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ElementKind {
    /// A node entry.
    Node,
    /// A relationship entry.
    Relationship,
}

impl ElementKind {
    /// Whether the kind compiles to an edge type spec — the fact a
    /// compiled constraint definition carries.
    pub(crate) fn is_edge(self) -> bool {
        matches!(self, Self::Relationship)
    }

    /// The kind's word in element-level failures.
    fn word(self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::Relationship => "relationship",
        }
    }

    /// The one [`OntologyError::Mapping`] envelope for a failure about
    /// the element `key` of this kind:
    /// `Ontology <kind> '<key>' <detail>`.
    pub(crate) fn mapping(self, key: &str, detail: impl std::fmt::Display) -> OntologyError {
        OntologyError::Mapping(format!("Ontology {} '{key}' {detail}", self.word()))
    }
}

/// One property declaration's answer — the three real outcomes of a
/// declaration, replacing the positional `Option` pair the three
/// constructor spellings used to answer with (whose impossible
/// combinations — declaring without a form, skipping while
/// representing — could not exist yet had to be reasoned about):
///
/// - [`Declaration::Declared`] — the property's CIP-176 declaration;
/// - [`Declaration::DeclaredAndSkipped`] — a required property whose
///   type the body cannot express keeps its requirement as the
///   existence alias `ANY NOT NULL`, the type itself reported skipped;
/// - [`Declaration::Skipped`] — an optional property of such a type
///   declares nothing, and the skip entry is its whole contribution.
#[derive(Debug, Clone)]
enum Declaration {
    /// The property's CIP-176 declaration.
    Declared(GraphTypePropertyType),
    /// The declaration plus the skipped type's words.
    DeclaredAndSkipped(GraphTypePropertyType, Cow<'static, str>),
    /// The skip entry's words alone.
    Skipped(Cow<'static, str>),
}

impl Declaration {
    /// Record the skip this answer carries, if any, and answer the
    /// declaration to keep: the one entry point, so the two
    /// skip-carrying variants cannot drift apart.
    fn record(
        self,
        element: &str,
        id: &str,
        skips: &mut Vec<SkipReport>,
    ) -> Option<GraphTypePropertyType> {
        let (declaration, what) = match self {
            Self::Declared(declaration) => (Some(declaration), None),
            Self::Skipped(what) => (None, Some(what)),
            Self::DeclaredAndSkipped(declaration, what) => (Some(declaration), Some(what)),
        };
        if let Some(what) = what {
            skips.push(SkipReport::unrepresentable(element, id, what));
        }
        declaration
    }
}

/// One property's classification with the value type resolved (see
/// [`Element::classified`], the one constructor): the representable
/// class's CIP-176 value type, or the unrepresentable class's words.
enum Classified {
    /// The property's CIP-176 value type.
    Representable(TypeExpr),
    /// A form no graph-type property type expresses; the words name it
    /// in the skip report.
    Unrepresentable(Cow<'static, str>),
}

/// The element-level decorations one entry carries — the descriptive
/// members the conversion never compiles and reports as skipped: the
/// element's own aliases, description and reference (a relationship
/// entry's too), plus a node entry's optional labels (a relationship
/// entry declares no labels object). One constructor per entry kind, so
/// a decoration added to one kind joins the report by construction.
pub(super) struct ElementDecorations<'a> {
    /// Alternative names for the entry (plural, the element-level
    /// spelling).
    aliases: &'a [String],
    /// Human-readable description.
    description: Option<&'a str>,
    /// Informational URI pointing at an external definition.
    reference: Option<&'a str>,
    /// A node entry's optional labels; a relationship entry declares
    /// none.
    optional_labels: &'a [String],
    /// A relationship entry's two endpoint targets — the only
    /// descriptive members a relationship entry carries beyond the
    /// shared three, whose cardinality members report beside the other
    /// decorations; a node entry declares none.
    endpoints: Option<(&'a RelationshipTarget, &'a RelationshipTarget)>,
}

impl<'a> ElementDecorations<'a> {
    /// A node entry's decorations.
    pub(super) fn of_node(entry: &'a Node) -> Self {
        Self {
            aliases: &entry.aliases,
            description: carried(&entry.description),
            reference: carried(&entry.reference),
            optional_labels: &entry.labels.optional,
            endpoints: None,
        }
    }

    /// A relationship entry's decorations.
    pub(super) fn of_relationship(entry: &'a Relationship) -> Self {
        Self {
            aliases: &entry.aliases,
            description: carried(&entry.description),
            reference: carried(&entry.reference),
            optional_labels: &[],
            endpoints: Some((&entry.from, &entry.to)),
        }
    }

    /// The skip entries one element's decorations contribute, in the
    /// mapper's `"<what> on <element>"` shape: aliases (plural, the
    /// element-level spelling), a node's optional labels, description
    /// and reference, and a relationship entry's endpoint cardinalities
    /// — every element-level decoration reported by the one function,
    /// as property-less `NO_EQUIVALENT` reports — each through its own
    /// constructor, which owns the member facet and the message
    /// template (ADR-0826). One constructor per entry kind owns every
    /// member of its kind, so a decoration added to one kind joins the
    /// report by construction.
    fn skips(&self, key: &str, skips: &mut Vec<SkipReport>) {
        if !self.aliases.is_empty() {
            skips.push(SkipReport::decoration(key, "aliases"));
        }
        if !self.optional_labels.is_empty() {
            skips.push(SkipReport::decoration(key, "optional labels"));
        }
        for (member, present) in [
            ("description", self.description),
            ("reference", self.reference),
        ] {
            if present.is_some() {
                skips.push(SkipReport::decoration(key, member));
            }
        }
        // A carried cardinality member (`count`/`min_count`/`max_count`
        // on either endpoint) is one `NO_EQUIVALENT` report on the
        // entry's id (ADR-0826).
        if let Some((from, to)) = self.endpoints {
            for (end, target) in [("from", from), ("to", to)] {
                let carried = target.count.is_some()
                    || target.min_count.is_some()
                    || target.max_count.is_some();
                if carried {
                    skips.push(SkipReport::cardinality(key, end));
                }
            }
        }
    }
}

/// The published model's carried-string rule, stated once: an empty
/// string is the absent member (the schema cannot express a
/// present-but-empty description or reference meaningfully, and the
/// model spells both as plain strings). The endpoint references carry
/// one deliberately different rule — whitespace-only counts as absent
/// — under its own name in the parent module (`carried_trimmed`), so
/// the two policies never share a spelling.
fn carried(value: &str) -> Option<&str> {
    (!value.is_empty()).then_some(value)
}

/// The entry that owns the properties and constraints being compiled, for
/// named [`OntologyError::Mapping`] diagnostics.
///
/// `kind` is the one encoding of node-vs-relationship — the word the
/// mapping errors name and the constraint definitions' is-edge fact
/// derive from it. The identifying label its
/// compiled artifacts target is not carried: the target reference
/// every definition aims at is built where the element's
/// body-membership was decided, at the call site.
pub(super) struct Element<'a> {
    /// The entry's id in the document's map.
    pub(super) key: &'a str,
    /// The element's kind — the one node-vs-relationship encoding: it
    /// names the mapping errors and gives the constraint definitions
    /// their is-edge fact.
    pub(super) kind: ElementKind,
    /// The entry's properties, in document order.
    pub(super) properties: &'a indexmap::IndexMap<String, Property>,
    /// The entry's constraint entries, in document order (the decode's
    /// expanded flag entries beside the document's explicit ones).
    pub(super) constraints: &'a indexmap::IndexMap<String, Constraint>,
}

impl<'a> Element<'a> {
    /// The node-entry constructor — the kind and the entry's
    /// property and constraint borrows wired once, the mirror of
    /// [`ElementDecorations::of_node`].
    pub(super) fn of_node(key: &'a str, entry: &'a Node) -> Self {
        Self {
            key,
            kind: ElementKind::Node,
            properties: &entry.properties,
            constraints: &entry.constraints,
        }
    }

    /// The relationship-entry constructor — the mirror of
    /// [`ElementDecorations::of_relationship`].
    pub(super) fn of_relationship(key: &'a str, entry: &'a Relationship) -> Self {
        Self {
            key,
            kind: ElementKind::Relationship,
            properties: &entry.properties,
            constraints: &entry.constraints,
        }
    }

    fn mapping(&self, detail: impl std::fmt::Display) -> OntologyError {
        self.kind.mapping(self.key, detail)
    }

    /// The one guard every constraint property reference goes through:
    /// fails loudly when the element declares no such property. Name
    /// resolution as a concept died with the spec's property display
    /// `name` member (2.0.0, ADR-0874 §2) — a constraint names a
    /// property by its id, and the id either exists in the element's
    /// map or the reference is dangling.
    fn declared(&self, id: &str) -> Result<(), OntologyError> {
        if self.properties.contains_key(id) {
            Ok(())
        } else {
            Err(self.mapping(format!("references unknown property '{id}'.")))
        }
    }

    /// The ids of the element's required properties — every property an
    /// `EXISTS` constraint entry lists. The decode turned the
    /// `must_exist` shorthand into exactly such an entry, so one rule
    /// covers both spellings. An `EXISTS` covering several properties
    /// has no graph-type form, and each of its listed ids must be
    /// declared.
    fn required_ids(&self) -> Result<HashSet<&'a str>, OntologyError> {
        let mut required: HashSet<&'a str> = HashSet::with_capacity(self.properties.len());
        for constraint in self.constraints.values() {
            if constraint.r#type != ConstraintType::Exists {
                continue;
            }
            if constraint.properties.len() > 1 {
                return Err(self.mapping(
                    "has an existence constraint covering multiple properties, which is not \
                     representable in a graph type.",
                ));
            }
            for id in &constraint.properties {
                self.declared(id)?;
                required.insert(id.as_str());
            }
        }
        Ok(required)
    }

    /// Compile the element — the prelude every element conversion runs,
    /// stated once: the typed declarations and every skip entry the
    /// element's properties and decorations contribute — a
    /// relationship entry's endpoint cardinalities included, through
    /// the decorations prelude. The decisions that follow at the call
    /// sites — a node's dropped verdict, the target its constraint
    /// definitions aim at — read the answer.
    pub(super) fn compile(
        &self,
        decorations: ElementDecorations<'_>,
        skips: &mut Vec<SkipReport>,
    ) -> Result<Vec<GraphTypePropertyType>, OntologyError> {
        let required = self.required_ids()?;
        let declarations = self.properties_and_skips(&required, skips)?;
        decorations.skips(self.key, skips);
        Ok(declarations)
    }

    /// The element's typed property declarations plus the skips its
    /// properties contribute: the declarations in document order (an
    /// unrepresentable property contributes one only when required, as
    /// `ANY NOT NULL`), and one skip per unrepresentable property and
    /// per carried property decoration — the skips accumulate into
    /// `skips` like every sibling emitter, so the answer is the
    /// declarations alone.
    fn properties_and_skips(
        &self,
        required: &HashSet<&str>,
        skips: &mut Vec<SkipReport>,
    ) -> Result<Vec<GraphTypePropertyType>, OntologyError> {
        let mut declarations = Vec::with_capacity(self.properties.len());
        for (id, property) in self.properties {
            // The property's own decoration reports, then the one
            // declaration answer recorded in one call (the answer's
            // list is sorted, so the emission order is free).
            self.property_skips(id, property, skips);
            if let Some(declaration) = self
                .declaration(id, property, required)?
                .record(self.key, id, skips)
            {
                declarations.push(declaration);
            }
        }
        Ok(declarations)
    }

    /// One property's classification with the value type resolved —
    /// the declaration boundary's answer, where the vector dimension
    /// policy (the one place the property's `dimension` is read) and
    /// the CIP-176 construction of every representable token both
    /// live: the token table classifies the token alone
    /// ([`token_mapping`]), this resolves what the body can express.
    fn classified(
        &self,
        property: &Property,
        id: &str,
        not_null: bool,
    ) -> Result<Classified, OntologyError> {
        Ok(match token_mapping(property.r#type) {
            TokenMapping::Predefined(kind) => {
                Classified::Representable(TypeExpr::Predefined { kind, not_null })
            }
            TokenMapping::List(kind) => Classified::Representable(TypeExpr::List {
                // CIP-176 property types are closed: a list's inner
                // type is mandatory NOT NULL, so the spec's `LIST<X>`
                // maps to `LIST<X NOT NULL>` — a synonym mapping, not
                // a strengthening.
                element: Box::new(TypeExpr::Predefined {
                    kind,
                    not_null: true,
                }),
                not_null,
            }),
            TokenMapping::Unrepresentable(what) => Classified::Unrepresentable(what),
            TokenMapping::Vector(coord) => match property.dimension {
                Some(dimension) if dimension > 0 => Classified::Representable(TypeExpr::Vector {
                    coord: Some(coord),
                    dimension: Some(dimension),
                    not_null,
                }),
                // The dimension policy, decided once at the boundary
                // that reads it: an absent dimension is the
                // unrepresentable form (a graph-type vector property
                // type requires one), a non-positive one the loud
                // refusal.
                None => Classified::Unrepresentable(Cow::Borrowed("dimensionless vector property")),
                Some(dimension) => {
                    return Err(self.mapping(format!(
                        "property '{id}' has vector dimension {dimension}: a graph-type \
                         vector needs a positive dimension"
                    )));
                }
            },
        })
    }

    /// One property's declaration answer: the three real outcomes of a
    /// declaration, so the impossible combinations of a positional pair
    /// cannot exist. The declaration is absent exactly when the
    /// property's type has no graph-type form and the property is
    /// optional; the skip words are absent exactly when the type has a
    /// graph-type form. The published model defaults an absent `type`
    /// to `ANY`, so the untyped form and an explicit `ANY` classify
    /// alike. Each outcome constructs its own variant at its own site —
    /// nothing is threaded to a pairing match that re-derives what the
    /// classification already knew. An empty property id never
    /// declares — a graph-type property name is non-empty — but an
    /// optional unrepresentable property still reports its skip.
    ///
    /// # Errors
    ///
    /// [`OntologyError::Mapping`] for an empty property name that
    /// declares, or a non-positive vector dimension (ADR-0364 §5.4).
    fn declaration(
        &self,
        id: &str,
        property: &Property,
        required: &HashSet<&str>,
    ) -> Result<Declaration, OntologyError> {
        let not_null = required.contains(id);
        // The representable/unrepresentable split (the token table's
        // classification, the vector dimension policy resolved at
        // this — the one — boundary that reads the property's
        // `dimension`), each class constructing its own outcome.
        match self.classified(property, id, not_null)? {
            // Optional and unrepresentable: nothing to declare — the
            // skip words alone, and the empty id never fails (nothing
            // declares).
            Classified::Unrepresentable(what) if !not_null => Ok(Declaration::Skipped(what)),
            // A required property whose type the body cannot express
            // keeps its requirement as the existence alias
            // `ANY NOT NULL`, the type itself reported skipped.
            Classified::Unrepresentable(what) => Ok(Declaration::DeclaredAndSkipped(
                self.declaring(
                    id,
                    property,
                    TypeExpr::Predefined {
                        kind: PredefinedKind::Any,
                        not_null: true,
                    },
                )?,
                what,
            )),
            Classified::Representable(value_type) => Ok(Declaration::Declared(
                self.declaring(id, property, value_type)?,
            )),
        }
    }

    /// The one declaring construction — the empty-name boundary and the
    /// `GraphTypePropertyType` build both declaring paths share: the
    /// representable class, and the required unrepresentable alias
    /// (whose variant the caller attaches the skip words to).
    fn declaring(
        &self,
        id: &str,
        property: &Property,
        value_type: TypeExpr,
    ) -> Result<GraphTypePropertyType, OntologyError> {
        if id.is_empty() {
            return Err(self.empty_name(
                "property ''",
                format_args!("declares type '{}'", property.r#type.as_str()),
            ));
        }
        Ok(GraphTypePropertyType {
            name: SmallName::from_name(id),
            value_type,
            default_value: None,
            inline_constraint: None,
        })
    }

    /// The empty-name guard's one composer: the naming subject, what it
    /// was about to do with the empty name, and the rule — the rule's
    /// sentence written once for every guard that refuses an empty
    /// property name.
    fn empty_name(&self, subject: &str, doing: impl std::fmt::Display) -> OntologyError {
        self.mapping(format!(
            "{subject} {doing}: a graph-type property name is non-empty"
        ))
    }

    /// The skip entries one property's decorations contribute, in the
    /// mapper's `"<what> on <element>.<property>"` shape (singular
    /// `alias`, the property-level spelling) — the carried-string rule
    /// read through [`carried`], the one the element decorations use.
    /// Each is a `NO_EQUIVALENT` report — one constructor per carried
    /// decoration, the member facet as its argument, each witness
    /// built from the property id (ADR-0826).
    fn property_skips(&self, id: &str, property: &Property, skips: &mut Vec<SkipReport>) {
        if !property.one_of.is_empty() {
            skips.push(SkipReport::property_decoration(self.key, id, "one_of"));
        }
        for (member, value) in [
            ("pattern", property.pattern.as_str()),
            ("description", property.description.as_str()),
            ("reference", property.reference.as_str()),
        ] {
            if carried(value).is_some() {
                skips.push(SkipReport::property_decoration(self.key, id, member));
            }
        }
        if !property.aliases.is_empty() {
            skips.push(SkipReport::property_decoration(self.key, id, "alias"));
        }
    }

    /// The element's standalone constraint definitions, in document
    /// order: every `KEY`/`UNIQUE` constraint entry — the document's
    /// explicit objects and the decode-expanded flag entries alike,
    /// which the published model holds in one map — keeping each
    /// entry's `name` (the library's generated name for a flag entry,
    /// the document's own for an explicit one). An `EXISTS` entry's
    /// requirement is already compiled into its properties'
    /// declarations; it contributes no definition. `target` is the
    /// reference every definition aims at, built where the element's
    /// own body-membership was decided — a dropped element's
    /// constraints stay, aimed at the label without implying a declared
    /// node type.
    pub(super) fn constraint_specs(
        &self,
        target: GraphTypeElementRef,
    ) -> Result<Vec<GraphTypeConstraintSpec>, OntologyError> {
        let mut out = Vec::new();
        for (id, object) in self.constraints {
            if object.properties.is_empty() {
                return Err(self.mapping(format!(
                    "constraint '{id}' lists no properties: a graph-type constraint needs at \
                     least one"
                )));
            }
            // The entry's kind, classified once ([`constraint_form`])
            // and matched once: what this entry contributes to the
            // body — a definition, nothing (its requirement lives in
            // the declarations), or a refusal — reads from the one
            // answer.
            match constraint_form(object.r#type) {
                ConstraintForm::FoldedIntoDeclarations => continue,
                ConstraintForm::Unrepresentable(reason) => {
                    // The kind self-names through `as_str()`; the
                    // explanation is the classification's own payload
                    // ([`ConstraintForm::Unrepresentable`]), so this
                    // arm never re-states the kind it refused.
                    return Err(self.mapping(format!(
                        "constraint '{id}' is of type {}: the graph-type body cannot \
                         express {reason}",
                        object.r#type.as_str()
                    )));
                }
                ConstraintForm::Definition(verb) => {
                    out.push(self.definition(id, object, target.clone(), verb)?);
                }
            }
        }
        Ok(out)
    }

    /// One `KEY`/`UNIQUE` entry's standalone definition — the
    /// [`ConstraintForm::Definition`] arm's whole sub-compilation: the
    /// reference loop (each listed property id must be declared, an
    /// empty id refused), the canonical sort, and the
    /// [`constraint_spec`] build.
    fn definition(
        &self,
        id: &str,
        object: &Constraint,
        target: GraphTypeElementRef,
        verb: GraphTypeConstraintVerb,
    ) -> Result<GraphTypeConstraintSpec, OntologyError> {
        let mut resolved = Vec::with_capacity(object.properties.len());
        for property_id in &object.properties {
            if property_id.is_empty() {
                return Err(self.empty_name(
                    &format!("constraint '{id}'"),
                    "lists the empty property name",
                ));
            }
            self.declared(property_id)?;
            resolved.push(property_id.to_owned());
        }
        // A multi-property constraint body names its properties in
        // one canonical order: sorted by property id.
        resolved.sort();
        Ok(constraint_spec(
            object.name.clone(),
            self.kind.is_edge(),
            resolved,
            verb,
            target,
        ))
    }
}
