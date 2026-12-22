//! The builtin registry: the name-to-implementation table (the const rows
//! plus the generated clock-access rows), the per-row argument contract,
//! the determinism classification, and the expression-shape recognition
//! shared by the compiler and scalar evaluator. The parent module's
//! `function()` is the dispatch that reads this table.

use relate_core::temporal::{clock_spelling_rows, BetweenUnit, ClockKind};
use relate_core::{
    ArityContract, CHAR_LENGTH_ARITY, FORMAT_ARITY, KEYS_ARITY, NULLIF_ARITY, STRING_INDEXOF_ARITY,
    STRING_JOIN_ARITY, STRING_REGEXREPLACE_ARITY, VECTOR_ARITY,
};
use relate_ir::Expr;

use super::implementation::{Applied, Builtin, BuiltinImplementation, Form};
use super::{
    bar, convert, entity, list, load_csv, math, property, scalar, spatial, string, temporal, vector,
};
use crate::eval::case_fold::CaseFold;

/// Whether `name` is registered as one of the case-folding builtins
/// (`lower`/`toLower` or `upper`/`toUpper`), looked up via [`lookup_builtin`].
fn case_fold_for(name: &str) -> Option<CaseFold> {
    match lookup_builtin(name)?.implementation {
        BuiltinImplementation::Applied(Applied::CaseFold(fold)) => Some(fold),
        _ => None,
    }
}

/// If `expr` is a 1-arg non-distinct `toLower`/`lower`/`toUpper`/`upper`
/// call (consulted via the one builtin registry), return `(fold, inner_arg)`.
pub(crate) fn unwrap_case_fold_expr(expr: &Expr) -> Option<(CaseFold, &Expr)> {
    let (name, arg) = crate::eval::unary_plain_call(expr)?;
    let fold = name.with_str(case_fold_for)?;
    Some((fold, arg))
}

/// Whether a builtin samples the clock or entropy on each call, so two
/// evaluations in one statement can return different values. This is the
/// one classification site: the statement-entropy half is core's one
/// answer ([`relate_core::is_statement_volatile`] — `rand`,
/// `randomUUID`, `uuid`, `timestamp`; the rows below carry no flag for
/// them),
/// and the row half reads the same rows the dispatch does,
/// case-insensitively, and callers must not re-derive either list. The
/// clock and truncate shapes sample the clock whatever their argument
/// is (the one-argument truncate truncates the current value), so their
/// determinism is derived from the shape — a conservative superset of
/// core's realtime-only clock split; the callers treat a false positive
/// as "no fast path", never as an error.
pub(crate) fn is_nondeterministic(name: &str) -> bool {
    relate_core::is_statement_volatile(name)
        || lookup_builtin(name)
            .is_some_and(|row| row.nondeterministic || row.implementation.samples_clock())
}

/// Whether `expr` itself (not its children) makes an expression unsafe to
/// evaluate once and reuse across rows: a nondeterministic call, or a
/// scope-bearing form whose interior reads its own scope. The one node
/// predicate behind every "row-stable expression" walk — callers apply it
/// with `Expr::any` or a walk's per-expression visitor.
pub(crate) fn is_row_unstable_node(expr: &Expr) -> bool {
    matches!(expr, Expr::Function { name, .. } if name.with_str(is_nondeterministic))
        || expr.is_scope_bearing()
}

/// One builtin row: implementation plus its per-call determinism
/// classification (LABS-198: the shared `CALL { }` fast path refuses any
/// body calling a nondeterministic builtin, since it would sample once
/// instead of per outer row) and its least argument count (LABS-667: a
/// call below it is an arity error, not a null). Both flags live on the
/// row so a new builtin forces each decision where the implementation is
/// registered.
#[derive(Clone, Copy)]
pub(super) struct BuiltinRow {
    pub(super) name: &'static str,
    pub(super) implementation: BuiltinImplementation,
    pub(super) nondeterministic: bool,
    pub(super) arity: Arity,
    /// Whether the call reads a bound entity's live state — its
    /// properties, labels or endpoints — rather than only its arguments'
    /// values: the eager clause boundary's entity-read fact (ADR-0859,
    /// [`reads_entity_state`]).
    pub(super) reads_entity: bool,
}

/// A builtin's argument contract (LABS-667) as data — the least and
/// (optionally) the greatest argument count a call may supply, and the
/// requirement text a call outside the range violates. Every constant is
/// verified against live Neo4j 2026.09 (CYPHER 25); registration names one
/// of them, so the decision is made where the implementation lives and the
/// catalogue (LABS-758) adds constants, not match arms.
#[derive(PartialEq, Clone, Copy, Debug)]
pub(super) struct Arity {
    pub(super) min: usize,
    pub(super) max: Option<usize>,
    pub(super) requirement: &'static str,
    /// The names verified against live Neo4j for this contract — the spec
    /// the lockstep test pins the registered rows to; empty for the floor,
    /// whose every-row behavior the per-row test checks instead.
    pub(super) verified: &'static [&'static str],
}

/// No argument at all (e, pi, rand, randomUuid, timestamp).
pub(super) const ARITY_EXACT_ZERO: Arity = Arity {
    min: 0,
    max: Some(0),
    requirement: "requires no arguments",

    verified: &["e", "pi", "rand", "randomuuid", "timestamp"],
};
/// No argument at all, for the `LOAD CSV` position functions
/// (`linenumber`, `file`). Its own constant, not [`ARITY_EXACT_ZERO`]'s
/// verified set: these two are specified by the Cypher manual's `LOAD CSV`
/// functions page ("no arguments", `null` outside a `LOAD CSV`), not
/// probed against a live server.
pub(super) const ARITY_EXACT_ZERO_LOAD_CSV: Arity = Arity {
    min: 0,
    max: Some(0),
    requirement: "requires no arguments",
    verified: &["file", "linenumber"],
};
/// The temporal constructors and their GQL aliases: the clock read, the
/// single-argument form, or (value, pattern) — the two-argument form
/// verified live (\`time(null, null)\` returns a value; three is 42I13; a
/// non-map second argument is a TYPE error, the implementation's business).
pub(super) const ARITY_AT_MOST_TWO_TEMPORAL: Arity = Arity {
    min: 0,
    max: Some(2),
    requirement: "requires at most two arguments",

    verified: &[
        "date",
        "datetime",
        "local_date_time",
        "local_datetime",
        "local_time",
        "localdatetime",
        "localtime",
        "time",
        "zoned_date_time",
        "zoned_datetime",
        "zoned_time",
    ],
};
/// The clock-access spellings: the optional timezone argument, one at most
/// (verified live: `date.realtime()` and `date.realtime(tz)` are the two
/// accepted shapes, `date.realtime(42)` is 42I51/42001 and two arguments is
/// 42I13/42001). Its rows are generated from the clock spelling registry, so
/// the lockstep test pins them to that registry instead of a `verified`
/// list — the one arity whose spec is derived rather than hand-verified.
pub(super) const ARITY_AT_MOST_ONE: Arity = Arity {
    min: 0,
    max: Some(1),
    requirement: "requires at most one argument",

    verified: &[],
};
/// The `<kind>.truncate` spellings: a unit, an optional value, and an
/// optional fields map — four arguments are refused (verified live).
pub(super) const ARITY_ONE_TO_THREE: Arity = Arity {
    min: 1,
    max: Some(3),
    requirement: "requires one to three arguments",

    verified: &[
        "date.truncate",
        "datetime.truncate",
        "localdatetime.truncate",
        "localtime.truncate",
        "time.truncate",
    ],
};
/// `range`: the start and end, with an optional step — one argument and four
/// are both refused (verified live: `range(1)` is "Insufficient parameters"
/// and `range(1, 2, 3, 4)` "Too many parameters", both SyntaxError).
pub(super) const ARITY_TWO_TO_THREE: Arity = Arity {
    min: 2,
    max: Some(3),
    requirement: "requires two to three arguments",

    verified: &["range"],
};
/// `uuid`: no argument, the STRING/UUID echo, or CIP-246's two-integer
/// construction — three refused (verified live).
pub(super) const ARITY_AT_MOST_TWO: Arity = Arity {
    min: 0,
    max: Some(2),
    requirement: "requires at most two arguments",

    verified: &["uuid"],
};
/// `duration.between` and the three `duration.in*` siblings: exactly two
/// temporal bounds (verified live: `duration.between(x)` and
/// `duration.between(x, y, z)` are both 42I13, named with the called
/// spelling).
pub(super) const ARITY_EXACTLY_TWO: Arity = Arity {
    min: 2,
    max: Some(2),
    requirement: "requires exactly two arguments",

    verified: &[
        "duration.between",
        "duration.indays",
        "duration.inmonths",
        "duration.inseconds",
        "point.distance",
    ],
};
/// isnan, elementId, db.nameFromElementId, and the `toString` family: both
/// sides refused. `toString`/`toStringOrNull` are here rather than in the
/// floor because their implementations used to re-check the count after
/// argument evaluation — an arity failure must be reported before any
/// argument's own error.
pub(super) const ARITY_EXACTLY_ONE: Arity = Arity {
    min: 1,
    max: Some(1),
    requirement: "requires exactly one argument",

    verified: &[
        "db.namefromelementid",
        "elementid",
        "isnan",
        "tostring",
        "tostringornull",
    ],
};
/// `split`: the source string and the delimiter, both required (verified
/// live: `split('a,b', ',')`; one argument or three is 42I13).
pub(super) const ARITY_EXACTLY_TWO_STRINGS: Arity = Arity {
    min: 2,
    max: Some(2),
    requirement: "requires exactly two arguments",

    verified: &["split"],
};
/// `bar`: value, min, max and width, all four required. Engine-only (not in
/// the Cypher-25 corpus, so there is no live-Neo4j spec): `verified` stays
/// empty and the lockstep test pins the one registered name instead.
pub(super) const ARITY_EXACTLY_FOUR_ENGINE_ONLY: Arity = Arity {
    min: 4,
    max: Some(4),
    requirement: "requires exactly four arguments",

    verified: &[],
};
/// `string.interp`: the lowered interpolated string literal, whose parts
/// may be empty (`s''` is the empty string). Engine-internal (users write the
/// literal, never the call), so `verified` stays empty and the lockstep test
/// pins the one registered name instead.
pub(super) const ARITY_ANY_LOWERED_INTERP: Arity = Arity {
    min: 0,
    max: None,
    requirement: "accepts any number of arguments",

    verified: &[],
};
/// `property_exists` (CIP-247) and `vector_norm` (CIP-214): exactly two
/// arguments, the second of which is the literal the form lowers itself
/// (the property-name identifier, the distance metric).
pub(super) const ARITY_EXACTLY_TWO_FORMS: Arity = Arity {
    min: 2,
    max: Some(2),
    requirement: "requires two arguments",

    verified: &["property_exists", "vector_norm"],
};
/// `vector_distance` (CIP-214): the two vectors plus the distance-metric
/// literal the form lowers itself.
pub(super) const ARITY_EXACTLY_THREE_FORMS: Arity = Arity {
    min: 3,
    max: Some(3),
    requirement: "requires three arguments",

    verified: &["vector_distance"],
};
/// Everything else's floor; the upper bounds are the LABS-758 catalogue.
pub(super) const ARITY_AT_LEAST_ONE: Arity = Arity {
    min: 1,
    max: None,
    requirement: "requires at least one argument",

    verified: &[],
};

impl Arity {
    /// The requirement a call with `got` arguments violates, or `None` when
    /// the count is within the contract — derived from the bounds, so the
    /// constants are the whole policy.
    pub(super) fn violation(&self, got: usize) -> Option<&'static str> {
        if got < self.min || self.max.is_some_and(|max| got > max) {
            Some(self.requirement)
        } else {
            None
        }
    }
}

/// A row whose argument count `relate_core`'s [`ArityContract`] owns: the
/// front end, the planner and this pre-evaluation gate read one count, and
/// this row only states the layer's 42I13 wording. The contract's own
/// `verified` names live on [`Arity`].
const fn shared_arity(
    contract: ArityContract,
    requirement: &'static str,
    verified: &'static [&'static str],
) -> Arity {
    Arity {
        min: contract.min(),
        max: Some(contract.max()),
        requirement,
        verified,
    }
}

/// `nullif()`: exactly two, from the shared contract.
const ARITY_NULLIF: Arity =
    shared_arity(NULLIF_ARITY, "requires exactly two arguments", &["nullif"]);

/// `format()`: one or two, from the shared contract.
const ARITY_FORMAT: Arity =
    shared_arity(FORMAT_ARITY, "requires one or two arguments", &["format"]);

/// `vector()`: two or three (the coordinate kind is optional, ADR-0822),
/// from the shared contract.
const ARITY_VECTOR: Arity =
    shared_arity(VECTOR_ARITY, "requires two or three arguments", &["vector"]);

/// `char_length()`/`character_length()`: exactly one, from the shared contract.
const ARITY_CHAR_LENGTH: Arity = shared_arity(
    CHAR_LENGTH_ARITY,
    "requires one argument",
    &["char_length", "character_length"],
);

/// `keys()`: exactly one, from the shared contract (the compile-time
/// layer owns the direction-split sentences; this row only states the
/// count and the layer's 42I13 wording).
const ARITY_KEYS: Arity = shared_arity(KEYS_ARITY, "requires exactly one argument", &["keys"]);

/// `string.indexOf()`: exactly two, from the shared contract.
const ARITY_STRING_INDEXOF: Arity = shared_arity(
    STRING_INDEXOF_ARITY,
    "requires exactly two arguments",
    &["string.indexof"],
);

/// `string.join()`: exactly two, from the shared contract.
const ARITY_STRING_JOIN: Arity = shared_arity(
    STRING_JOIN_ARITY,
    "requires exactly two arguments",
    &["string.join"],
);

/// `string.regexReplace()`: exactly three, from the shared contract.
const ARITY_STRING_REGEXREPLACE: Arity = shared_arity(
    STRING_REGEXREPLACE_ARITY,
    "requires exactly three arguments",
    &["string.regexreplace"],
);

/// The one spelling of the row-driven arity rejection (LABS-667): it names
/// the function, the requirement, and the count — the Neo4j 42I13 shape.
pub(super) fn arity_rejection(name: &str, requirement: &str, got: usize) -> String {
    format!("InvalidNumberOfArguments: {name}() {requirement}, got {got}")
}

/// Row constructor keeping the table a flat name/implementation/flag
/// listing.
/// The row constructor: every registration states its argument contract
/// (LABS-667) — no defaulting, so a builtin cannot reach the table without
/// the arity decision being made where its implementation is registered.
const fn row(
    name: &'static str,
    implementation: Builtin,
    nondeterministic: bool,
    arity: Arity,
) -> BuiltinRow {
    BuiltinRow {
        name,
        implementation: BuiltinImplementation::Applied(Applied::Plain(implementation)),
        nondeterministic,
        arity,
        reads_entity: false,
    }
}

/// Row constructor for a `toLower`/`lower`/`toUpper`/`upper` spelling: the row
/// carries its [`CaseFold`] direction, mirroring [`between_row`].
const fn case_fold_row(name: &'static str, fold: CaseFold) -> BuiltinRow {
    BuiltinRow {
        name,
        implementation: BuiltinImplementation::Applied(Applied::CaseFold(fold)),
        nondeterministic: false,
        arity: ARITY_AT_LEAST_ONE,
        reads_entity: false,
    }
}

/// Row constructor for a `duration.between`/`duration.in*` spelling: the row
/// carries the unit, mirroring [`truncate_row`].
pub(super) const fn between_row(name: &'static str, unit: BetweenUnit) -> BuiltinRow {
    BuiltinRow {
        name,
        implementation: BuiltinImplementation::Applied(Applied::Between(unit)),
        nondeterministic: false,
        arity: ARITY_EXACTLY_TWO,
        reads_entity: false,
    }
}

/// Row constructor for a form whose arguments are syntax rather than
/// values: the implementation receives the unevaluated arguments and
/// lowers its own literal argument (`property_exists`'s property-name
/// identifier, the vector metric forms' distance-metric literal).
pub(super) const fn form_row(name: &'static str, form: Form, arity: Arity) -> BuiltinRow {
    BuiltinRow {
        name,
        implementation: BuiltinImplementation::Form(form),
        nondeterministic: false,
        arity,
        reads_entity: false,
    }
}

/// Row constructor for a form that reads the *row's* state, not its
/// arguments (`linenumber()`, `file()`: the `LOAD CSV` position the row
/// carries). Flagged non-deterministic so no row-stable shortcut hoists the
/// call out of the per-row evaluation — the one classification site
/// (`is_nondeterministic`) then declines every fast path for it.
pub(super) const fn row_state_form_row(name: &'static str, form: Form, arity: Arity) -> BuiltinRow {
    BuiltinRow {
        name,
        implementation: BuiltinImplementation::Form(form),
        nondeterministic: true,
        arity,
        reads_entity: false,
    }
}

/// Row constructor for a builtin that reads a bound entity's live state
/// (`properties()`, `keys()`, `labels()`, `point()` over an entity,
/// `startNode()`/`endNode()`): the eager clause boundary orders it after
/// every pending write to that state (ADR-0859).
pub(super) const fn entity_row(
    name: &'static str,
    implementation: Builtin,
    arity: Arity,
) -> BuiltinRow {
    BuiltinRow {
        reads_entity: true,
        ..row(name, implementation, false, arity)
    }
}

/// [`entity_row`]'s form twin (`property_exists`).
pub(super) const fn entity_form_row(name: &'static str, form: Form, arity: Arity) -> BuiltinRow {
    BuiltinRow {
        reads_entity: true,
        ..form_row(name, form, arity)
    }
}

/// Whether a call to `name` reads a bound entity's live state — the one
/// classification site the eager clause boundary's footprint reads
/// (ADR-0859), case-insensitive like [`is_nondeterministic`].
pub(crate) fn reads_entity_state(name: &str) -> bool {
    lookup_builtin(&name.to_ascii_lowercase()).is_some_and(|row| row.reads_entity)
}

/// Row constructor for a `<kind>.truncate` spelling: the row carries the
/// truncated kind.
pub(super) const fn truncate_row(name: &'static str, kind: ClockKind) -> BuiltinRow {
    BuiltinRow {
        name,
        implementation: BuiltinImplementation::Applied(Applied::Truncate(kind)),
        nondeterministic: false,
        arity: ARITY_ONE_TO_THREE,
        reads_entity: false,
    }
}

/// Name-to-implementation table for scalar builtins, keyed by the lowercased
/// call name. The clock-access spellings are generated beside it
/// ([`builtins`]), never listed here.
pub(super) const BUILTINS: &[BuiltinRow] = &[
    row("abs", math::bi_abs, false, ARITY_AT_LEAST_ONE),
    row("acos", math::bi_acos, false, ARITY_AT_LEAST_ONE),
    row("asin", math::bi_asin, false, ARITY_AT_LEAST_ONE),
    row("atan", math::bi_atan, false, ARITY_AT_LEAST_ONE),
    row("atan2", math::bi_atan2, false, ARITY_AT_LEAST_ONE),
    row("bar", bar::bi_bar, false, ARITY_EXACTLY_FOUR_ENGINE_ONLY),
    row("btrim", string::bi_btrim, false, ARITY_AT_LEAST_ONE),
    row(
        "cardinality",
        list::bi_cardinality,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row("ceil", math::bi_ceil, false, ARITY_AT_LEAST_ONE),
    row("ceiling", math::bi_ceil, false, ARITY_AT_LEAST_ONE),
    row(
        "char_length",
        string::bi_char_length,
        false,
        ARITY_CHAR_LENGTH,
    ),
    row(
        "character_length",
        string::bi_char_length,
        false,
        ARITY_CHAR_LENGTH,
    ),
    BuiltinRow {
        name: "coalesce",
        implementation: BuiltinImplementation::FirstNonNull,
        nondeterministic: false,
        arity: ARITY_AT_LEAST_ONE,
        reads_entity: false,
    },
    row(
        "coll.distinct",
        list::bi_coll_distinct,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row(
        "coll.flatten",
        list::bi_coll_flatten,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row(
        "coll.hasallof",
        list::bi_coll_has_all_of,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row(
        "coll.hasanyof",
        list::bi_coll_has_any_of,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row(
        "coll.hasnoneof",
        list::bi_coll_has_none_of,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row(
        "coll.indexof",
        list::bi_coll_indexof,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row(
        "coll.insert",
        list::bi_coll_insert,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row("coll.max", list::bi_coll_max, false, ARITY_AT_LEAST_ONE),
    row("coll.min", list::bi_coll_min, false, ARITY_AT_LEAST_ONE),
    row(
        "coll.remove",
        list::bi_coll_remove,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row("coll.sort", list::bi_coll_sort, false, ARITY_AT_LEAST_ONE),
    row("coll.zip", list::bi_coll_zip, false, ARITY_AT_LEAST_ONE),
    row("cos", math::bi_cos, false, ARITY_AT_LEAST_ONE),
    row("cosh", math::bi_cosh, false, ARITY_AT_LEAST_ONE),
    row("cot", math::bi_cot, false, ARITY_AT_LEAST_ONE),
    row("coth", math::bi_coth, false, ARITY_AT_LEAST_ONE),
    row("date", temporal::bi_date, true, ARITY_AT_MOST_TWO_TEMPORAL),
    truncate_row("date.truncate", ClockKind::Date),
    row(
        "datetime",
        temporal::bi_date,
        true,
        ARITY_AT_MOST_TWO_TEMPORAL,
    ),
    row(
        "datetime.fromepoch",
        temporal::bi_datetime_fromepoch,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row(
        "datetime.fromepochmillis",
        temporal::bi_datetime_fromepochmillis,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    truncate_row("datetime.truncate", ClockKind::DateTime),
    row(
        "db.namefromelementid",
        entity::bi_db_namefromelementid,
        false,
        ARITY_EXACTLY_ONE,
    ),
    row("degrees", math::bi_degrees, false, ARITY_AT_LEAST_ONE),
    row("duration", temporal::bi_date, false, ARITY_AT_LEAST_ONE),
    between_row("duration.between", BetweenUnit::Full),
    between_row("duration.indays", BetweenUnit::Days),
    between_row("duration.inmonths", BetweenUnit::Months),
    between_row("duration.inseconds", BetweenUnit::Seconds),
    row("e", math::bi_e, false, ARITY_EXACT_ZERO),
    row("elementid", entity::bi_elementid, false, ARITY_EXACTLY_ONE),
    entity_row("endnode", entity::bi_endnode, ARITY_AT_LEAST_ONE),
    row("exists", scalar::bi_exists, false, ARITY_AT_LEAST_ONE),
    row("exp", math::bi_exp, false, ARITY_AT_LEAST_ONE),
    row_state_form_row("file", load_csv::file_form, ARITY_EXACT_ZERO_LOAD_CSV),
    row("floor", math::bi_floor, false, ARITY_AT_LEAST_ONE),
    row("format", temporal::bi_format, false, ARITY_FORMAT),
    row("haversin", math::bi_haversin, false, ARITY_AT_LEAST_ONE),
    row("head", list::bi_head, false, ARITY_AT_LEAST_ONE),
    row("id", entity::bi_id, false, ARITY_AT_LEAST_ONE),
    row("isempty", list::bi_isempty, false, ARITY_AT_LEAST_ONE),
    row("isnan", math::bi_isnan, false, ARITY_EXACTLY_ONE),
    entity_row("keys", entity::bi_keys, ARITY_KEYS),
    entity_row("labels", entity::bi_labels, ARITY_AT_LEAST_ONE),
    row("last", list::bi_last, false, ARITY_AT_LEAST_ONE),
    row("left", string::bi_left, false, ARITY_AT_LEAST_ONE),
    form_row("length", list::length_form, ARITY_AT_LEAST_ONE),
    row_state_form_row(
        "linenumber",
        load_csv::linenumber_form,
        ARITY_EXACT_ZERO_LOAD_CSV,
    ),
    row("ln", math::bi_ln, false, ARITY_AT_LEAST_ONE),
    row(
        "local_date_time",
        temporal::bi_date,
        true,
        ARITY_AT_MOST_TWO_TEMPORAL,
    ),
    row(
        "local_datetime",
        temporal::bi_date,
        true,
        ARITY_AT_MOST_TWO_TEMPORAL,
    ),
    row(
        "local_time",
        temporal::bi_date,
        true,
        ARITY_AT_MOST_TWO_TEMPORAL,
    ),
    row(
        "localdatetime",
        temporal::bi_date,
        true,
        ARITY_AT_MOST_TWO_TEMPORAL,
    ),
    truncate_row("localdatetime.truncate", ClockKind::LocalDateTime),
    row(
        "localtime",
        temporal::bi_date,
        true,
        ARITY_AT_MOST_TWO_TEMPORAL,
    ),
    truncate_row("localtime.truncate", ClockKind::LocalTime),
    row("log", math::bi_ln, false, ARITY_AT_LEAST_ONE),
    row("log10", math::bi_log10, false, ARITY_AT_LEAST_ONE),
    case_fold_row("lower", CaseFold::Lower),
    row("ltrim", string::bi_ltrim, false, ARITY_AT_LEAST_ONE),
    row("nodes", entity::bi_nodes, false, ARITY_AT_LEAST_ONE),
    row("normalize", string::bi_normalize, false, ARITY_AT_LEAST_ONE),
    row("nullif", scalar::bi_nullif, false, ARITY_NULLIF),
    row(
        "octet_length",
        string::bi_octet_length,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row("pi", math::bi_pi, false, ARITY_EXACT_ZERO),
    entity_row("point", spatial::bi_point, ARITY_AT_LEAST_ONE),
    row(
        "point.distance",
        spatial::bi_distance,
        false,
        ARITY_EXACTLY_TWO,
    ),
    row(
        "point.withinbbox",
        spatial::bi_point_withinbbox,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    entity_row("properties", entity::bi_properties, ARITY_AT_LEAST_ONE),
    entity_form_row(
        "property_exists",
        property::property_exists,
        ARITY_EXACTLY_TWO_FORMS,
    ),
    row("radians", math::bi_radians, false, ARITY_AT_LEAST_ONE),
    // No entropy flag: the statement-entropy trio (rand, randomUUID,
    // timestamp) is core's one answer (`is_statement_volatile`), which
    // `is_nondeterministic` consults beside the row flags.
    row("rand", math::bi_rand, false, ARITY_EXACT_ZERO),
    row("randomuuid", entity::bi_randomuuid, false, ARITY_EXACT_ZERO),
    row("range", list::bi_range, false, ARITY_TWO_TO_THREE),
    row(
        "relationships",
        entity::bi_relationships,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row("replace", string::bi_replace, false, ARITY_AT_LEAST_ONE),
    row("reverse", list::bi_reverse, false, ARITY_AT_LEAST_ONE),
    row("right", string::bi_right, false, ARITY_AT_LEAST_ONE),
    row("round", math::bi_round, false, ARITY_AT_LEAST_ONE),
    row("rtrim", string::bi_rtrim, false, ARITY_AT_LEAST_ONE),
    row("sign", math::bi_sign, false, ARITY_AT_LEAST_ONE),
    row("sin", math::bi_sin, false, ARITY_AT_LEAST_ONE),
    row("sinh", math::bi_sinh, false, ARITY_AT_LEAST_ONE),
    row("size", list::bi_size, false, ARITY_AT_LEAST_ONE),
    row("split", string::bi_split, false, ARITY_EXACTLY_TWO_STRINGS),
    row("sqrt", math::bi_sqrt, false, ARITY_AT_LEAST_ONE),
    entity_row("startnode", entity::bi_startnode, ARITY_AT_LEAST_ONE),
    row(
        "string.indexof",
        string::bi_string_indexof,
        false,
        ARITY_STRING_INDEXOF,
    ),
    row(
        "string.interp",
        string::bi_string_interp,
        false,
        ARITY_ANY_LOWERED_INTERP,
    ),
    row(
        "string.join",
        string::bi_string_join,
        false,
        ARITY_STRING_JOIN,
    ),
    row(
        "string.regexreplace",
        string::bi_string_regexreplace,
        false,
        ARITY_STRING_REGEXREPLACE,
    ),
    row("substring", string::bi_substring, false, ARITY_AT_LEAST_ONE),
    row("tail", list::bi_tail, false, ARITY_AT_LEAST_ONE),
    row("tan", math::bi_tan, false, ARITY_AT_LEAST_ONE),
    row("tanh", math::bi_tanh, false, ARITY_AT_LEAST_ONE),
    row("time", temporal::bi_date, true, ARITY_AT_MOST_TWO_TEMPORAL),
    truncate_row("time.truncate", ClockKind::Time),
    row("timestamp", temporal::bi_timestamp, false, ARITY_EXACT_ZERO),
    row("tobool", convert::bi_tobool, false, ARITY_AT_LEAST_ONE),
    row("toboolean", convert::bi_tobool, false, ARITY_AT_LEAST_ONE),
    // ADR-0497's `toBooleanList` add: the corpus's element-wise list
    // conversion, dispatched through the shared list-conversion body.
    row(
        "tobooleanlist",
        convert::bi_tobooleanlist,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row(
        "tobooleanornull",
        convert::bi_tobooleanornull,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row("tofloat", convert::bi_tofloat, false, ARITY_AT_LEAST_ONE),
    row(
        "tofloatlist",
        convert::bi_tofloatlist,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row(
        "tofloatornull",
        convert::bi_tofloatornull,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row("toint", convert::bi_toint, false, ARITY_AT_LEAST_ONE),
    row("tointeger", convert::bi_toint, false, ARITY_AT_LEAST_ONE),
    row(
        "tointegerlist",
        convert::bi_tointegerlist,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row(
        "tointegerornull",
        convert::bi_tointegerornull,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    case_fold_row("tolower", CaseFold::Lower),
    row("tostring", convert::bi_tostring, false, ARITY_EXACTLY_ONE),
    row(
        "tostringlist",
        convert::bi_tostringlist,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row(
        "tostringornull",
        convert::bi_tostringornull,
        false,
        ARITY_EXACTLY_ONE,
    ),
    case_fold_row("toupper", CaseFold::Upper),
    row("trim", string::bi_trim, false, ARITY_AT_LEAST_ONE),
    row(
        "trim_leading",
        string::bi_trim_leading,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row("trim_spec", string::bi_trim_spec, false, ARITY_AT_LEAST_ONE),
    row(
        "trim_trailing",
        string::bi_trim_trailing,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row("type", entity::bi_type, false, ARITY_AT_LEAST_ONE),
    case_fold_row("upper", CaseFold::Upper),
    row("uuid", entity::bi_uuid, false, ARITY_AT_MOST_TWO),
    row(
        "uuid.leastsignificantbits",
        entity::bi_uuid_leastsignificantbits,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row(
        "uuid.mostsignificantbits",
        entity::bi_uuid_mostsignificantbits,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row("valuetype", scalar::bi_valuetype, false, ARITY_AT_LEAST_ONE),
    row("vector", vector::bi_vector, false, ARITY_VECTOR),
    row(
        "vector.similarity.cosine",
        vector::bi_vector_cosinesimilarity,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row(
        "vector.similarity.euclidean",
        vector::bi_vector_similarity_euclidean,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    row(
        "vector_dimension_count",
        vector::bi_vector_dimension_count,
        false,
        ARITY_AT_LEAST_ONE,
    ),
    form_row(
        "vector_distance",
        vector::vector_distance,
        ARITY_EXACTLY_THREE_FORMS,
    ),
    form_row("vector_norm", vector::vector_norm, ARITY_EXACTLY_TWO_FORMS),
    row(
        "zoned_date_time",
        temporal::bi_date,
        true,
        ARITY_AT_MOST_TWO_TEMPORAL,
    ),
    row(
        "zoned_datetime",
        temporal::bi_date,
        true,
        ARITY_AT_MOST_TWO_TEMPORAL,
    ),
    row(
        "zoned_time",
        temporal::bi_date,
        true,
        ARITY_AT_MOST_TWO_TEMPORAL,
    ),
];

/// The whole builtin table: the const rows plus the clock-access spellings,
/// whose kind, mode, contract and determinism are all derived from the clock
/// spelling registry — so a row cannot carry semantics its name does not
/// name, and there is no second registration to drift.
pub(super) fn builtins() -> &'static [BuiltinRow] {
    static TABLE: std::sync::OnceLock<Vec<BuiltinRow>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut rows = BUILTINS.to_vec();
        rows.extend(clock_spelling_rows().map(|(name, kind, mode)| BuiltinRow {
            name,
            implementation: BuiltinImplementation::Applied(Applied::Clock(kind, mode)),
            // Determinism is derived from the implementation shape
            // ([`is_nondeterministic`]), like the truncate rows.
            nondeterministic: false,
            arity: ARITY_AT_MOST_ONE,
            reads_entity: false,
        }));
        rows.sort_by(|a, b| {
            relate_names::FunctionName::folded_bytes(a.name)
                .cmp(relate_names::FunctionName::folded_bytes(b.name))
        });
        debug_assert!(
            rows.iter()
                .all(|row| row.name.bytes().all(|b| !b.is_ascii_uppercase())),
            "every builtin registry row name must be lowercase"
        );
        rows
    })
}

/// Case-insensitive lookup over the sorted [`builtins`] table without
/// allocating a lowercased `String`.
pub(super) fn lookup_builtin(name: &str) -> Option<&'static BuiltinRow> {
    let table = builtins();
    table
        .binary_search_by(|row| {
            relate_names::FunctionName::folded_bytes(row.name)
                .cmp(relate_names::FunctionName::folded_bytes(name))
        })
        .ok()
        .map(|i| &table[i])
}
