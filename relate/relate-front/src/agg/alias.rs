//! The one function-alias table (`FUNCTION_ALIASES`) and its lookups: the
//! alternate lowercase spellings that resolve to canonical names, split out
//! of the aggregation helpers so the table has its own module.

use relate_ir::AGGREGATES;
use relate_names::FunctionName;

/// One accepted alternate lowercase spelling, the canonical lowercase name
/// it resolves to, and the spelling the lowering emits into IR: for an
/// aggregate the catalogue display spelling (`percentileCont`, `stDev`, …),
/// for a scalar the canonical name itself. Unaliased result columns keep
/// the authored source text from the parser rather than this IR name.
#[derive(Clone, Copy, Debug)]
pub struct FunctionAlias {
    pub spelling: &'static str,
    pub canonical: &'static str,
    pub display: &'static str,
}

impl FunctionAlias {
    /// Whether the row's canonical target is an aggregate: the one
    /// aggregate-class test, the filter behind [`aggregate_aliases`] and
    /// [`canonical_agg_name`]'s aggregate arm both derive from it.
    fn is_aggregate(&self) -> bool {
        AGGREGATES.contains(&self.canonical)
    }
}

const fn aggregate(
    spelling: &'static str,
    canonical: &'static str,
    display: &'static str,
) -> FunctionAlias {
    FunctionAlias {
        spelling,
        canonical,
        display,
    }
}

const fn scalar(spelling: &'static str, canonical: &'static str) -> FunctionAlias {
    FunctionAlias {
        spelling,
        canonical,
        display: canonical,
    }
}

/// The one function-alias table: CIP-128's snake_case aggregate spellings
/// and CIP-245's snake_case GQL/SQL scalar spellings, scalar rows target names outside `AGGREGATES`.
/// (`toString` rendering is not a spelling policy: the executor's value
/// layer renders temporals at full precision by runtime type, ADR-0448.)
pub(super) const FUNCTION_ALIASES: &[FunctionAlias] = &[
    aggregate("collect_list", "collect", "collect"),
    aggregate("stdev_samp", "stdev", "stDev"),
    aggregate("stddev_samp", "stdev", "stDev"),
    aggregate("stdev_pop", "stdevp", "stDevP"),
    aggregate("stddev_pop", "stdevp", "stDevP"),
    aggregate("percentile_cont", "percentilecont", "percentileCont"),
    aggregate("percentile_disc", "percentiledisc", "percentileDisc"),
    scalar("path_length", "length"),
    scalar("duration_between", "duration.between"),
    scalar("local_time", "localtime"),
    scalar("local_datetime", "localdatetime"),
    scalar("zoned_time", "time"),
    scalar("zoned_datetime", "datetime"),
];

/// The alias row for a call spelling (any casing): the one lookup every
/// alias-resolving helper below shares, matching through
/// [`FunctionName::folded_bytes`] — the single case-folding policy
/// equality, hashing and registry lookup already share — against the
/// table's already-lowercase spellings, so no caller folds first.
fn alias_row(name: &str) -> Option<&'static FunctionAlias> {
    FUNCTION_ALIASES
        .iter()
        .find(|a| a.spelling.bytes().eq(FunctionName::folded_bytes(name)))
}

/// The aggregate rows of the alias table: those whose canonical name is a
/// member of the canonical `AGGREGATES` set (the one source of truth).
pub fn aggregate_aliases() -> impl Iterator<Item = &'static FunctionAlias> {
    FUNCTION_ALIASES.iter().filter(|a| a.is_aggregate())
}

/// The canonical lowercase aggregate name for an accepted alias spelling
/// (any casing — the row match folds), or the input unchanged when it
/// is not an aggregate alias.
pub fn canonical_agg_name(name: &str) -> &str {
    alias_row(name)
        .filter(|a| a.is_aggregate())
        .map_or(name, |a| a.canonical)
}

/// The canonical lowercase function name for any accepted alias spelling
/// (any casing — the row match folds), or the input unchanged when it
/// is not an alias.
pub(crate) fn canonical_function_name(name: &str) -> &str {
    alias_row(name).map_or(name, |a| a.canonical)
}

/// The IR name an alias spelling (any casing — the row match folds)
/// lowers to, `None` when `name` is not an alias.
pub(crate) fn lowered_alias_name(name: &str) -> Option<&'static str> {
    alias_row(name).map(|a| a.display)
}

/// The IR name an authored call name lowers to — the alias row's display
/// spelling — `None` when `name` is not an alias: the one lookup the
/// lowering's rewrite (`lower_function_name`) and the lowering boundary's
/// authored-spelling collector both call, so the two admit exactly one
/// spelling set through one table entry point. The row match folds the
/// authored casing itself.
pub(crate) fn lowered_alias_name_of(name: &FunctionName) -> Option<&'static str> {
    name.with_str(lowered_alias_name)
}
