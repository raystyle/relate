//! The builtin-function arity registry: the shared spellings of the arity
//! rejection details and the [`ArityContract`] the front-end check, the
//! planner's rule table and the executor's dispatch read as one fact.

/// The one spelling of the one-argument arity requirement shared by the
/// planner's `FIXED_ARITY_FUNCTIONS` row and the executor's list-builtin
/// backstop — the bare detail, without the `InvalidNumberOfArguments`
/// class token, which each layer composes exactly once
/// ([`crate::Error::invalid_number_of_arguments`], or the typed channel).
pub const FUNCTION_REQUIRES_ONE_ARGUMENT: &str = "function requires one argument";

/// The one spelling of `length()`'s non-path argument rejection, shared by
/// the planner's static rules and the executor's runtime backstop — the
/// bare detail, without the `InvalidArgumentType` class token, which each
/// layer composes (the [`FUNCTION_REQUIRES_ONE_ARGUMENT`] precedent).
pub const LENGTH_REQUIRES_A_PATH: &str = "length() needs a path";

/// The one spelling of `char_length()`'s too-few arity sentence — the
/// reference server's own (live 2026.10.2, probed 2026-12-05: a
/// zero-argument call is `Insufficient parameters for function
/// 'character_length'`, the canonical spelling however the user spelled
/// the alias), the too-many direction its own sentence below.
const CHAR_LENGTH_INSUFFICIENT_PARAMETERS: &str =
    "Insufficient parameters for function 'character_length'";

/// `char_length()`'s too-many direction (probed 2026.10.2: `Too many
/// parameters for function 'character_length'`).
const CHAR_LENGTH_TOO_MANY_PARAMETERS: &str = "Too many parameters for function 'character_length'";

/// `nullIf()`'s too-few arity sentence — the reference server's own (live
/// 2026.10.2, probed 2026-12-05: `Insufficient parameters for function
/// 'nullIf'`, the canonical CamelCase spelling however the user spelled
/// the name), the too-many direction its own sentence below.
const NULLIF_INSUFFICIENT_PARAMETERS: &str = "Insufficient parameters for function 'nullIf'";

/// `nullIf()`'s too-many direction (probed 2026.10.2: `Too many
/// parameters for function 'nullIf'`).
const NULLIF_TOO_MANY_PARAMETERS: &str = "Too many parameters for function 'nullIf'";

/// `tail()`'s too-few arity sentence — the reference server's own (live
/// 2026.10.2, probed 2026-12-05), the too-many direction its own
/// sentence below.
const TAIL_INSUFFICIENT_PARAMETERS: &str = "Insufficient parameters for function 'tail'";

/// `tail()`'s too-many direction (probed 2026.10.2: `Too many parameters
/// for function 'tail'`).
const TAIL_TOO_MANY_PARAMETERS: &str = "Too many parameters for function 'tail'";

/// `size()`'s too-few arity sentence — the reference server's own (live
/// 2026.10.2, probed 2026-12-05), the too-many direction its own
/// sentence below.
const SIZE_INSUFFICIENT_PARAMETERS: &str = "Insufficient parameters for function 'size'";

/// `size()`'s too-many direction (probed 2026.10.2: `Too many parameters
/// for function 'size'`).
const SIZE_TOO_MANY_PARAMETERS: &str = "Too many parameters for function 'size'";

/// The one spelling of `format()`'s one-or-two-argument arity requirement,
/// shared by the front-end check and the executor's implementation.
pub(crate) const FORMAT_REQUIRES_ONE_OR_TWO_ARGUMENTS: &str =
    "format() requires one or two arguments";

/// The one spelling of `keys()`'s too-few arity sentence — the
/// reference server's own (live 2026.10.2, probed 2026-12-04, the same
/// answer in the default dialect and under `CYPHER 25`): a
/// zero-argument call is the compile-time arity rejection, ahead of any
/// boolean-position coercion the call's list return would raise. The
/// first row to carry the reference's current direction-split sentence
/// family (`Insufficient parameters for function '…'` / `Too many
/// parameters for function '…'`); the older rows have since been
/// re-aligned to it.
const KEYS_INSUFFICIENT_PARAMETERS: &str = "Insufficient parameters for function 'keys'";

/// `keys()`'s too-many direction — the reference's own split (probed
/// 2026.10.2: `keys(1, 2)` is `Too many parameters for function 'keys'`).
const KEYS_TOO_MANY_PARAMETERS: &str = "Too many parameters for function 'keys'";

/// The reference's direction-split sentences for the `string.*` library
/// functions, each naming the canonical spelling however the user spelled
/// the call (`string.indexOf` / `string.join` / `string.regexReplace`).
const STRING_INDEXOF_INSUFFICIENT_PARAMETERS: &str =
    "Insufficient parameters for function 'string.indexOf'";
const STRING_INDEXOF_TOO_MANY_PARAMETERS: &str =
    "Too many parameters for function 'string.indexOf'";
const STRING_JOIN_INSUFFICIENT_PARAMETERS: &str =
    "Insufficient parameters for function 'string.join'";
const STRING_JOIN_TOO_MANY_PARAMETERS: &str = "Too many parameters for function 'string.join'";
const STRING_REGEXREPLACE_INSUFFICIENT_PARAMETERS: &str =
    "Insufficient parameters for function 'string.regexReplace'";
const STRING_REGEXREPLACE_TOO_MANY_PARAMETERS: &str =
    "Too many parameters for function 'string.regexReplace'";

/// The one spelling of `vector()`'s two-or-three-argument arity
/// requirement, shared by the front-end check and the executor's
/// implementation (ADR-0822 §1: the coordinate kind is optional).
pub(crate) const VECTOR_REQUIRES_TWO_OR_THREE_ARGUMENTS: &str =
    "vector() requires two or three arguments";

/// One builtin's compile-phase arity contract: the accepted argument-count
/// range together with the authored rejection *detail* (bare, without the
/// class token). Declared in the shared contract layer so the front-end
/// check, the planner's rule table and the executor's dispatch read one
/// fact instead of a count and a message each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArityContract {
    min: usize,
    max: usize,
    detail: &'static str,
    /// The too-many direction's own sentence; the single-sentence
    /// contracts pass `detail` for both directions, so every reader
    /// answers the too-many arm with this field alone.
    too_many: &'static str,
}

impl ArityContract {
    /// Exactly `count` arguments, one detail for either direction.
    pub const fn exact(count: usize, detail: &'static str) -> Self {
        Self {
            min: count,
            max: count,
            detail,
            too_many: detail,
        }
    }

    /// Exactly `count` arguments, the reference's direction-split pair:
    /// the too-few sentence, then the too-many one.
    pub const fn exact_directed(
        count: usize,
        too_few: &'static str,
        too_many: &'static str,
    ) -> Self {
        Self {
            min: count,
            max: count,
            detail: too_few,
            too_many,
        }
    }

    /// Between `min` and `max` arguments, inclusive.
    pub(crate) const fn range(min: usize, max: usize, detail: &'static str) -> Self {
        Self {
            min,
            max,
            detail,
            too_many: detail,
        }
    }

    /// The least accepted argument count — the executor's dispatch gate
    /// derives its row bounds from here, so the count has one home.
    pub const fn min(self) -> usize {
        self.min
    }

    /// The greatest accepted argument count (see [`Self::min`]).
    pub const fn max(self) -> usize {
        self.max
    }

    /// The authored rejection detail a call supplying `count` arguments
    /// violates, or `None` when it satisfies the contract. The accept test
    /// and the rejection travel together, so no consumer can pair them
    /// wrongly; each layer composes the class token once around the
    /// detail — the too-few direction's own sentence, or the too-many
    /// direction's.
    pub fn violation(self, count: usize) -> Option<&'static str> {
        if (self.min..=self.max).contains(&count) {
            None
        } else if count < self.min {
            Some(self.detail)
        } else {
            Some(self.too_many)
        }
    }
}

/// `char_length()`/`character_length()`'s one-argument contract, with the
/// reference's direction-split sentences (the canonical spelling in
/// both, however the alias was spelled).
pub const CHAR_LENGTH_ARITY: ArityContract = ArityContract::exact_directed(
    1,
    CHAR_LENGTH_INSUFFICIENT_PARAMETERS,
    CHAR_LENGTH_TOO_MANY_PARAMETERS,
);

/// `nullIf()`'s two-argument contract, with the reference's
/// direction-split sentences.
pub const NULLIF_ARITY: ArityContract = ArityContract::exact_directed(
    2,
    NULLIF_INSUFFICIENT_PARAMETERS,
    NULLIF_TOO_MANY_PARAMETERS,
);

/// `tail()`'s one-argument contract, with the reference's direction-split
/// sentences — the one fact the front-end check, the planner and the
/// executor's list backstop all read.
const TAIL_ARITY: ArityContract =
    ArityContract::exact_directed(1, TAIL_INSUFFICIENT_PARAMETERS, TAIL_TOO_MANY_PARAMETERS);

/// `size()`'s one-argument contract, with the reference's direction-split
/// sentences — the one fact the front-end check, the planner and the
/// executor's list backstop all read.
const SIZE_ARITY: ArityContract =
    ArityContract::exact_directed(1, SIZE_INSUFFICIENT_PARAMETERS, SIZE_TOO_MANY_PARAMETERS);

/// `format()`'s one-or-two-argument contract.
pub const FORMAT_ARITY: ArityContract =
    ArityContract::range(1, 2, FORMAT_REQUIRES_ONE_OR_TWO_ARGUMENTS);

/// `keys()`'s one-argument contract, with the reference's
/// direction-split sentences.
pub const KEYS_ARITY: ArityContract =
    ArityContract::exact_directed(1, KEYS_INSUFFICIENT_PARAMETERS, KEYS_TOO_MANY_PARAMETERS);

/// `string.indexOf()`'s two-argument contract, with the reference's
/// direction-split sentences.
pub const STRING_INDEXOF_ARITY: ArityContract = ArityContract::exact_directed(
    2,
    STRING_INDEXOF_INSUFFICIENT_PARAMETERS,
    STRING_INDEXOF_TOO_MANY_PARAMETERS,
);

/// `string.join()`'s two-argument contract, with the reference's
/// direction-split sentences.
pub const STRING_JOIN_ARITY: ArityContract = ArityContract::exact_directed(
    2,
    STRING_JOIN_INSUFFICIENT_PARAMETERS,
    STRING_JOIN_TOO_MANY_PARAMETERS,
);

/// `string.regexReplace()`'s three-argument contract, with the reference's
/// direction-split sentences.
pub const STRING_REGEXREPLACE_ARITY: ArityContract = ArityContract::exact_directed(
    3,
    STRING_REGEXREPLACE_INSUFFICIENT_PARAMETERS,
    STRING_REGEXREPLACE_TOO_MANY_PARAMETERS,
);

/// `vector()`'s two-or-three-argument contract: the coordinate kind is
/// optional (ADR-0822 §1).
pub const VECTOR_ARITY: ArityContract =
    ArityContract::range(2, 3, VECTOR_REQUIRES_TWO_OR_THREE_ARGUMENTS);

/// The shared one-argument contract the plain one-argument builtins carry
/// (`tolower`, `tanh`, `head`, … — the planner's former `ONE_ARGUMENT`
/// row, now one fact here).
const ONE_ARGUMENT: ArityContract = ArityContract::exact(1, FUNCTION_REQUIRES_ONE_ARGUMENT);

/// The four `to*List()` conversions' one-argument contract.
const LIST_CONVERSION_ARITY: ArityContract =
    ArityContract::exact(1, "list conversion requires one argument");

/// `timestamp()`'s no-argument contract.
const TIMESTAMP_ARITY: ArityContract = ArityContract::exact(0, "timestamp() takes no arguments");

/// `valueType()`'s one-argument contract.
const VALUETYPE_ARITY: ArityContract = ArityContract::exact(1, "valueType() requires one argument");

/// Which layers consult a row: the front end's static pass deliberately
/// narrows to the direction-split/signature shapes (the planner owns the
/// plain one-argument rows), so `toUpper(1, 2)` passes the static pass and
/// the planner's check rejects it — one table, the front's accessor reads
/// the `Front` rows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ArityScope {
    /// Front-end static pass + planner + executor backstop.
    Front,
    /// Planner + executor backstop.
    Planner,
}

/// The cross-layer builtin arity table, matched ASCII case-insensitively
/// without allocating. Every builtin with a cross-layer arity contract has
/// exactly one row here: the front-end check, the planner's rule table and
/// the executor's list backstop all read this one table (the front through
/// its narrower accessor).
const BUILTIN_ARITIES: &[(&str, ArityContract, ArityScope)] = &[
    ("cardinality", ONE_ARGUMENT, ArityScope::Planner),
    ("char_length", CHAR_LENGTH_ARITY, ArityScope::Front),
    ("character_length", CHAR_LENGTH_ARITY, ArityScope::Front),
    ("coll.distinct", ONE_ARGUMENT, ArityScope::Planner),
    ("coll.max", ONE_ARGUMENT, ArityScope::Planner),
    ("coll.min", ONE_ARGUMENT, ArityScope::Planner),
    ("coll.sort", ONE_ARGUMENT, ArityScope::Planner),
    ("cosh", ONE_ARGUMENT, ArityScope::Planner),
    ("coth", ONE_ARGUMENT, ArityScope::Planner),
    ("format", FORMAT_ARITY, ArityScope::Front),
    ("haversin", ONE_ARGUMENT, ArityScope::Planner),
    ("head", ONE_ARGUMENT, ArityScope::Planner),
    ("isempty", ONE_ARGUMENT, ArityScope::Planner),
    ("keys", KEYS_ARITY, ArityScope::Front),
    ("last", ONE_ARGUMENT, ArityScope::Planner),
    ("length", ONE_ARGUMENT, ArityScope::Planner),
    ("lower", ONE_ARGUMENT, ArityScope::Planner),
    ("nullif", NULLIF_ARITY, ArityScope::Front),
    ("octet_length", ONE_ARGUMENT, ArityScope::Planner),
    ("reverse", ONE_ARGUMENT, ArityScope::Planner),
    ("sinh", ONE_ARGUMENT, ArityScope::Planner),
    ("size", SIZE_ARITY, ArityScope::Front),
    ("string.indexof", STRING_INDEXOF_ARITY, ArityScope::Front),
    ("string.join", STRING_JOIN_ARITY, ArityScope::Front),
    (
        "string.regexreplace",
        STRING_REGEXREPLACE_ARITY,
        ArityScope::Front,
    ),
    ("tail", TAIL_ARITY, ArityScope::Front),
    ("tanh", ONE_ARGUMENT, ArityScope::Planner),
    ("timestamp", TIMESTAMP_ARITY, ArityScope::Planner),
    ("tobooleanlist", LIST_CONVERSION_ARITY, ArityScope::Planner),
    ("tofloatlist", LIST_CONVERSION_ARITY, ArityScope::Planner),
    ("tointegerlist", LIST_CONVERSION_ARITY, ArityScope::Planner),
    ("tolower", ONE_ARGUMENT, ArityScope::Planner),
    ("tostringlist", LIST_CONVERSION_ARITY, ArityScope::Planner),
    ("toupper", ONE_ARGUMENT, ArityScope::Planner),
    ("upper", ONE_ARGUMENT, ArityScope::Planner),
    ("valuetype", VALUETYPE_ARITY, ArityScope::Planner),
    ("vector", VECTOR_ARITY, ArityScope::Front),
];

/// The one case-fold/first-match lookup over the table, scoped to a layer's
/// share (`None` = the whole table).
fn arity_in_scope(name: &str, scope: Option<ArityScope>) -> Option<ArityContract> {
    BUILTIN_ARITIES
        .iter()
        .find(|(builtin, _, row_scope)| {
            scope.is_none_or(|s| *row_scope == s) && name.eq_ignore_ascii_case(builtin)
        })
        .map(|(_, contract, _)| *contract)
}

/// The arity contract shared across the planner's rule table and the
/// executor's dispatch, matched ASCII case-insensitively. `None` for a name
/// with no cross-layer contract.
pub fn builtin_arity(name: &str) -> Option<ArityContract> {
    arity_in_scope(name, None)
}

/// The front end's narrower share of the one table (the `Front` rows): the
/// direction-split/signature shapes the static pass owns; the plain
/// one-argument rows stay the planner's (REL8-3114).
pub fn front_arity(name: &str) -> Option<ArityContract> {
    arity_in_scope(name, Some(ArityScope::Front))
}

#[cfg(test)]
#[path = "arity_tests.rs"]
mod tests;
