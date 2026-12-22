//! The fixed namespaces of a Relate store (ADR-0116 §1).
//!
//! Every store has exactly three namespaces: [`Namespace::Neo4j`] (the user
//! data graph), [`Namespace::System`] (CE system database; holds no graph
//! data) and [`Namespace::SystemOntologies`] (holds no graph; the ontology
//! document lives behind the `db.ontology.*` procedures on `neo4j`). None
//! can be created, dropped or renamed, and names match case-insensitively.
//!
//! A namespace is listed or hidden (ADR-0830), one table:
//! [`Namespace::listed_form`]. A hidden namespace exists for the store —
//! its durable catalog entry and stored-name matching
//! ([`Namespace::from_stored_name`]) are unchanged — but no caller can
//! name it: no listing shows it, caller-facing resolution
//! ([`Namespace::resolve`], [`Namespace::parse`]) does not resolve it, and
//! it has no element-id segment. Sessions and statement routing carry a
//! [`ListedNamespace`], so a hidden namespace has no routing arm at all.

use std::fmt;
use std::str::FromStr;

use crate::{ce_messages, Error};

/// One of the three fixed namespaces of a store.
///
/// Element ids name their namespace through the middle segment of
/// `<kind>:<segment>:<n|r><id>` (ADR-0116 §7, ADR-0554): the segment is
/// dash-bearing and names the database — `rl-id` for `neo4j`. `system`
/// has no elements, and a hidden namespace has no segment (ADR-0830).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Namespace {
    /// The user data graph. The only namespace Cypher can write.
    Neo4j,
    /// The CE system database: SHOW commands, supported administration
    /// commands and procedure calls only. Holds no graph data.
    System,
    /// Holds no graph; kept for the store's durable databases catalog.
    /// Hidden (ADR-0830): unlisted and unaddressable by every caller.
    SystemOntologies,
}

/// A listed namespace (ADR-0830): the only kind a caller can name, a
/// session can sit in, or a statement can be routed to — proof, by type,
/// that the visibility table admitted it. Built only through
/// [`Namespace::listed_form`] (and the resolvers over it). Engine routing
/// machinery, not facade API — hence `doc(hidden)` here and on the
/// methods that produce it.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ListedNamespace {
    /// [`Namespace::Neo4j`].
    Neo4j,
    /// [`Namespace::System`].
    System,
}

impl ListedNamespace {
    /// The canonical (lowercase) namespace name.
    pub fn as_str(self) -> &'static str {
        self.namespace().as_str()
    }

    /// The namespace this listed form stands for.
    pub fn namespace(self) -> Namespace {
        match self {
            ListedNamespace::Neo4j => Namespace::Neo4j,
            ListedNamespace::System => Namespace::System,
        }
    }
}

impl From<ListedNamespace> for Namespace {
    fn from(listed: ListedNamespace) -> Self {
        listed.namespace()
    }
}

impl Namespace {
    /// Every namespace, in canonical order: `neo4j`, `system`,
    /// `system_ontologies` — the store's full vocabulary, hidden ones
    /// included. Caller-facing listings use [`Namespace::listed`].
    pub const ALL: [Namespace; 3] = [
        Namespace::Neo4j,
        Namespace::System,
        Namespace::SystemOntologies,
    ];

    /// The canonical (lowercase) namespace name.
    pub fn as_str(&self) -> &'static str {
        match self {
            Namespace::Neo4j => "neo4j",
            Namespace::System => "system",
            Namespace::SystemOntologies => "system_ontologies",
        }
    }

    /// The one visibility table (ADR-0830): the [`ListedNamespace`] a
    /// listed namespace routes as, or `None` for a hidden one. A hidden
    /// namespace exists for the store only: listed nowhere, resolved by no
    /// caller-facing name, routed nowhere, with no element-id segment. A
    /// future hidden namespace adds its `None` arm here; every resolver,
    /// listing and the routing type follow without new machinery.
    #[doc(hidden)]
    pub fn listed_form(self) -> Option<ListedNamespace> {
        match self {
            Namespace::Neo4j => Some(ListedNamespace::Neo4j),
            Namespace::System => Some(ListedNamespace::System),
            Namespace::SystemOntologies => None,
        }
    }

    /// Whether this namespace is hidden from callers
    /// ([`Namespace::listed_form`]).
    pub fn is_hidden(self) -> bool {
        self.listed_form().is_none()
    }

    /// The listed namespaces, in canonical order: what `SHOW DATABASES`
    /// and every caller-facing enumeration shows.
    pub fn listed() -> impl Iterator<Item = Namespace> {
        Namespace::listed_forms().map(Namespace::from)
    }

    /// [`Namespace::listed`] in routable form, derived from the one
    /// visibility table — for engine consumers that build per-namespace
    /// output and must never see a hidden namespace (`SHOW DATABASES`).
    #[doc(hidden)]
    pub fn listed_forms() -> impl Iterator<Item = ListedNamespace> {
        Namespace::ALL
            .into_iter()
            .filter_map(Namespace::listed_form)
    }

    /// Resolves a caller-supplied namespace name, case-insensitively
    /// (ADR-0116 §1), to its routable form. Returns `None` for any other
    /// name and for a hidden namespace's name (ADR-0830): every
    /// caller-facing resolution site (`USE`, connect, `set_namespace`)
    /// goes through here.
    #[doc(hidden)]
    pub fn resolve(name: &str) -> Option<ListedNamespace> {
        Namespace::from_stored_name(name).and_then(Namespace::listed_form)
    }

    /// Resolves a caller-supplied namespace name, case-insensitively, to
    /// the namespace itself; `None` for any other name and for a hidden
    /// one (ADR-0830) — for the sites that read a name without routing
    /// (`ALTER DATABASE`, `SHOW DATABASE <name>`, surface flags).
    pub fn parse(name: &str) -> Option<Namespace> {
        Namespace::from_stored_name(name).filter(|ns| !ns.is_hidden())
    }

    /// Matches a stored databases-catalog name (a checkpoint image key or a
    /// replayed redo name) against every namespace, hidden ones included,
    /// case-insensitively — the one matching rule, which [`Namespace::parse`]
    /// narrows to listed names. Store-side only: the catalog keeps hidden
    /// namespaces' entries; no caller-facing site resolves names through
    /// it, hence `doc(hidden)`.
    #[doc(hidden)]
    pub fn from_stored_name(name: &str) -> Option<Namespace> {
        Namespace::ALL
            .into_iter()
            .find(|ns| name.eq_ignore_ascii_case(ns.as_str()))
    }

    /// Whether Cypher can write this namespace. Only `neo4j` is writable
    /// (ADR-0116 §5: read many, write one).
    pub fn is_writable(&self) -> bool {
        matches!(self, Namespace::Neo4j)
    }

    /// The routable form of a listed namespace; for a hidden one the
    /// ordinary unknown-database rejection (42N00,
    /// [`ce_messages::graph_not_found`]), so a hidden namespace is
    /// indistinguishable from a name that never existed. The guard for
    /// typed entry points that skip [`Namespace::resolve`]
    /// (`Database::connect_typed`).
    #[doc(hidden)]
    pub fn require_listed(self) -> Result<ListedNamespace, Error> {
        self.listed_form()
            .ok_or_else(|| ce_messages::graph_not_found(self.as_str()))
    }

    /// The element-id middle segment for this namespace (ADR-0116 §7,
    /// ADR-0554), or `None` for `system`, which has no elements, and for
    /// every hidden namespace (ADR-0830: an id must not name it — pinned
    /// over the whole vocabulary by this module's tests). The
    /// segment is dash-bearing and names the database, as Neo4j's UUID
    /// segment does — clients classify an id as an element id by that
    /// observable dash (ADR-0554's Context).
    pub fn element_id_segment(&self) -> Option<&'static str> {
        match self {
            Namespace::Neo4j => Some("rl-id"),
            Namespace::System | Namespace::SystemOntologies => None,
        }
    }

    /// The inverse of [`Namespace::element_id_segment`]: maps an element-id
    /// middle segment back to its namespace. Returns `None` for any other
    /// segment (including `system`, which has none).
    pub fn from_element_id_segment(segment: &str) -> Option<Namespace> {
        Namespace::ALL
            .iter()
            .find(|ns| ns.element_id_segment() == Some(segment))
            .copied()
    }
}

/// The composite-database `graph.*` selector function names, lowercased
/// (ADR-0116 §3). One shared list: the planner's `use_target` resolves
/// these calls as `USE` selectors (with element-id resolution for
/// `graph.byElementId`) and rejects them with CE's 42N72 text in
/// expression position, while the executor's `SHOW FUNCTIONS` catalog
/// lists them as catalog-only entries (discoverable but not executable).
/// Two separate lists would drift.
pub const GRAPH_SELECTOR_FUNCTIONS: [(&str, usize); 4] = [
    ("graph.names", 0),
    ("graph.byname", 1),
    ("graph.byelementid", 1),
    ("graph.propertiesbyname", 1),
];

/// The selector *names*, derived from [`GRAPH_SELECTOR_FUNCTIONS`] — the one
/// table — for consumers that need a flat `&[&str]` (the executor's
/// catalog-only `SHOW FUNCTIONS` entries).
pub const GRAPH_SELECTOR_FUNCTION_NAMES: [&str; GRAPH_SELECTOR_FUNCTIONS.len()] = {
    let mut names = [""; GRAPH_SELECTOR_FUNCTIONS.len()];
    let mut i = 0;
    while i < GRAPH_SELECTOR_FUNCTIONS.len() {
        names[i] = GRAPH_SELECTOR_FUNCTIONS[i].0;
        i += 1;
    }
    names
};

/// True for the composite-database `graph.*` selector names
/// (case-insensitive). The one predicate home — callers never spell the
/// membership test themselves. Allocation-free: compares with
/// `eq_ignore_ascii_case` like `Namespace::parse` does.
pub fn is_graph_selector_function_name(name: &str) -> bool {
    graph_selector_arity(name).is_some()
}

/// The one arity table for the `graph.*` selector calls: `graph.names()`
/// takes no argument, the three element-name lookups take one. Every site
/// that resolves or rejects these calls checks arity through this table
/// first, so a wrong argument count reports Neo4j's 42I13 arity failure
/// rather than the composite-database 42N72 refusal (SemanticErrorPart3
/// "graph.byElementId with no argument is rejected"). `None` for a name
/// that is not a selector.
pub(crate) fn graph_selector_arity(name: &str) -> Option<usize> {
    GRAPH_SELECTOR_FUNCTIONS
        .iter()
        .find(|(selector, _)| name.eq_ignore_ascii_case(selector))
        .map(|(_, arity)| *arity)
}

/// The parsed shape of an element id (ADR-0116 §7):
/// `<kind>:<segment>:<n|r><id>`. This is the one parser for that three-part
/// structure, shared by `USE graph.byElementId(...)` resolution and
/// `db.nameFromElementId`; it only splits the shape — callers decide how
/// much of it to validate (`db.nameFromElementId` checks the kind prefix
/// and rejects an empty entity segment, but deliberately does not validate
/// the entity segment's contents).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElementIdRef<'a> {
    /// The first segment: the element kind (`4` node, `5` relationship).
    pub kind: &'a str,
    /// The middle segment: names the namespace, dash-bearing
    /// (ADR-0554): `rl-id`.
    pub segment: &'a str,
    /// The third segment: the entity reference (`n<id>` / `r<id>`), opaque.
    pub id: &'a str,
}

impl<'a> ElementIdRef<'a> {
    /// Split an element id into its three colon-separated segments, or
    /// `None` when it does not have exactly that shape.
    pub fn parse(id: &'a str) -> Option<ElementIdRef<'a>> {
        let mut parts = id.split(':');
        let parsed = ElementIdRef {
            kind: parts.next()?,
            segment: parts.next()?,
            id: parts.next()?,
        };
        if parts.next().is_some() {
            return None;
        }
        Some(parsed)
    }

    /// Whether the first segment names an element kind the engine writes —
    /// the one place the kind digit is resolved against
    /// [`ElementKind`]'s vocabulary, so a caller never re-spells it.
    pub fn has_known_kind(&self) -> bool {
        [ElementKind::Node, ElementKind::Rel]
            .into_iter()
            .any(|kind| kind.kind_segment() == self.kind)
    }

    /// The namespace the middle segment names (ADR-0116 §7), or `None`
    /// when it names no namespace.
    pub fn namespace(&self) -> Option<Namespace> {
        Namespace::from_element_id_segment(self.segment)
    }
}

/// The element kind an element id encodes: node (`4`/`n`) or relationship
/// (`5`/`r`). The digit and the entity prefix travel together, so a
/// mismatched pair cannot be expressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ElementKind {
    Node,
    Rel,
}

impl ElementKind {
    /// The first segment of the wire form (`4` node, `5` relationship).
    fn kind_segment(self) -> &'static str {
        match self {
            ElementKind::Node => "4",
            ElementKind::Rel => "5",
        }
    }

    /// The entity prefix of the third segment (`n`/`r`).
    fn entity_prefix(self) -> char {
        match self {
            ElementKind::Node => 'n',
            ElementKind::Rel => 'r',
        }
    }
}

/// The element id string of a node in `namespace` (`4:<segment>:n<id>`),
/// built through the same validated namespace the parser accepts — an
/// ad-hoc segment could emit an id the engine's own parser refuses.
pub fn node_element_id(id: i64, namespace: Namespace) -> Option<String> {
    element_id(id, namespace, ElementKind::Node)
}

/// The element id string of a relationship in `namespace`
/// (`5:<segment>:r<id>`).
pub fn rel_element_id(id: i64, namespace: Namespace) -> Option<String> {
    element_id(id, namespace, ElementKind::Rel)
}

/// The node id encoded in a relate element id, or `None` for a
/// relationship id, a foreign namespace, or a malformed value.
pub fn parse_node_element_id(s: &str) -> Option<i64> {
    parse_element_id(s, ElementKind::Node)
}

/// The relationship id encoded in a relate element id, or `None`.
pub fn parse_rel_element_id(s: &str) -> Option<i64> {
    parse_element_id(s, ElementKind::Rel)
}

/// One owner of the element-id wire form: the constructor and the decoder
/// share the kind digit, the namespace (validated through the canonical
/// [`Namespace::element_id_segment`] mapping — a bare `starts_with` would
/// accept `relateXYZ`), and the entity prefix.
fn element_id(id: i64, namespace: Namespace, kind: ElementKind) -> Option<String> {
    let segment = namespace.element_id_segment()?;
    Some(format!(
        "{}:{}:{}{}",
        kind.kind_segment(),
        segment,
        kind.entity_prefix(),
        id
    ))
}

fn parse_element_id(s: &str, kind: ElementKind) -> Option<i64> {
    let parsed = ElementIdRef::parse(s)?;
    if parsed.kind != kind.kind_segment() {
        return None;
    }
    parsed.namespace()?;
    parsed.id.strip_prefix(kind.entity_prefix())?.parse().ok()
}

impl fmt::Display for Namespace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Namespace {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Namespace::parse(s).ok_or(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_is_case_insensitive() {
        assert_eq!(Namespace::parse("neo4j"), Some(Namespace::Neo4j));
        assert_eq!(Namespace::parse("Neo4j"), Some(Namespace::Neo4j));
        assert_eq!(Namespace::parse("NEO4J"), Some(Namespace::Neo4j));
        assert_eq!(Namespace::parse("SYSTEM"), Some(Namespace::System));
        assert_eq!("neo4j".parse::<Namespace>(), Ok(Namespace::Neo4j));
    }

    #[test]
    fn parse_rejects_unknown_names() {
        assert_eq!(Namespace::parse(""), None);
        assert_eq!(Namespace::parse("nosuch"), None);
        assert_eq!(Namespace::parse("systemx"), None);
        assert_eq!(Namespace::parse("system_ontology"), None);
        assert!("movies".parse::<Namespace>().is_err());
    }

    #[test]
    fn display_and_as_str_are_canonical() {
        assert_eq!(Namespace::Neo4j.as_str(), "neo4j");
        assert_eq!(Namespace::System.as_str(), "system");
        assert_eq!(Namespace::SystemOntologies.as_str(), "system_ontologies");
        assert_eq!(Namespace::Neo4j.to_string(), "neo4j");
        assert_eq!(Namespace::System.to_string(), "system");
        assert_eq!(Namespace::SystemOntologies.to_string(), "system_ontologies");
    }

    #[test]
    fn only_neo4j_is_writable() {
        assert!(Namespace::Neo4j.is_writable());
        assert!(!Namespace::System.is_writable());
        assert!(!Namespace::SystemOntologies.is_writable());
    }

    #[test]
    fn system_ontologies_is_the_only_hidden_namespace() {
        // Derived over the full vocabulary: a namespace added to the enum
        // fails this pin until its visibility is decided in the table.
        let hidden: Vec<Namespace> = Namespace::ALL
            .into_iter()
            .filter(|ns| ns.is_hidden())
            .collect();
        assert_eq!(hidden, [Namespace::SystemOntologies]);
        assert_eq!(
            Namespace::listed().collect::<Vec<_>>(),
            [Namespace::Neo4j, Namespace::System]
        );
    }

    #[test]
    fn every_hidden_namespace_is_unnameable_and_every_listed_one_resolves() {
        for ns in Namespace::ALL {
            // Store-side matching sees every namespace, any case.
            assert_eq!(Namespace::from_stored_name(ns.as_str()), Some(ns));
            assert_eq!(
                Namespace::from_stored_name(&ns.as_str().to_ascii_uppercase()),
                Some(ns)
            );
            if ns.is_hidden() {
                assert_eq!(Namespace::parse(ns.as_str()), None, "{ns}");
                assert_eq!(Namespace::resolve(ns.as_str()), None, "{ns}");
                assert!(ns.as_str().parse::<Namespace>().is_err(), "{ns}");
                assert_eq!(ns.element_id_segment(), None, "{ns}");
                // The ordinary unknown-database rejection, nothing that
                // advertises the name as special.
                let err = ns.require_listed().unwrap_err();
                assert!(
                    matches!(&err, Error::DatabaseNotFound { name } if name == ns.as_str()),
                    "{err}"
                );
            } else {
                assert_eq!(Namespace::parse(ns.as_str()), Some(ns), "{ns}");
                // The routable form round-trips to the namespace itself.
                let listed = ns.require_listed().unwrap();
                assert_eq!(listed.namespace(), ns, "{ns}");
                assert_eq!(Namespace::resolve(ns.as_str()), Some(listed), "{ns}");
            }
        }
    }

    #[test]
    fn element_id_segments_round_trip() {
        assert_eq!(Namespace::Neo4j.element_id_segment(), Some("rl-id"));
        assert_eq!(Namespace::System.element_id_segment(), None);
        assert_eq!(Namespace::SystemOntologies.element_id_segment(), None);
        for ns in Namespace::ALL {
            if let Some(segment) = ns.element_id_segment() {
                assert_eq!(Namespace::from_element_id_segment(segment), Some(ns));
            }
        }
        // `system` has no segment, the retired hidden-namespace segment
        // names nothing (ADR-0830), and unknown segments map to nothing.
        assert_eq!(Namespace::from_element_id_segment("system"), None);
        assert_eq!(Namespace::from_element_id_segment("rl-onto"), None);
        assert_eq!(Namespace::from_element_id_segment("rl-id.system"), None);
        assert_eq!(Namespace::from_element_id_segment("neo4j"), None);
        assert_eq!(Namespace::from_element_id_segment(""), None);
    }

    #[test]
    fn element_ids_carry_a_dash_so_shape_sniffing_clients_classify_them() {
        // ADR-0554: real Neo4j ids carry dashes (the database UUID
        // segment), and clients — Neo4j Browser's neighbour expansion is
        // the recorded case — pick the element-id code path by exactly
        // that observable property, parsing the string as a legacy
        // integer otherwise. Every emitted id must keep a dash.
        for ns in Namespace::ALL {
            if ns.element_id_segment().is_some() {
                assert!(node_element_id(7, ns).unwrap().contains('-'));
                assert!(rel_element_id(9, ns).unwrap().contains('-'));
            }
        }
    }

    #[test]
    fn element_id_ref_parses_the_three_part_shape() {
        let parsed = ElementIdRef::parse("4:rl-id:r9").unwrap();
        assert_eq!(parsed.kind, "4");
        assert_eq!(parsed.segment, "rl-id");
        assert_eq!(parsed.id, "r9");
        assert_eq!(parsed.namespace(), Some(Namespace::Neo4j));
        assert_eq!(
            ElementIdRef::parse("4:rl-onto:n1").unwrap().namespace(),
            None
        );
        assert_eq!(
            ElementIdRef::parse("5:rl-id:n1").unwrap().namespace(),
            Some(Namespace::Neo4j)
        );
        // Only the shape is split: kind and entity segment stay opaque.
        let parsed = ElementIdRef::parse("4:rl-id:999999").unwrap();
        assert_eq!(parsed.id, "999999");
        // Not exactly three segments, or a segment naming no namespace.
        assert_eq!(ElementIdRef::parse("garbage"), None);
        assert_eq!(ElementIdRef::parse("4:rl-id"), None);
        assert_eq!(ElementIdRef::parse("4:rl-id:n1:extra"), None);
        assert_eq!(ElementIdRef::parse("4::n1").unwrap().namespace(), None);
        assert_eq!(
            ElementIdRef::parse("4:00000000-0000-0000-0000-000000000000:n1")
                .unwrap()
                .namespace(),
            None
        );
    }

    #[test]
    fn graph_selector_functions_are_the_four_composite_selectors() {
        assert_eq!(
            GRAPH_SELECTOR_FUNCTIONS,
            [
                ("graph.names", 0),
                ("graph.byname", 1),
                ("graph.byelementid", 1),
                ("graph.propertiesbyname", 1)
            ]
        );
        assert_eq!(
            GRAPH_SELECTOR_FUNCTION_NAMES,
            [
                "graph.names",
                "graph.byname",
                "graph.byelementid",
                "graph.propertiesbyname"
            ]
        );
        // Already lowercase: `is_graph_selector_function_name` matches
        // case-insensitively against them (`eq_ignore_ascii_case`).
        for (name, _) in GRAPH_SELECTOR_FUNCTIONS {
            assert_eq!(name, name.to_ascii_lowercase());
        }
        assert!(is_graph_selector_function_name("Graph.ByName"));
        assert!(!is_graph_selector_function_name("graph.x"));
    }

    #[test]
    fn all_lists_every_namespace_in_order() {
        assert_eq!(
            Namespace::ALL,
            [
                Namespace::Neo4j,
                Namespace::System,
                Namespace::SystemOntologies
            ]
        );
    }
}
