//! The one declared-return home for the static call vocabulary: the
//! return the reference engine's semantic analysis knows for a call by
//! its name — fixed whatever the arguments spell, decided from the
//! call's one list argument, or the union of every argument
//! ([`DeclaredReturn`]). Every consumer (the
//! front's call typing, the argument resolver, the hit veto's pin-model
//! fold) reads it through [`declared_return`]; the kind lattice the
//! returns are spelled in is [`StaticArgKind`]'s, in the sibling
//! `static_input_types`.

use crate::static_input_types::StaticArgKind;

/// A call's declared return, by lower-cased name: the one home of the
/// static call-return vocabulary every consumer (the front's call
/// typing, the argument resolver, the hit veto's pin-model fold) reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeclaredReturn {
    /// The same type whatever the arguments spell.
    Fixed(StaticArgKind),
    /// Derived from the call's one list argument: `head`/`last` answer
    /// its element, `tail` its own decorated list.
    OfList(ListReturn),
    /// The union of every argument's decided type (`coalesce`).
    UnionOfArgs,
}

/// The one list-argument return classifier's answer: the argument's
/// element, or the argument's own decorated list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListReturn {
    /// The one list argument's uniform element (`head`/`last`).
    Element,
    /// The one list argument's own element-decorated list (`tail`).
    Decorated,
}

impl ListReturn {
    /// The return the rule spells for the argument's one element kind:
    /// the element itself, or the argument's own element-decorated
    /// list — the one home of the `Element`/`Decorated` distinction,
    /// so every consumer spells the return through it instead of
    /// re-matching the variants.
    pub fn decorate(self, element: StaticArgKind) -> StaticArgKind {
        match self {
            Self::Element => element,
            Self::Decorated => element.decorated(),
        }
    }
}

/// The argument-decided rows: the one table of every name whose return
/// the arguments decide — `head`/`last` answer the list argument's
/// element, `tail` its own decorated list, `coalesce` the union of every
/// argument. The drift test reads it.
const ARGUMENT_DECIDED_ROWS: &[(&str, DeclaredReturn)] = &[
    ("head", DeclaredReturn::OfList(ListReturn::Element)),
    ("last", DeclaredReturn::OfList(ListReturn::Element)),
    ("tail", DeclaredReturn::OfList(ListReturn::Decorated)),
    ("coalesce", DeclaredReturn::UnionOfArgs),
];

/// The declared return of a call by name, or `None` when live types it
/// only at runtime: an argument-decided row first, else the fixed one.
pub fn declared_return(name: &str) -> Option<DeclaredReturn> {
    ARGUMENT_DECIDED_ROWS
        .iter()
        .find(|(listed, _)| *listed == name)
        .map(|(_, row)| row.clone())
        .or_else(|| static_call_return(name).map(DeclaredReturn::Fixed))
}

/// The fixed half of [`declared_return`] — also the reader for consumers
/// that cannot read an argument: the return type the reference engine's
/// semantic analysis knows for a call by its name alone, whatever its
/// arguments spell — the
/// temporal family (constructors, clock spellings and value accessors,
/// the one classification [`crate::temporal::builtin_temporal_kind`]
/// owns) plus the fixed scalar and element-decorated list returns below.
/// `None` for every other call — including `timestamp()`, whose `INTEGER`
/// return live does *not* know statically (`toUpper(timestamp())` is its
/// runtime `TypeError`), the argument-shape-dependent returns
/// (`collect`, `elementId`, `reverse`; `collect`'s decorated list is
/// typed argument-decided through [`StaticArgKind::collect_of`], the
/// header's typed half), and the one list-argument names
/// (`head`/`last`/`tail`) and `coalesce`, whose returns the argument-decided
/// rows answer.
pub fn static_call_return(name: &str) -> Option<StaticArgKind> {
    if let Some(kind) = crate::temporal::builtin_temporal_kind(name) {
        return Some(StaticArgKind::Temporal(kind));
    }
    Some(match name {
        "e" | "pi" | "rand" => StaticArgKind::Float,
        // The string-returning builtins: live types each `String` by name
        // alone, whatever the argument spells (probed 2026.09), so
        // `WHERE toUpper(n.x)` rejects at compile time like `toString`.
        // `valueType`/`toStringOrNull` stay undeclared: a declared return
        // would answer a malformed call's type mismatch before its arity
        // error, which the live engine reports first.
        "randomuuid" | "tostring" | "toupper" | "tolower" | "upper" | "lower" | "trim"
        | "ltrim" | "rtrim" | "btrim" | "replace" | "substring" | "left" | "right"
        | "normalize" => StaticArgKind::String,
        "tointeger" => StaticArgKind::Integer,
        "tofloat" => StaticArgKind::Float,
        "toboolean" => StaticArgKind::Boolean,
        "char_length" | "character_length" | "size" | "count" => StaticArgKind::Integer,
        // `keys()`'s return is value-independent: the reference types it
        // `List<String>` whatever the argument spells, an unknown map
        // included (probed 2026.10.2), so the row judges no argument.
        "labels" | "keys" => StaticArgKind::List(Some(Box::new(StaticArgKind::String))),
        "nodes" => StaticArgKind::List(Some(Box::new(StaticArgKind::Node))),
        "relationships" => StaticArgKind::List(Some(Box::new(StaticArgKind::Relationship))),
        "point" => StaticArgKind::Point,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin_returns_list;
    use crate::temporal::TemporalKind;

    /// The declared-return table answers exactly the live-verified rows,
    /// and refuses the two recorded exclusions (`timestamp`, `reverse`).
    #[test]
    fn declared_returns_match_the_live_answers() {
        assert_eq!(
            static_call_return("date"),
            Some(StaticArgKind::Temporal(TemporalKind::Date))
        );
        assert_eq!(
            static_call_return("date.realtime"),
            Some(StaticArgKind::Temporal(TemporalKind::Date))
        );
        assert_eq!(static_call_return("e"), Some(StaticArgKind::Float));
        assert_eq!(static_call_return("count"), Some(StaticArgKind::Integer));
        assert_eq!(
            static_call_return("labels"),
            Some(StaticArgKind::List(Some(Box::new(StaticArgKind::String))))
        );
        // The `keys` row: value-independent — the fixed `List<String>`
        // return whatever the argument spells, judging no argument.
        let keys = static_call_return("keys").expect("the keys row");
        assert_eq!(
            keys,
            StaticArgKind::List(Some(Box::new(StaticArgKind::String)))
        );
        assert_eq!(keys.camel_name(), "List<String>");
        assert_eq!(static_call_return("point"), Some(StaticArgKind::Point));
        // The recorded exclusions: live answers these only at runtime.
        assert_eq!(static_call_return("timestamp"), None);
        assert_eq!(static_call_return("reverse"), None);
        assert_eq!(static_call_return("head"), None);
        // The string-returning builtins answer `String` by lower-cased name.
        for name in [
            "toupper",
            "tolower",
            "upper",
            "lower",
            "trim",
            "ltrim",
            "rtrim",
            "btrim",
            "replace",
            "substring",
            "left",
            "right",
            "normalize",
        ] {
            assert_eq!(
                static_call_return(name),
                Some(StaticArgKind::String),
                "{name}"
            );
        }
    }

    /// The one declared-return reader answers both halves: the
    /// argument-decided list rows and the fixed rows, and the fixed-only
    /// reader never leaks an argument-decided name.
    #[test]
    fn declared_return_answers_both_halves_from_one_table() {
        assert_eq!(
            declared_return("head"),
            Some(DeclaredReturn::OfList(ListReturn::Element))
        );
        assert_eq!(
            declared_return("last"),
            Some(DeclaredReturn::OfList(ListReturn::Element))
        );
        assert_eq!(
            declared_return("tail"),
            Some(DeclaredReturn::OfList(ListReturn::Decorated))
        );
        assert_eq!(
            declared_return("toupper"),
            Some(DeclaredReturn::Fixed(StaticArgKind::String))
        );
        assert_eq!(declared_return("reverse"), None);
        assert_eq!(static_call_return("tail"), None);
    }

    /// The classifier's decorated rows are exactly its list-returning
    /// members — `tail` returns a list, so the two facts the module
    /// carries about it cannot drift apart.
    #[test]
    fn the_decorated_returns_are_the_tables_list_returning_members() {
        for (name, row) in ARGUMENT_DECIDED_ROWS {
            let DeclaredReturn::OfList(class) = row else {
                continue;
            };
            assert_eq!(
                builtin_returns_list(name),
                *class == ListReturn::Decorated,
                "{name}"
            );
        }
    }
}
