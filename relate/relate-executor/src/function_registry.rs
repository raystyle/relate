//! Canonical built-in function registry: the one table of the functions
//! `SHOW FUNCTIONS` describes and the typed deprecation lookup the query
//! notifications read (ADR-0363 decision 5).
//!
//! Mirrors [`crate::procedure_registry`]: the table and its typed lookups
//! live here, while `show_catalog` only renders the rows. A catalog entry is
//! deprecated exactly when its `deprecated_by` option is `Some` (01N01), and
//! it is aggregate exactly when its own category is `Aggregating`, so there
//! is no second flag to keep aligned either way.
//!
//! Every advertised function owns at least one row here — there is no
//! placeholder entry — so a `SHOW FUNCTIONS` row always renders a real
//! description, its registry category and a CIP-113 signature over typed
//! parameters (ADR-0497 §8). The inventory is split by family into sibling
//! modules so no one file carries the whole table; [`FUNCTION_META_TABLES`]
//! is the one place that knows the parts.

use crate::catalog_meta::{DeprecatedBy, ProcArgMeta};

mod aggregate;
mod graph;
mod list;
mod numeric;
mod predicate;
mod scalar;
mod spatial;
mod string;
mod temporal;
mod trig;
mod vector;

/// The registry's classification vocabulary (CIP-84): the corpus catalogue's
/// closed fifteen-name category set, compiler-checked instead of a string
/// literal. `as_str()` is the cell the catalogue renders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FunctionCategory {
    Aggregating,
    Database,
    Graph,
    List,
    Logarithmic,
    Numeric,
    Path,
    Predicate,
    Scalar,
    Spatial,
    String,
    Temporal,
    Trigonometric,
    Uuid,
    Vector,
}

impl FunctionCategory {
    /// The category cell `SHOW FUNCTIONS` renders (the corpus spelling).
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            FunctionCategory::Aggregating => "Aggregating",
            FunctionCategory::Database => "Database",
            FunctionCategory::Graph => "Graph",
            FunctionCategory::List => "List",
            FunctionCategory::Logarithmic => "Logarithmic",
            FunctionCategory::Numeric => "Numeric",
            FunctionCategory::Path => "Path",
            FunctionCategory::Predicate => "Predicate",
            FunctionCategory::Scalar => "Scalar",
            FunctionCategory::Spatial => "Spatial",
            FunctionCategory::String => "String",
            FunctionCategory::Temporal => "Temporal",
            FunctionCategory::Trigonometric => "Trigonometric",
            FunctionCategory::Uuid => "UUID",
            FunctionCategory::Vector => "Vector",
        }
    }
}

/// One catalog row's metadata for a built-in function: its display-spelling
/// name, the category CIP-84 classifies it under, its description and its
/// typed parameters (the signature is derived from `args`/`return_type` by
/// [`render_function_signature`](crate::show_catalog), except for
/// `special_signature`).
///
/// The row is deprecated exactly when `deprecated_by` is `Some` (CIP-157), so
/// the flag and its replacement cannot disagree.
#[derive(Clone, Copy)]
pub(crate) struct FunctionMeta {
    /// The row's **display spelling** as the reference catalogue (Neo4j
    /// 2026.10.1) prints it (ADR-0497 §11): the one name a row owns — the
    /// renderer reads it for the catalogue's `name` cell and the signature —
    /// matched case-insensitively by [`function_metas`].
    pub(crate) name: &'static str,
    /// The registry's classification (CIP-84).
    pub(crate) category: FunctionCategory,
    pub(crate) description: &'static str,
    /// The signature **tail** for a row whose parameters are not an ordinary
    /// parameter list — the text after the name, starting at `(` — for the
    /// list-comprehension-styled quantifiers (`all`/`any`/`none`/`single`),
    /// `reduce` and `allReduce`, whose grammar CIP-113 keeps as a special
    /// case. The renderer prefixes the row's own [`name`](Self::name), so a
    /// tail can never spell a second name.
    pub(crate) special_signature: Option<&'static str>,
    /// The formal parameters, in signature order. Entries carrying a
    /// `default` keep the explicit struct literal so the default stays
    /// visible at its entry.
    pub(crate) args: &'static [ProcArgMeta],
    pub(crate) return_type: &'static str,
    /// The replacement when the function is deprecated (CIP-157's
    /// `deprecatedBy`); `None` means not deprecated.
    pub(crate) deprecated_by: Option<DeprecatedBy>,
}

impl FunctionMeta {
    /// Compact entry for the common case: an ordinary parameter list, no
    /// deprecation.
    pub(crate) const fn described(
        name: &'static str,
        category: FunctionCategory,
        description: &'static str,
        args: &'static [ProcArgMeta],
        return_type: &'static str,
    ) -> Self {
        Self {
            name,
            category,
            description,
            special_signature: None,
            args,
            return_type,
            deprecated_by: None,
        }
    }

    /// An alias row: `self` under another display spelling, every other
    /// cell shared, so an alias cannot drift from the row it aliases.
    pub(crate) const fn renamed(self, name: &'static str) -> Self {
        Self { name, ..self }
    }

    /// A deprecated row: `self` with the replacement its 01N01
    /// notification and `SHOW FUNCTIONS` cell name — the one construction
    /// for a row the deprecation lookup resolves, so the flag and its
    /// replacement cannot disagree.
    pub(crate) const fn deprecated(self, by: DeprecatedBy) -> Self {
        Self {
            deprecated_by: Some(by),
            ..self
        }
    }

    /// Whether the row is an aggregate: its own CIP-84 category *is* the
    /// `aggregating` catalog column, so a row cannot report one without the
    /// other.
    pub(crate) fn is_aggregating(&self) -> bool {
        matches!(self.category, FunctionCategory::Aggregating)
    }

    /// Whether the declared return type is a list — the type-shape
    /// question asked of the model, the declared-type parse stated once
    /// here beside the field it reads. ADR-0715's drift test filters on
    /// this rather than sniffing the string at the use site; test-gated
    /// because that guard is its one reader today (the
    /// `parse_and_check_static_ops` precedent).
    #[cfg(test)]
    pub(crate) fn returns_list(&self) -> bool {
        self.return_type.starts_with("LIST")
    }

    /// The temporal kind a row's declared return type names, or `None`
    /// when it is not temporal — the declared-type parse stated once
    /// beside the field it reads, delegated to the kind's own wire-name
    /// inverse (`TemporalKind::from_wire_name`, the one home of the
    /// UPPER wire spellings), the [`Self::returns_list`] precedent.
    /// Test-gated because that guard is its one reader.
    #[cfg(test)]
    pub(crate) fn temporal_return_kind(&self) -> Option<relate_core::temporal::TemporalKind> {
        relate_core::temporal::TemporalKind::from_wire_name(self.return_type)
    }
}

/// Every family's table, in scan order. [`function_metas`] reads this one
/// list, so adding a module means adding its `ENTRIES` here — nothing else
/// names the inventory.
///
/// Each row owns its **display spelling** as its `name` field, spelled as the
/// reference catalogue (Neo4j 2026.10.1) prints it (ADR-0497 §11): the 42
/// default mixed-case names (`allReduce`, `toBooleanList`,
/// `point.withinBBox`, …) plus the three gated `coll.has*` rows carry their
/// reference casing, every other name is the lowercase spelling. The name is
/// the one name a row owns — the renderer reads it for the catalogue's `name`
/// cell and the signature — and matching is case-insensitive, so the casing
/// is a rendering fact, never an admission rule. The set of mixed-case names
/// is pinned by
/// `show_catalog::the_catalog_renders_the_reference_display_spellings`.
const FUNCTION_META_TABLES: &[&[FunctionMeta]] = &[
    scalar::ENTRIES,
    list::ENTRIES,
    numeric::ENTRIES,
    trig::ENTRIES,
    string::ENTRIES,
    temporal::instant::ENTRIES,
    temporal::truncate::ENTRIES,
    temporal::gql::ENTRIES,
    temporal::duration::ENTRIES,
    temporal::epoch::ENTRIES,
    temporal::format::ENTRIES,
    aggregate::ENTRIES,
    predicate::ENTRIES,
    vector::ENTRIES,
    spatial::ENTRIES,
    graph::ENTRIES,
];

/// Every registry row, in table order: the one iteration of the inventory,
/// shared by [`function_metas`] and the tests that walk the whole table.
fn all_function_metas() -> impl Iterator<Item = &'static FunctionMeta> {
    FUNCTION_META_TABLES.iter().flat_map(|table| table.iter())
}

/// The registry rows a function name produces: exactly one for every name, or
/// several when the name has arity overloads, which CIP-113 keeps as separate
/// signature rows (`range`, `normalize`, `round`, `btrim`, `format`,
/// `coll.flatten`). Function calls match case-insensitively (CIP-230), so the
/// lookup compares the call name against each row's display spelling
/// case-insensitively, like the validator does.
pub(crate) fn function_metas(name: &str) -> impl Iterator<Item = &'static FunctionMeta> + use<'_> {
    all_function_metas().filter(move |meta| meta.name.eq_ignore_ascii_case(name))
}

/// CIP-230 reserved-namespace `graph.*` functions (`graph.names`,
/// `graph.byName`, `graph.byElementId`, `graph.propertiesByName`): real
/// Neo4j built-ins that enumerate/target constituent graphs of a *composite*
/// (Fabric) database. A single-graph embedded engine has no composite
/// database concept to execute these against (see MANIFEST.md CIP-61/107/
/// 147/193/212), so they're not in `validate::KNOWN_FUNCTIONS` and can't be
/// called -- but CIP-230's reserved-namespace list still expects them to be
/// *discoverable* via `SHOW FUNCTIONS` (01:[1]), so they get catalog-only
/// entries here, the same "listed but not executable" treatment the
/// `procedure_registry` table gives several procedures.
///
/// Derived from the core selector table ([`relate_core::GRAPH_SELECTOR_FUNCTION_NAMES`]):
/// the catalog-only list is exactly the selector names, in the table's
/// order, so a selector added (or removed) there reaches `SHOW FUNCTIONS`
/// with no second list to update. The arity lockstep test below pins each
/// name's catalog entry to the same table.
pub(crate) const CATALOG_ONLY_FUNCTIONS: &[&str] = &relate_core::GRAPH_SELECTOR_FUNCTION_NAMES;

/// The replacement when `name` resolves to a deprecated built-in function,
/// `None` otherwise. One typed lookup over the same table `SHOW FUNCTIONS`
/// renders, so no caller keeps a second list of deprecated names. A name's
/// arity rows share one `deprecated_by` (the lockstep test below), so the
/// first row that carries a replacement speaks for every sibling.
pub fn builtin_function_deprecation(name: &str) -> Option<DeprecatedBy> {
    function_metas(name).find_map(|meta| meta.deprecated_by)
}

#[cfg(test)]
mod tests {
    use crate::catalog_meta::DeprecationForm;

    use super::*;

    /// The `graph.*` selector arity table in `relate-core` and the
    /// catalog's own argument lists are one fact: a fifth selector added to
    /// either without the other fails here.
    #[test]
    fn graph_selector_arities_match_the_catalog() {
        for (name, arity) in relate_core::GRAPH_SELECTOR_FUNCTIONS {
            let metas: Vec<&FunctionMeta> = function_metas(name).collect();
            assert_eq!(metas.len(), 1, "{name} has no catalog entry");
            assert_eq!(metas[0].args.len(), arity, "{name}");
            assert!(CATALOG_ONLY_FUNCTIONS.contains(&name), "{name}");
        }
    }

    /// The lookup reads the one function catalog: `id` is deprecated with
    /// its `elementId` replacement (while its catalog display keeps the
    /// CIP-157 prose sentence), `elementId` itself is not, and an unknown
    /// name is not.
    #[test]
    fn function_deprecation_lookup_reads_the_function_catalog() {
        let replacement = builtin_function_deprecation("ID").expect("id is deprecated");
        assert_eq!(
            replacement.display(),
            "elementId or consider using an application-generated id"
        );
        assert_eq!(replacement.form(), DeprecationForm::Identifier("elementId"));
        assert!(builtin_function_deprecation("elementId").is_none());
        assert!(builtin_function_deprecation("no.such.function").is_none());
    }

    /// The misspelled legacy standard-deviation pair is the deprecated
    /// half of the aggregate catalogue, and the catalogue is the whole
    /// guard: exactly the misspelled pair carries a replacement, each
    /// replacement is an identifier naming a graduated row that exists
    /// exactly once (compared lowercased — the remedy's display casing
    /// is pinned where it renders, by the facade and `SHOW FUNCTIONS`
    /// tests), and the per-name lookup answers the same replacement in
    /// any casing.
    #[test]
    fn the_misspelled_stdev_aggregate_pair_is_the_deprecated_half() {
        let deprecated: Vec<(&'static str, DeprecatedBy)> = all_function_metas()
            .filter(|meta| meta.is_aggregating())
            .filter_map(|meta| meta.deprecated_by.map(|by| (meta.name, by)))
            .collect();
        let mut names: Vec<&str> = deprecated.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["stdev_pop", "stdev_samp"],
            "the deprecated aggregate rows are exactly the misspelled pair"
        );
        for (name, by) in deprecated {
            let DeprecationForm::Identifier(replacement) = by.form() else {
                panic!("{name}'s replacement is a clause")
            };
            let graduated = replacement.to_ascii_lowercase();
            assert_eq!(
                function_metas(graduated.as_str()).count(),
                1,
                "{name}'s replacement names the graduated row exactly once"
            );
            assert_eq!(
                builtin_function_deprecation(&name.to_ascii_uppercase()),
                Some(by),
                "{name} deprecated in any casing"
            );
        }
    }

    /// The table covers exactly the functions that can ever be listed — every
    /// name `SHOW FUNCTIONS` can iterate (with every preview gate enabled) has
    /// metadata, and the table invents no name the registry does not admit —
    /// so a catalogue row can never fall back to a placeholder. Rows are
    /// named by their display spellings (ADR-0497 §11), so each lowercases
    /// into the advertised set: a name that names another function — or a
    /// typo'd one — fails here.
    #[test]
    fn the_metadata_tables_cover_exactly_the_advertised_registry() {
        let every_gate = relate_front::validate::every_name_gate();
        let mut advertised: Vec<String> =
            crate::show_catalog::advertised_function_names(every_gate)
                .map(str::to_string)
                .collect();
        advertised.sort_unstable();
        let mut catalogued: Vec<String> = all_function_metas()
            .map(|meta| meta.name.to_ascii_lowercase())
            .collect();
        catalogued.sort_unstable();
        catalogued.dedup();
        assert_eq!(catalogued, advertised);
    }

    /// Arity sibling rows share one deprecation: every row of a name carries
    /// the same `deprecated_by`, so the per-name deprecation lookup
    /// ([`builtin_function_deprecation`]) cannot silently pick one sibling's
    /// replacement over another's.
    #[test]
    fn arity_sibling_rows_share_one_deprecation() {
        let mut by_name: Vec<(String, Option<DeprecatedBy>)> = all_function_metas()
            .map(|meta| (meta.name.to_ascii_lowercase(), meta.deprecated_by))
            .collect();
        by_name.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        for pair in by_name.windows(2) {
            if pair[0].0 == pair[1].0 {
                assert_eq!(
                    pair[0].1, pair[1].1,
                    "{}'s arity rows disagree on their replacement",
                    pair[0].0
                );
            }
        }
    }

    /// The recased aggregate names and the front's alias table are one fact in
    /// two layers (ADR-0497 §11): `FUNCTION_ALIASES`'s aggregate-class display
    /// — the spelling the lowering emits into IR — must equal the catalogue
    /// name the registry renders so the lowered IR and `SHOW FUNCTIONS` stay
    /// aligned.
    #[test]
    fn aggregate_alias_display_columns_match_the_registry_keys() {
        for a in relate_front::agg::aggregate_aliases() {
            let (alias, canonical, display) = (a.spelling, a.canonical, a.display);
            let metas: Vec<&FunctionMeta> = function_metas(canonical).collect();
            assert_eq!(metas.len(), 1, "{alias} -> {canonical} has no unique row");
            assert_eq!(
                metas[0].name, display,
                "{canonical}'s catalogue name disagrees with the alias table's display column"
            );
        }
    }
    /// ADR-0715's drift guard: the statically-list-returning names in
    /// relate-core (the type-discipline fact the front's boolean-position
    /// rule reads) are exactly this registry's non-aggregating
    /// `LIST<…>`-returning rows — the shared-arity-table contract, so the
    /// core table cannot drift from the catalogue and a new list-returning
    /// builtin is one edit plus a decision.
    #[test]
    fn the_core_list_returning_table_matches_the_registry() {
        let mut registry_list_names: Vec<String> = all_function_metas()
            .filter(|meta| !meta.is_aggregating())
            .filter(|meta| meta.returns_list())
            .map(|meta| meta.name.to_ascii_lowercase())
            .collect();
        registry_list_names.sort_unstable();
        registry_list_names.dedup();
        // The core table is the asserted list — spelled there, read here,
        // AS-IS: the table's stated invariant is lower-case entries and
        // production reads it with an exact `contains` against callers'
        // lowercased names, so a mixed-case entry must fail here on the
        // exact comparison production performs — not pass under a
        // normalization.
        let mut core_names: Vec<String> = relate_core::list_returning_names()
            .iter()
            .map(|name| name.to_string())
            .collect();
        core_names.sort_unstable();
        core_names.dedup();
        assert_eq!(
            registry_list_names, core_names,
            "this registry's non-aggregating LIST rows (left) and \
             relate-core's list_returns table (right) disagree"
        );
    }

    /// The temporal half of the same contract (REL8-2761): relate-core's
    /// temporal-returning classification — the type-discipline fact the
    /// front's boolean-position policy and `IN` list rule read — answers
    /// exactly this registry's non-aggregating temporal-returning rows,
    /// kind for kind, and its value-accessing table invents no name the
    /// registry does not carry. The core classification therefore cannot
    /// drift from the catalogue, and a new temporal-returning builtin is
    /// one edit plus a decision.
    #[test]
    fn the_core_temporal_returning_classification_matches_the_registry() {
        // Registry → core: every non-aggregating row's declared return
        // type is exactly what the core classification answers — a
        // temporal row classifies with its kind, every other row answers
        // `None`. Constructor and clock spellings pass through here with
        // the rest: their classification reads their own canonical
        // vocabularies, and this direction pins those rows to the
        // catalogue too.
        for meta in all_function_metas().filter(|meta| !meta.is_aggregating()) {
            assert_eq!(
                relate_core::temporal::builtin_temporal_kind(meta.name),
                meta.temporal_return_kind(),
                "{} declares return type `{}`; relate-core's \
                 temporal-returning classification disagrees",
                meta.name,
                meta.return_type
            );
        }
        // Core → registry: the value-accessing table invents no name —
        // every row is a catalogued, non-aggregating, temporal-returning
        // name declaring that very kind.
        for (name, kind) in relate_core::temporal::temporal_returning_rows() {
            let metas: Vec<&FunctionMeta> = function_metas(name).collect();
            assert!(!metas.is_empty(), "{name} has no catalog row");
            assert!(
                metas.iter().all(
                    |meta| !meta.is_aggregating() && meta.temporal_return_kind() == Some(*kind)
                ),
                "{name} is not catalogued as a non-aggregating {kind:?}-returning builtin"
            );
        }
    }

    /// The drift guard for relate-core's statically-typed input table
    /// (the front's compile-time argument rule reads it): every row names
    /// a function this registry lists, and the row's judged-argument-count
    /// bounds cover every count the catalog's own signature rows declare —
    /// so the table never judges a count the catalog rejects and never
    /// misses a catalogued arity (the direction is one-way on purpose:
    /// which of the catalogued rows join the live-verified table is a
    /// decision, never a derivation — `reverse`, declared `STRING |
    /// LIST<ANY>`, and `timestamp`'s `INTEGER` return stay out on live
    /// evidence). Read AS-IS, like the list table above: production
    /// compares the entries to callers' lowercased names exactly.
    #[test]
    fn the_core_static_input_rows_match_the_registry_arities() {
        for signature in relate_core::static_input_signatures() {
            let name = signature.name;
            assert_eq!(*name, name.to_ascii_lowercase(), "{name}");
            let metas: Vec<&FunctionMeta> = function_metas(name).collect();
            assert!(!metas.is_empty(), "{name} has no catalog row");
            for meta in &metas {
                let count = meta.args.len();
                assert!(
                    signature.judges_count(count),
                    "{}'s catalog signature declares {} arguments; the core table judges {}..={}",
                    meta.name,
                    count,
                    signature.min_args,
                    signature.max_args
                );
            }
        }
    }
}
