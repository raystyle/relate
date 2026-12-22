//! `Aggregating` function rows: the aggregate catalogue, including the
//! snake_case aliases and the GQL `stddev_*` spellings — each alias row
//! derived from the row it aliases, so the two cannot drift.

use super::{FunctionCategory, FunctionMeta};
use crate::catalog_meta::{DeprecatedBy, ProcArgMeta};

const COLLECT: FunctionMeta = FunctionMeta::described(
    "collect",
    FunctionCategory::Aggregating,
    "Returns a list containing the values returned by an expression.",
    &[ProcArgMeta::described(
        "input",
        "A value aggregated into a list.",
        "ANY",
    )],
    "LIST<ANY>",
);

const PERCENTILE_CONT: FunctionMeta = FunctionMeta::described(
    "percentileCont",
    FunctionCategory::Aggregating,
    "Returns the percentile of a value over a group using linear interpolation.",
    &[
        ProcArgMeta::described("input", "A value to be aggregated.", "FLOAT"),
        ProcArgMeta::described("percentile", "A percentile between 0.0 and 1.0.", "FLOAT"),
    ],
    "FLOAT",
);

const PERCENTILE_DISC: FunctionMeta = FunctionMeta::described(
    "percentileDisc",
    FunctionCategory::Aggregating,
    "Returns the nearest `INTEGER` or `FLOAT` value to the given percentile over a group using a rounding method.",
    &[
        ProcArgMeta::described("input", "A value to be aggregated.", "INTEGER | FLOAT"),
        ProcArgMeta::described("percentile", "A percentile between 0.0 and 1.0.", "FLOAT"),
    ],
    "INTEGER | FLOAT",
);

const ST_DEV: FunctionMeta = FunctionMeta::described(
    "stDev",
    FunctionCategory::Aggregating,
    "Returns the standard deviation for the given value over a group for a sample of a population.",
    &[ProcArgMeta::described(
        "input",
        "The value to calculate the standard deviation of.",
        "FLOAT",
    )],
    "FLOAT",
);

const ST_DEV_P: FunctionMeta = FunctionMeta::described(
    "stDevP",
    FunctionCategory::Aggregating,
    "Returns the standard deviation for the given value over a group for an entire population.",
    &[ProcArgMeta::described(
        "input",
        "The value to calculate the population standard deviation of.",
        "FLOAT",
    )],
    "FLOAT",
);

/// The graduated GQL sample-deviation row, bound to the display spelling
/// the misspelled spelling's deprecation remedy names — one const, so
/// the replacement and the row it points at are spelled together.
const STDDEV_SAMP: FunctionMeta = ST_DEV.renamed("stddev_samp");
const STDDEV_SAMP_REPLACEMENT: &str = "stdDev_samp";

/// [`STDDEV_SAMP`]'s population-deviation twin.
const STDDEV_POP: FunctionMeta = ST_DEV_P.renamed("stddev_pop");
const STDDEV_POP_REPLACEMENT: &str = "stdDev_pop";

pub(super) const ENTRIES: &[FunctionMeta] = &[
    FunctionMeta::described(
        "avg",
        FunctionCategory::Aggregating,
        "Returns the average of a set of `INTEGER`, `FLOAT` or `DURATION` values.",
        &[ProcArgMeta::described(
            "input",
            "A value aggregated to form an average.",
            "INTEGER | FLOAT | DURATION",
        )],
        "INTEGER | FLOAT | DURATION",
    ),
    COLLECT,
    COLLECT.renamed("collect_list"),
    FunctionMeta::described(
        "count",
        FunctionCategory::Aggregating,
        "Returns the number of values or rows.",
        &[ProcArgMeta::described(
            "input",
            "A value to be aggregated.",
            "ANY",
        )],
        "INTEGER",
    ),
    FunctionMeta::described(
        "max",
        FunctionCategory::Aggregating,
        "Returns the maximum value in a set of values.",
        &[ProcArgMeta::described(
            "input",
            "A value to be aggregated.",
            "ANY",
        )],
        "ANY",
    ),
    FunctionMeta::described(
        "min",
        FunctionCategory::Aggregating,
        "Returns the minimum value in a set of values.",
        &[ProcArgMeta::described(
            "input",
            "A value to be aggregated.",
            "ANY",
        )],
        "ANY",
    ),
    PERCENTILE_CONT,
    PERCENTILE_CONT.renamed("percentile_cont"),
    PERCENTILE_DISC,
    PERCENTILE_DISC.renamed("percentile_disc"),
    ST_DEV,
    // The misspelled legacy pair, deprecated onto the GQL standard
    // spellings (their replacements, spelled as the remedy's display
    // casing): still callable, still lowering and executing as
    // `stDev`/`stDevP`, each call raising one 01N01 deprecation
    // notification. The lookup test pins each replacement to the
    // graduated row it names, so the pair cannot drift.
    ST_DEV
        .renamed("stdev_samp")
        .deprecated(DeprecatedBy::identifier(STDDEV_SAMP_REPLACEMENT)),
    STDDEV_SAMP,
    ST_DEV_P,
    ST_DEV_P
        .renamed("stdev_pop")
        .deprecated(DeprecatedBy::identifier(STDDEV_POP_REPLACEMENT)),
    STDDEV_POP,
    FunctionMeta::described(
        "sum",
        FunctionCategory::Aggregating,
        "Returns the sum of a set of `INTEGER`, `FLOAT` or `DURATION` values",
        &[ProcArgMeta::described(
            "input",
            "A value to be aggregated.",
            "INTEGER | FLOAT | DURATION",
        )],
        "INTEGER | FLOAT | DURATION",
    ),
];
