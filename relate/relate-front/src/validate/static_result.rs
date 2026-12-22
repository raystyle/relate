//! The derived result type of an expression the boolean-position policy
//! reads beyond its literal rule: a builtin call's declared return
//! ([`relate_core::static_call_return`]) or argument-decided return
//! (`head()`/`last()`'s element, `tail()`'s element-decorated list,
//! `coalesce()`'s union), an aggregating call's kind-decided return
//! ([`aggregate_return`]), a subscript over a uniformly typed list (its
//! element, or for a slice the list) or over a map literal's
//! constant-key entry (either read spelling), a map literal's per-entry
//! kinds, a list comprehension's element, a property read on an entity
//! (the property domain — whose `collect()` return lists the reference's
//! twenty-five candidate kinds, ADR-0803), the arithmetic
//! operators' result domain over operands of decided or unknown type, and
//! a scope binding's carried type ([`derived_type_in`]'s environment).
//! Live Neo4j 2026.10.2 types all of these during semantic analysis, so
//! `WHERE size(n.name)`, `WHERE (2.0 / 7) * toInteger('Bob')` and
//! `WHERE null * 2` are compile-time `Type mismatch: expected Boolean but
//! was …` rejections whatever the row count — the last naming the union
//! the operator can answer (`Float, Integer or Duration`).
//!
//! The type lattice quantifies over the ten scalar members {Float,
//! Integer, String, Duration, Date, Time, LocalTime, LocalDateTime,
//! DateTime, Boolean} ([`TypeMember`]): an operand of unknown type (a
//! null literal, a property read, a caller parameter) stands for every
//! member, and an arithmetic result is the union of every member pair's
//! result — relate-core's one operator table for the numeric pairs, the
//! [`operand`] sibling's pair rows for the rest. The subtraction rows
//! are total over
//! the temporal family (probed 2026.10.2): a duration minus a duration,
//! and an instant minus a duration, are the only temporal pairs, so
//! `n.x - n.y` answers the eight-kind union `Float, Integer, Duration,
//! Date, Time, LocalTime, LocalDateTime or DateTime` — never a boolean.
//! What the model does not cover declines (`None`) and stays the
//! runtime's: `+` over anything but two decided scalars (it is also
//! concatenation and list append), the `min`/`max` aggregates (the
//! reference answers them per row, so their return is undecided), a
//! call whose return the core table does not declare and whose
//! arguments do not decide, and every binding the environment does not
//! carry. A closed
//! preview-gated name never reaches the model: the policy's one
//! subtree-wide name guard (the classifier `boolean_position`'s) defers
//! it to the admission gate before any rule here runs, so the model is
//! only ever handed names the catalogue may list — whatever position the
//! call sits in.
//!
//! The operand-level arithmetic rules — one operand's resolved type,
//! the operators' result domains over operand pairs, and the mismatch
//! sentences a decided operand that admits no valid pair raises — live
//! in the [`operand`] sibling.

use std::num::NonZeroU16;

use crate::agg::{aggregate_kind, misshapen_aggregate, AggregateKind};
use crate::ast::tree::unparen;
use relate_core::{temporal::TemporalKind, LiteralValueKind, StaticArgKind};
use relate_names::SmallName;
use relate_parser::{Expr, ExprKind, SubscriptExpr};

use super::static_literal::{
    is_negate_operator, is_unary_plus_operator, static_literal_type, static_string_value,
    ArithmeticOp, BOOLEAN_OR_NULL,
};

pub(super) mod operand;

/// One member of the type lattice the boolean-position policy unions
/// over — the scalar kinds the reference's semantic analysis names in a
/// mismatch sentence, in its own union-rendering order (probed
/// 2026.10.2: `Float, Integer, Duration, Date, Time, LocalTime,
/// LocalDateTime or DateTime`, `Integer or String`, `String or
/// Duration`). Boolean is a member so a `coalesce()` union can carry it
/// (and admit through it); the kinds outside the lattice — a list, a
/// map, an entity, a point — never pair validly with an arithmetic
/// operator, and a decided one is the operand error's to name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TypeMember {
    Float,
    Integer,
    String,
    Duration,
    Date,
    Time,
    LocalTime,
    LocalDateTime,
    DateTime,
    Boolean,
}

impl TypeMember {
    /// Every member, in the rendering order.
    const ALL: [Self; 10] = [
        Self::Float,
        Self::Integer,
        Self::String,
        Self::Duration,
        Self::Date,
        Self::Time,
        Self::LocalTime,
        Self::LocalDateTime,
        Self::DateTime,
        Self::Boolean,
    ];

    /// The single-member union this member is.
    const fn domain(self) -> TypeUnion {
        TypeUnion::of_bits(match self {
            Self::Float => 1,
            Self::Integer => 1 << 1,
            Self::String => 1 << 2,
            Self::Duration => 1 << 3,
            Self::Date => 1 << 4,
            Self::Time => 1 << 5,
            Self::LocalTime => 1 << 6,
            Self::LocalDateTime => 1 << 7,
            Self::DateTime => 1 << 8,
            Self::Boolean => 1 << 9,
        })
    }

    /// The kind this member is — its sentence name and its literal kind.
    fn kind(self) -> StaticArgKind {
        match self {
            Self::Float => StaticArgKind::Float,
            Self::Integer => StaticArgKind::Integer,
            Self::String => StaticArgKind::String,
            Self::Duration => StaticArgKind::Temporal(TemporalKind::Duration),
            Self::Date => StaticArgKind::Temporal(TemporalKind::Date),
            Self::Time => StaticArgKind::Temporal(TemporalKind::Time),
            Self::LocalTime => StaticArgKind::Temporal(TemporalKind::LocalTime),
            Self::LocalDateTime => StaticArgKind::Temporal(TemporalKind::LocalDateTime),
            Self::DateTime => StaticArgKind::Temporal(TemporalKind::DateTime),
            Self::Boolean => StaticArgKind::Boolean,
        }
    }

    /// The member a decided in-lattice kind is, `None` for the kinds
    /// outside the lattice (a list, a map, an entity, a point, null).
    fn of_kind(kind: &StaticArgKind) -> Option<Self> {
        Some(match kind {
            StaticArgKind::Float => Self::Float,
            StaticArgKind::Integer => Self::Integer,
            StaticArgKind::String => Self::String,
            StaticArgKind::Boolean => Self::Boolean,
            StaticArgKind::Temporal(TemporalKind::Duration) => Self::Duration,
            StaticArgKind::Temporal(TemporalKind::Date) => Self::Date,
            StaticArgKind::Temporal(TemporalKind::Time) => Self::Time,
            StaticArgKind::Temporal(TemporalKind::LocalTime) => Self::LocalTime,
            StaticArgKind::Temporal(TemporalKind::LocalDateTime) => Self::LocalDateTime,
            StaticArgKind::Temporal(TemporalKind::DateTime) => Self::DateTime,
            _ => return None,
        })
    }
}

/// A non-empty subset of the type lattice — the non-zero bits are the
/// invariant, type-level ([`NonZeroU16`]), so [`TypeUnion::camel_name`]
/// cannot meet an empty union. Every constructor routes through the
/// total producer [`TypeUnion::of_bits`] (the member-set fold
/// [`TypeUnion::from_members`] included); [`TypeUnion::within`] is the
/// one fallible intersection beside it, `None` for the empty result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TypeUnion(NonZeroU16);

/// Every member: the union an operand of unknown type stands for —
/// derived from the one member list, never re-spelled.
const ANY: TypeUnion = TypeUnion::from_members(&TypeMember::ALL);

/// The numeric half: the domain unary `-`/`+` answer in.
pub(super) const NUMBER: TypeUnion =
    TypeUnion::from_members(&[TypeMember::Float, TypeMember::Integer]);

/// The temporal-numbers union: the domain `sum()`/`avg()` answer in (the
/// reference's own spelling: `Float, Integer or Duration`).
const NUMBER_OR_DURATION: TypeUnion =
    TypeUnion::from_members(&[TypeMember::Float, TypeMember::Integer, TypeMember::Duration]);

/// An aggregating call's derived return, by kind (live 2026.10.2, probed
/// 2026-12-05 over the reference's legacy message family): `count` an
/// Integer, `sum`/`avg` the temporal-numbers union, `collect` a list of
/// its argument's decided kind (`collect(1)` is `List<Integer>`, an
/// undecided or null argument the element-less `List<T>` — live
/// 2026.10.1, ADR-0789 — and a property read's argument the
/// twenty-five-candidate listing, ADR-0803), `stDev`/`stDevP`/
/// `percentileCont` a Float,
/// `percentileDisc` the numeric union — and `min`/`max` undecided: the
/// reference answers `min(x) OR true` per row, never rejecting, so the
/// model declines and the runtime keeps its answer. The kinds derive
/// from the IR contracts table ([`crate::agg::aggregate_kind`]), so a
/// future aggregate fails to compile here until its return is decided.
fn aggregate_return(kind: AggregateKind, args: &[Expr], env: TypeEnv<'_>) -> Option<DerivedType> {
    match kind {
        AggregateKind::Count => Some(DerivedType::Kind(StaticArgKind::Integer)),
        AggregateKind::Sum | AggregateKind::Avg => Some(DerivedType::Union(NUMBER_OR_DURATION)),
        AggregateKind::Collect => {
            let element = match args {
                [arg] => derived_type_in(arg, env),
                _ => None,
            };
            match element {
                // A property-domain argument lists the candidates — the
                // direct read and an alias carrying it alike (live
                // 2026.10.2); an expression built from property reads
                // keeps `List<T>`, the reference's own expression
                // inference being ADR-0803's recorded residual.
                Some(DerivedType::PropertyDomain) => Some(DerivedType::PropertyDomainCandidates),
                element => Some(DerivedType::Kind(StaticArgKind::collect_of(
                    element.and_then(kind_of),
                ))),
            }
        }
        AggregateKind::StDev | AggregateKind::StDevP | AggregateKind::PercentileCont => {
            Some(DerivedType::Kind(StaticArgKind::Float))
        }
        AggregateKind::PercentileDisc => Some(DerivedType::Union(NUMBER)),
        // `min`/`max` stay undecided: the reference answers per row.
        AggregateKind::Min | AggregateKind::Max => None,
    }
}

impl TypeUnion {
    /// The union of a non-empty bit set — the total producer every
    /// constructor goes through; an empty set is a type error the
    /// compiler answers, so the invariant holds by construction.
    const fn of_bits(bits: u16) -> Self {
        match NonZeroU16::new(bits) {
            Some(bits) => Self(bits),
            None => panic!("a type union is never empty"),
        }
    }

    /// The union of every listed member's domain.
    const fn from_members(members: &[TypeMember]) -> Self {
        let mut bits = 0;
        let mut i = 0;
        while i < members.len() {
            bits |= members[i].domain().0.get();
            i += 1;
        }
        Self::of_bits(bits)
    }

    fn contains(self, member: TypeMember) -> bool {
        self.0.get() & member.domain().0.get() != 0
    }

    /// The reference's union spelling: members joined by `, `, the last
    /// by ` or ` — the rendering order [`TypeMember::ALL`] pins.
    fn camel_name(self) -> String {
        let names: Vec<String> = self
            .members()
            .map(|member| member.kind().camel_name())
            .collect();
        match names.split_last() {
            Some((last, [])) => last.clone(),
            Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
            None => unreachable!("a type union is never empty"),
        }
    }

    /// Every member of the union, in rendering order.
    fn members(self) -> impl Iterator<Item = TypeMember> {
        TypeMember::ALL
            .into_iter()
            .filter(move |member| self.contains(*member))
    }

    /// The single-member union a decided in-lattice kind is, `None`
    /// outside the lattice.
    fn of_kind(kind: &StaticArgKind) -> Option<Self> {
        TypeMember::of_kind(kind).map(TypeMember::domain)
    }

    /// The single-member union a decided literal kind is.
    fn of_literal(kind: LiteralValueKind) -> Option<Self> {
        Self::of_kind(&kind.into())
    }

    const fn union(self, other: Self) -> Self {
        Self::of_bits(self.0.get() | other.0.get())
    }

    /// The union restricted to `mask`, `None` when nothing is left —
    /// the one fallible intersection beside the total producer.
    fn within(self, mask: Self) -> Option<Self> {
        let bits = self.0.get() & mask.0.get();
        NonZeroU16::new(bits).map(Self)
    }

    /// The one member a single-member union is, `None` for a
    /// multi-member union — the derivation every single-member reader
    /// ([`Self::literal_kind`], the kind projection over a derived
    /// type) consults, so the membership test is stated once.
    fn single_member(self) -> Option<TypeMember> {
        let member = self.members().next()?;
        (self == member.domain()).then_some(member)
    }

    /// The decided literal kind of a single-member union, `None` for a
    /// union or a member with no literal kind (every temporal).
    fn literal_kind(self) -> Option<LiteralValueKind> {
        self.single_member()?.kind().literal_kind()
    }
}

/// A derived result type: one decided kind, or a union of lattice
/// members (an arithmetic result, a `coalesce()` fold).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DerivedType {
    Kind(StaticArgKind),
    Union(TypeUnion),
    /// A `LOAD CSV WITH HEADERS` row: a map whose every value is a
    /// String (or null for a missing column). It reads as a plain Map
    /// everywhere a map reads, and a static `row.name` property read
    /// off it derives String — the reference types the field during
    /// semantic analysis (`1 / row.name` is the compile-time mismatch
    /// naming String).
    CsvRow,
    /// A map literal's per-entry kinds: each literal key to its value
    /// expression's derived type. It reads as a plain Map everywhere a
    /// map reads, and a constant-key read — the `['k']` subscript or
    /// the `.k` property spelling, on the literal itself or on an alias
    /// carrying it — resolves to the named entry's type (live
    /// 2026.10.2: `{k: [1]}['k'][0] * 2` types Integer through both
    /// folds); a later duplicate key wins, as the runtime's own
    /// construction does. A value expression whose type the model does
    /// not decide leaves the literal the plain Map kind.
    MapEntries(Vec<(SmallName, DerivedType)>),
    /// A property read's type on an entity base — any value a property
    /// can hold (ADR-0803, live 2026.10.2). An arithmetic operand
    /// stands for every member, as a null literal or a caller parameter
    /// does; a boolean position admits it (a property can hold a
    /// boolean); and `collect()` over it renders the candidates
    /// listing ([`Self::PropertyDomainCandidates`]). The scope-payload
    /// seam carries it, so `WITH n.x AS v` flows; a read on every
    /// other base — unknown, a scalar, a list, a path — stays
    /// undecided, as does an expression built from property reads.
    PropertyDomain,
    /// The `collect()` return over a property-domain argument: the
    /// twenty-five candidate list kinds a property's values give the
    /// collect — the reference's own `was` spelling for the shape
    /// (live 2026.10.2: `collect(n.x) * 2` answers `… but was
    /// List<Boolean>, … or List<List<DateTime>>`, direct and
    /// alias-carried alike) where an unbounded argument renders
    /// `List<T>`. It reads as a list everywhere — the list rule's
    /// coercion sentence in a boolean position, the element folds
    /// declining (the element is the runtime's) — and as an arithmetic
    /// operand it decides no pair, the operand error naming the
    /// candidates.
    PropertyDomainCandidates,
}

impl DerivedType {
    /// Whether a value of this type may be a boolean (or null): the
    /// boolean position admits it. The one literal-kind table
    /// ([`BOOLEAN_OR_NULL`]) answers the decided kinds — null and
    /// boolean included — and a union admits only through its Boolean
    /// member (no union carries Null: the coalesce fold returns the
    /// undecided answer instead, so three-valued logic never reaches
    /// here).
    pub(super) fn may_be_boolean(&self) -> bool {
        match self {
            Self::Kind(kind) => kind
                .literal_kind()
                .is_some_and(|kind| BOOLEAN_OR_NULL.contains(&kind)),
            Self::Union(union) => union.contains(TypeMember::Boolean),
            // A map — a row or a literal's entries — is never a boolean,
            // and the collect listing is a list.
            Self::CsvRow | Self::MapEntries(_) | Self::PropertyDomainCandidates => false,
            // A property can hold a boolean, so the read is admitted and
            // stays the runtime's.
            Self::PropertyDomain => true,
        }
    }

    /// The type's name in the reference's sentence. A literal kind
    /// renders its literal name (`List`, the literal rule's pinned
    /// spelling, never the element-decorated `List<T>`); every other
    /// kind and union its own.
    pub(super) fn camel_name(&self) -> String {
        match self {
            Self::Kind(kind) => kind
                .literal_kind()
                .map_or_else(|| kind.camel_name(), |literal| literal.camel_name().into()),
            Self::Union(union) => union.camel_name(),
            // Both map shapes render the literal rule's pinned `Map`.
            Self::CsvRow | Self::MapEntries(_) => LiteralValueKind::Map.camel_name().into(),
            // The reference's own name for the property domain as a value
            // type — `List<List<Any>>` in its `collect(n.x + 'a')`
            // sentence (probed 2026.10.2); no rule here names a bare read
            // (boolean positions admit it, arithmetic stands it for every
            // member), so only a test renders this.
            Self::PropertyDomain => "Any".into(),
            // The candidates listing — the reference's mismatch sentence
            // for a collect over a property read.
            Self::PropertyDomainCandidates => StaticArgKind::property_domain_candidates(),
        }
    }

    pub(super) fn literal_kind(&self) -> Option<LiteralValueKind> {
        match self {
            Self::Kind(kind) => kind.literal_kind(),
            Self::Union(union) => union.literal_kind(),
            Self::CsvRow | Self::MapEntries(_) => Some(LiteralValueKind::Map),
            // The property domain is no decided literal kind — `+` over a
            // read stays the runtime's, as it was when the read declined.
            Self::PropertyDomain => None,
            // The collect listing is a list: `+` concatenates it as any
            // other.
            Self::PropertyDomainCandidates => Some(LiteralValueKind::List),
        }
    }
}

/// The scope environment a derived type resolves bindings through: the
/// clause-ordered pass's carried types (a `WITH` projection's, an
/// `UNWIND` element's, a pattern binding's). The env-less readers pass
/// [`derived_type`]'s empty one.
pub(super) type TypeEnv<'a> = &'a dyn Fn(&SmallName) -> Option<DerivedType>;

/// The derived result type of `expr`, or `None` when the model declines
/// (the module header lists what it covers). Paren-transparent. The
/// env-less twin the tests drive; every production reader holds a scope
/// environment and reads [`derived_type_in`].
#[cfg(test)]
pub(super) fn derived_type(expr: &Expr) -> Option<DerivedType> {
    derived_type_in(expr, &|_| None)
}

/// [`derived_type`] with a scope environment: a variable reads its
/// binding's carried type, and every operator fold resolves its operands
/// through the same environment.
pub(super) fn derived_type_in(expr: &Expr, env: TypeEnv<'_>) -> Option<DerivedType> {
    let expr = unparen(expr);
    match &expr.kind {
        // An aggregating call carries its kind's own return
        // ([`aggregate_return`]): a projection item's boolean operands are
        // typed by it (live 2026.10.2), while every position the
        // aggregation-placement rules own never asks — the classifier's
        // position guard declines aggregate-bearing operands there before
        // this model answers. A call outside its kind's arity contract
        // still declines: the reference types bottom-up, so the call's
        // own arity rejection is the first answer (live: a short-handed
        // `percentileDisc` answers `Insufficient parameters for
        // function 'percentileDisc'`, never the boolean mismatch) — the
        // single-input contracts' rejections fire before this pass, and
        // the percentile pair's after it, so the one guard covers both.
        // A non-aggregating call with an argument count its own
        // contracts refuse declines the same way.
        ExprKind::FunctionCall(call) => {
            let name = call.name.with_str(str::to_ascii_lowercase);
            if let Some(kind) = aggregate_kind(&name) {
                if misshapen_aggregate(call).is_some() {
                    return None;
                }
                return aggregate_return(kind, &call.args, env);
            }
            if !judges_arity(&name, call.args.len()) {
                return None;
            }
            call_return_type(&name, &call.args, env)
        }
        // `count(*)`: the star spelling of `count`'s kind-keyed return —
        // the same row the call arm reads, so count's Integer is decided
        // once.
        ExprKind::CountStar => aggregate_return(AggregateKind::Count, &[], env),
        ExprKind::Variable(name) => env(name),
        // A static field read off a LOAD CSV row: every value of the row
        // is a String, so the read derives String. Any other property
        // read stays undecided.
        ExprKind::Property(access) => {
            let property = access.static_property()?;
            match derived_type_in(&access.expr, env) {
                Some(DerivedType::CsvRow) => Some(DerivedType::Kind(StaticArgKind::String)),
                Some(DerivedType::MapEntries(entries)) => {
                    property.with_str(|key| map_entry_type(&entries, key))
                }
                Some(DerivedType::Kind(StaticArgKind::Node | StaticArgKind::Relationship)) => {
                    Some(DerivedType::PropertyDomain)
                }
                _ => None,
            }
        }
        // A plan-cache placeholder (ADR-0503) carries its replaced
        // value's full kind — a list keeps its element decoration, as
        // the literal it stands for does; a caller's parameter falls to
        // the literal lattice, which declines it.
        ExprKind::Parameter(name) => match relate_core::auto_literal(name) {
            Some(value) => Some(DerivedType::Kind(StaticArgKind::of_literal_value(&value))),
            None => literal_type(expr),
        },
        // A constant-key read of a map literal, the `['k']` spelling: a
        // string-literal index naming a present entry reads that
        // entry's derived type (live 2026.10.2); a slice, a non-literal
        // index, an absent key and every non-literal base fall to the
        // list fold below, which declines for maps.
        ExprKind::Subscript(sub) => {
            // The base's derived type, computed ONCE: the constant-key
            // map entry and the list-element fallback both read it, so
            // a chained read (`x['k']['j'][0]`) costs one derivation
            // per level, never the doubled re-derivation of its whole
            // base subtree (live 2026.10.2; the chain is bounded by the
            // parser's nesting cap either way).
            let base = derived_type_in(&sub.expr, env);
            map_key_subscript(sub, base.as_ref()).or_else(|| {
                // A subscript over a list of decided uniform element
                // kind (the one fold `element_type` spells): an index
                // reads the element, a slice the list itself — live
                // 2026.10.1 types both whatever the index
                // (`['a'][5] * 2` names String; ADR-0789). A
                // heterogeneous list or an undecided one declines.
                let element =
                    base.as_ref()
                        .cloned()
                        .and_then(kind_of)
                        .and_then(|kind| match kind {
                            StaticArgKind::List(element) => element,
                            _ => None,
                        })?;
                Some(DerivedType::Kind(if sub.kind.is_slice() {
                    StaticArgKind::List(Some(element))
                } else {
                    *element
                }))
            })
        }
        // A list literal's derived kind carries its uniform element
        // (the one fold `element_type` spells) — a heterogeneous or
        // empty list stays element-less, exactly as its operand-lattice
        // twin does.
        ExprKind::List(_) => Some(DerivedType::Kind(StaticArgKind::List(element_type(
            expr, env,
        )))),
        ExprKind::PathConstruct(_) => Some(DerivedType::Kind(StaticArgKind::Path)),
        // A map literal carries its entries' kinds: every value
        // expression's derived type, keyed by its literal key — the
        // scope-payload seam carries it, so an alias flows and both read
        // spellings resolve through [`map_entry_type`]. A value
        // expression whose type the model does not decide leaves the
        // literal the plain Map kind (live 2026.10.2: only the
        // all-decided literal's reads type).
        ExprKind::Map(pairs) => match pairs
            .iter()
            .map(|pair| derived_type_in(&pair.value, env).map(|ty| (pair.key.clone(), ty)))
            .collect::<Option<Vec<_>>>()
        {
            Some(entries) => Some(DerivedType::MapEntries(entries)),
            None => literal_type(expr),
        },
        // A list comprehension's element: the bound name resolves to the
        // iteration domain's element through the one uniform-element
        // fold, under an environment layer that lives inside this arm —
        // the clause-scope binder-shadow gap is untouched, and the
        // predicate is never typed. The filter-only form's elements are
        // the iterated elements themselves; the projection form folds
        // the projection under the layered environment. A domain
        // without a decided element, or a projection whose type is not
        // one kind, declines (live 2026.10.2).
        ExprKind::ListComprehension(lc) => {
            let bound = element_type(&lc.list_expr, env)?;
            let element = match &lc.map_expr {
                None => bound,
                Some(projection) => {
                    let layer = |name: &SmallName| {
                        (name == &lc.variable)
                            .then(|| DerivedType::Kind((*bound).clone()))
                            .or_else(|| env(name))
                    };
                    Box::new(kind_of(derived_type_in(projection, &layer)?)?)
                }
            };
            Some(DerivedType::Kind(StaticArgKind::List(Some(element))))
        }
        ExprKind::Unary(unary)
            if is_negate_operator(unary.op) || is_unary_plus_operator(unary.op) =>
        {
            operand::operand_type(&unary.expr, env)
                .domain()?
                .within(NUMBER)
                .map(DerivedType::Union)
        }
        // The one operator dispatch: an arithmetic operator is
        // [`ArithmeticOp`]'s, every other binary operator (the boolean
        // ones) the literal lattice's.
        ExprKind::Binary(binary) => match ArithmeticOp::of(binary.op) {
            Some(op) => operand::arithmetic_type(op, &binary.left, &binary.right, env),
            None => literal_type(expr),
        },
        _ => literal_type(expr),
    }
}

/// A call's derived return: the argument-decided half this module owns
/// (`head()`/`last()`'s element, `coalesce()`'s union — live 2026.10.2
/// types both during semantic analysis) over relate-core's name-alone
/// table.
fn call_return_type(name: &str, args: &[Expr], env: TypeEnv<'_>) -> Option<DerivedType> {
    // The one list-argument returns, through the one core classifier
    // (`relate_core::declared_return`'s `OfList` rows): `ListReturn::decorate` owns the
    // distinction — `head()`/`last()`'s uniform element (a heterogeneous
    // list, an undecided element or a non-list argument leaves the
    // return undecided; live answers `head([1, 'a'])` per row) and
    // `tail()`'s element-decorated list (`tail(['a', 'b'])` is a
    // `List<String>`, live 2026.10.2).
    match relate_core::declared_return(name) {
        Some(relate_core::DeclaredReturn::OfList(rule)) => {
            let [list] = args else {
                return None;
            };
            element_type(list, env).map(|element| DerivedType::Kind(rule.decorate(*element)))
        }
        Some(relate_core::DeclaredReturn::Fixed(kind)) => Some(DerivedType::Kind(kind)),
        Some(relate_core::DeclaredReturn::UnionOfArgs) => coalesce_type(args, env),
        None => None,
    }
}

/// `coalesce()`: the union of every argument's decided type. An
/// undecided argument, a null one (the result may be null, and null
/// is boolean-compatible), a boolean one, or a kind outside the
/// lattice (live answers `coalesce([1], 2)` per row) leaves the
/// return undecided-or-admitted.
fn coalesce_type(args: &[Expr], env: TypeEnv<'_>) -> Option<DerivedType> {
    let mut union = None;
    for arg in args {
        match derived_type_in(arg, env)? {
            DerivedType::Kind(kind @ (StaticArgKind::Null | StaticArgKind::Boolean)) => {
                return Some(DerivedType::Kind(kind));
            }
            DerivedType::Kind(kind) => {
                let member = TypeUnion::of_kind(&kind)?;
                union = Some(union.map_or(member, |union: TypeUnion| union.union(member)));
            }
            DerivedType::Union(members) => {
                if members.contains(TypeMember::Boolean) {
                    return Some(DerivedType::Kind(StaticArgKind::Boolean));
                }
                union = Some(union.map_or(members, |union: TypeUnion| union.union(members)));
            }
            // A whole map — a LOAD CSV row or a literal's entries —
            // is outside the lattice; so are a property read and its
            // collect listing — the reference's own expression
            // inference over them is ADR-0803's recorded residual,
            // so the union stays undecided.
            DerivedType::CsvRow
            | DerivedType::MapEntries(_)
            | DerivedType::PropertyDomain
            | DerivedType::PropertyDomainCandidates => return None,
        }
    }
    union.map(DerivedType::Union)
}

/// The uniform element type of a list expression: a list literal's
/// items (through the one uniform-element fold, relate-core's), a
/// plan-cache placeholder's replaced list value (the value's kind
/// decorates the elements, where the literal-kind lattice does not),
/// or a decided list kind's element payload. `None` for every other
/// shape — a heterogeneous, empty or undecided list carries no element
/// type.
pub(super) fn element_type(list: &Expr, env: TypeEnv<'_>) -> Option<Box<StaticArgKind>> {
    match &unparen(list).kind {
        ExprKind::List(items) => StaticArgKind::uniform_element(
            items
                .iter()
                .map(|item| derived_type_in(item, env).and_then(kind_of)),
        ),
        _ => kind_of(derived_type_in(list, env)?).and_then(|kind| match kind {
            StaticArgKind::List(element) => element,
            _ => None,
        }),
    }
}

/// The decided kind of a derived type, `None` for a union that is not
/// one kind — a single-member union (an arithmetic result over one
/// decided pair, `1 * 2`) is its member's kind (live 2026.10.2:
/// `collect(1 * 2)` is a `List<Integer>`, `[1 * 2][0]` an Integer).
fn kind_of(ty: DerivedType) -> Option<StaticArgKind> {
    match ty {
        DerivedType::Kind(kind) => Some(kind),
        DerivedType::Union(union) => Some(union.single_member()?.kind()),
        // Both map shapes read as the engine's key-less Map kind.
        DerivedType::CsvRow | DerivedType::MapEntries(_) => Some(StaticArgKind::Map),
        // Neither the property domain nor its collect listing is one
        // decided kind — the element folds decline, so their elements
        // stay the runtime's.
        DerivedType::PropertyDomain | DerivedType::PropertyDomainCandidates => None,
    }
}

/// A map literal's entry types, resolved by key: the later duplicate
/// wins, as the runtime's own map construction does (probed 2026.10.2:
/// `{k: 1, k: 'a'}['k']` names String). `None` for an absent key.
fn map_entry_type(entries: &[(SmallName, DerivedType)], key: &str) -> Option<DerivedType> {
    entries
        .iter()
        .rev()
        .find(|(name, _)| name.with_str(|name| name == key))
        .map(|(_, ty)| ty.clone())
}

/// The `['k']` spelling of a map literal's constant-key read: a
/// statically-known string key — a literal, or the plan-cache
/// placeholder pinned to one (ADR-0503's auto-parameterization
/// replaces the literal before validation) — naming a present entry of
/// a map-literal base reads that entry's derived type, through the one
/// resolution the `.k` spelling shares ([`map_entry_type`]). A slice
/// (the AST pairs `slice: true` with `index: None`, so the index read
/// below declines it), a non-constant key, an absent entry and every
/// non-literal base decline — the per-row path the reference keeps too
/// (live 2026.10.2).
fn map_key_subscript(sub: &SubscriptExpr, base: Option<&DerivedType>) -> Option<DerivedType> {
    let key = static_string_value(sub.kind.index()?)?;
    match base? {
        DerivedType::MapEntries(entries) => map_entry_type(entries, &key),
        _ => None,
    }
}

/// The literal lattice's answer, as a derived kind.
fn literal_type(expr: &Expr) -> Option<DerivedType> {
    static_literal_type(expr).map(|kind| DerivedType::Kind(kind.into()))
}

/// Whether a call's argument count is one the call's own contracts admit
/// — the statically-typed input table's and the arity table's — so an
/// ill-formed call declines and its own arity rejection (the reference
/// engine's first answer) stays the caller's, never masked by the
/// boolean position its declared return would fail.
pub(super) fn judges_arity(name: &str, count: usize) -> bool {
    let canonical = crate::agg::canonical_function_name(name);
    relate_core::static_input_signature(canonical)
        .is_none_or(|signature| signature.judges_count(count))
        && relate_core::builtin_arity(canonical)
            .is_none_or(|contract| contract.violation(count).is_none())
}

#[cfg(test)]
mod tests;
