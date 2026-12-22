//! Variable binding: the scope environment threaded through validation and
//! the rules for introducing pattern variables into it.

use std::collections::HashMap;

use relate_core::{Error, Result};
use relate_ir::{Expr, PathPattern, PatternElement, Projection};
use relate_names::SmallName;

use crate::literal::{literal_kind, static_arg_value, static_literal, LiteralKind};
use relate_core::Value;

/// What kind of value a name in scope is bound to. The binder tracks only
/// what later checks need: entity-ness and literal-ness for type-conflict
/// and argument-type errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Binding {
    Node,
    Rel,
    Path,
    Value,
    /// Statically known scalar: a non-null literal (int/bool/string/float)
    /// or a scalar-typed subquery expression (`EXISTS {…}`, `COUNT {…}`).
    /// MATCH as a node/rel is a type conflict.
    Scalar,
    /// Statically known list: a list literal or a `COLLECT {…}` result.
    /// Property access is InvalidArgumentType.
    List,
    /// A group variable: a list a quantified path or var-length
    /// relationship binds per iteration. Behaves as `List` everywhere except
    /// the quantified-predicate scope rule; an import across a `CALL` scope
    /// boundary demotes it to `List` (a plain outer value inside the body).
    Group,
    /// Literal map. MATCH as a node/rel is a type conflict.
    Map,
    /// A statically-known UNWIND/FOR element kind: the source resolves to
    /// a list whose elements all spell one non-map kind, so the alias's
    /// value is never map-like. Every "statically non-map" membership
    /// test reads it through [`Binding::is_statically_non_map`] (and the
    /// rejected-kinds tables through [`Binding::matches_rejected`]) as
    /// the plain kind it pins, but a pattern reuse keeps the runtime's
    /// invalid-entity gate: the binding adopts the pattern's kind exactly
    /// like `Value`, where a WITH-projected literal conflicts instead.
    /// Shadowability follows `Value` too (a subquery body's pattern may
    /// not rebind it), so the one provenance delta from the plain kind is
    /// the pattern-reuse adoption.
    Element(ElementKind),
}

/// The non-map kinds an UNWIND/FOR element binding pins — the two plain
/// [`Binding`] kinds an element list can spell, so the shape fact and the
/// reuse policy stay separate: the payload is the shape, [`plain`]
/// projects it back to the plain vocabulary, and the adoption policy
/// lives in [`bind`]'s one arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ElementKind {
    Scalar,
    List,
}

impl ElementKind {
    /// The plain binding this element kind pins.
    fn plain(self) -> Binding {
        match self {
            ElementKind::Scalar => Binding::Scalar,
            ElementKind::List => Binding::List,
        }
    }
}

impl Binding {
    /// Whether the binding holds a non-entity value (a scalar, list, group
    /// or map binding): exactly the class a subquery-expression body's
    /// pattern may shadow. The unconstrained `Value` and the UNWIND/FOR
    /// element binding are excluded — their reuse follows the adoption arm
    /// in `bind`.
    pub(crate) fn is_non_entity(self) -> bool {
        matches!(
            self,
            Binding::Scalar | Binding::List | Binding::Group | Binding::Map
        )
    }

    /// The one "statically non-map" membership test: a scalar or list —
    /// projected, or pinned as an UNWIND/FOR element — has no properties
    /// to read and is not a DELETE target. Path is deliberately separate:
    /// it is an entity kind with its own messages.
    pub(crate) fn is_statically_non_map(self) -> bool {
        matches!(
            self,
            Binding::Scalar | Binding::List | Binding::Group | Binding::Element(_)
        )
    }

    /// The one "statically non-node" classification (REL8-2781): the
    /// complement of the node-capable set, so every [`Binding`] kind is
    /// classified once, totally. Node-capable is exactly `Node` itself
    /// and the unconstrained `Value` — a runtime-decided binding can
    /// hold a node (a property read, a parameter, a mixed or map-element
    /// UNWIND source, a FOREACH loop variable), so the label-write gate
    /// defers those to the resolver's per-row rejection. Every other
    /// kind — a scalar, list or map binding, a typed UNWIND/FOR element
    /// (its payload is only ever a non-map kind), a relationship or a
    /// path — is statically known not to be a node, and the label-write
    /// targets (`SET x:Label`, `SET labels(x) = …`, `REMOVE x:Label`)
    /// reject over it at plan time, mirroring the reference's
    /// semantic-analysis gate. Stated as its own total set, never as a
    /// subset spliced onto [`Self::is_statically_non_map`]: that is a
    /// different policy with a different admitted set — a relationship
    /// and a map carry properties, so the non-map test excludes them,
    /// while neither can carry labels — and a future variant lands on
    /// this predicate's rejecting side, never silently admitted.
    pub(crate) fn is_statically_non_node(self) -> bool {
        !matches!(self, Binding::Node | Binding::Value)
    }

    /// The plain kind this binding pins: an UNWIND/FOR element answers as
    /// the kind its payload carries, every other binding is itself. The
    /// one accessor for policies that classify by shape (the var-length
    /// rel reuse gate), so `List` and `Element(List)` share one policy.
    pub(crate) fn plain_kind(self) -> Binding {
        match self {
            Binding::Element(kind) => kind.plain(),
            other => other,
        }
    }

    /// The one list-shape test: a list or a group variable, through an
    /// UNWIND/FOR element's pinned kind. Group variables are lists to every
    /// policy except the quantified-predicate scope rule.
    pub(crate) fn is_list_like(self) -> bool {
        matches!(self.plain_kind(), Binding::List | Binding::Group)
    }

    /// The binding an import carries across a `CALL` scope boundary: a
    /// group variable is a plain list value inside the body.
    pub(crate) fn demoted_for_call(self) -> Binding {
        match self {
            Binding::Group => Binding::List,
            other => other,
        }
    }

    /// The `rejected_kinds` table membership test: an element binding
    /// answers as the plain kind it pins, so a table row listing
    /// `Scalar` rejects a scalar element without re-spelling the class.
    pub(crate) fn matches_rejected(self, rejected: &[Binding]) -> bool {
        rejected.contains(&self)
            || matches!(self, Binding::Element(kind) if rejected.contains(&kind.plain()))
    }

    /// The binding an expression's static result type implies, when the
    /// expression is a literal or a typed subquery expression — the one
    /// classifier behind a projection's next-stage scope. A variable's kind
    /// comes from the environment (the caller's arm); an expression whose
    /// type is only known per row returns `None` (the caller binds `Value`).
    ///
    /// The literal kinds are [`static_literal`]'s, so this classifier and
    /// the argument-type rules cannot disagree. `EXISTS {…}` is a BOOLEAN,
    /// `COUNT {…}` an INTEGER, and `COLLECT {…}` a LIST, so reusing a
    /// projected subquery expression as a pattern element is the same type
    /// conflict a literal reuse is (live Neo4j 2026.10.1:
    /// VariableTypeConflict).
    pub(crate) fn of_static_expr(expr: &Expr) -> Option<Binding> {
        match expr {
            Expr::ExistsSubquery { .. } | Expr::CountSubquery { .. } => Some(Binding::Scalar),
            Expr::CollectSubquery { .. } => Some(Binding::List),
            // A folded temporal constructor carries no static binding kind
            // here: the projection's name stays `Value` so component access
            // on it remains legal (`WITH date('…') AS d RETURN d.year`).
            Expr::RuntimeValue(_) => None,
            expr => match static_literal(expr)? {
                LiteralKind::List => Some(Binding::List),
                LiteralKind::Map => Some(Binding::Map),
                LiteralKind::Null => None,
                LiteralKind::Bool | LiteralKind::Int | LiteralKind::Float | LiteralKind::Other => {
                    Some(Binding::Scalar)
                }
            },
        }
    }

    /// The binding an UNWIND/FOR alias gets from its source expression: a
    /// statically-resolved list (a list literal, a plan-cache placeholder
    /// for one) whose elements all spell one non-map kind — a scalar or a
    /// nested list — pins the alias as [`Binding::Element`]; every other
    /// source — a map, null, temporal or point element (maps and the
    /// settable value types constrain nothing), a heterogeneous or empty
    /// list, a parameter, any dynamic expression — keeps the
    /// unconstrained `Value` the runtime checks. The one provenance rule
    /// behind the property-access check reaching an UNWIND/FOR scalar the
    /// way it already reaches a WITH-projected literal (live Neo4j
    /// rejects `UNWIND [1] AS t SET t.x = 1` during semantic analysis,
    /// whatever the row count).
    pub(crate) fn of_unwind_source(expr: &Expr) -> Binding {
        let Some(Value::List(items)) = static_arg_value(expr) else {
            return Binding::Value;
        };
        Self::of_list_elements(&items)
    }

    /// Binding kind of a relationship pattern: a variable-length relationship
    /// (`RelQuantification::is_var_length`) binds a list (`Group`), while a
    /// single fixed hop binds a relationship entity (`Rel`).
    pub(crate) fn of_rel(rel: &relate_ir::RelPattern) -> Binding {
        if rel.quantification.is_var_length() {
            Binding::Group
        } else {
            Binding::Rel
        }
    }

    /// The element binding of one resolved list's items: all spell one
    /// non-map kind → that kind's [`Binding::Element`]; anything else
    /// (empty, heterogeneous, a constraining-nothing element) → `Value`.
    /// The value-level half of [`of_unwind_source`], so the plan-cache
    /// hit veto resolves the source once and classifies the same items.
    pub(crate) fn of_list_elements(items: &[Value]) -> Binding {
        let mut kinds = items.iter().map(element_binding);
        let Some(Some(first)) = kinds.next() else {
            return Binding::Value;
        };
        if kinds.all(|kind| kind == Some(first)) {
            Binding::Element(first)
        } else {
            Binding::Value
        }
    }
}

/// One resolved UNWIND/FOR element's pinned kind, classified through the
/// crate's one `Value → kind` vocabulary ([`literal_kind`]): bools,
/// integers, floats and strings are statically non-map scalars, a nested
/// list is a list. Everything else constrains nothing — null, a map, and
/// `LiteralKind::Other`'s non-string values (the settable temporal/point
/// types, entities): the split this rule adds on top of the canonical
/// classification is exactly string-vs-settable, which `Other` lumps.
fn element_binding(value: &Value) -> Option<ElementKind> {
    match literal_kind(value) {
        LiteralKind::Bool | LiteralKind::Int | LiteralKind::Float => Some(ElementKind::Scalar),
        LiteralKind::Other if matches!(value, Value::String(_)) => Some(ElementKind::Scalar),
        LiteralKind::List => Some(ElementKind::List),
        _ => None,
    }
}

/// The non-entity names of `env`: the shadowable set a subquery-expression
/// body's pattern may rebind. The one derivation of that classification —
/// [`bind`]'s shadow branch and the 42N66 rule read the same predicate.
pub(crate) fn shadowable_imports(env: &Env) -> std::collections::HashSet<String> {
    env.iter()
        .filter(|(_, binding)| binding.is_non_entity())
        .map(|(name, _)| name.clone())
        .collect()
}

/// The one undefined-variable check: `name` must already be bound in
/// `env`; the binding it resolves to is returned for callers that read it.
pub(crate) fn resolve_bound(env: &Env, name: &SmallName) -> Result<Binding> {
    env.get_name(name)
        .copied()
        .ok_or_else(|| name.with_str(Error::undefined_variable))
}

/// [`resolve_bound`] for callers that only need the name to be bound.
pub(crate) fn require_bound(env: &Env, name: &SmallName) -> Result<()> {
    resolve_bound(env, name).map(|_| ())
}

/// Whether a NEW pattern binding of `name` collides with the scope. A
/// shadowable *non-entity* import is *fresh* for a pattern binding (the
/// pattern rebinds it), so it does not count as already bound — the
/// binder's own answer, shared with the 42N66 rule so the two cannot
/// disagree. The kind gate stays here: callers hand over name sets that
/// are wider than the policy (the FOREACH scope hands over every outer
/// name), so the predicate is what keeps an entity binding unshadowable.
pub(crate) fn effectively_bound(
    env: &Env,
    shadowable: &std::collections::HashSet<String>,
    name: &SmallName,
) -> bool {
    match env.get_name(name) {
        None => false,
        Some(binding) => {
            !(name.with_str(|text| shadowable.contains(text)) && binding.is_non_entity())
        }
    }
}

pub(crate) type Env = HashMap<String, Binding>;

/// The Env's IR-name accessors: the binding environment stays String-keyed
/// (its `next_stage_scope` feeds come from the String-rendered output-name
/// computation), so IR names — `SmallName`, ADR-0509 stage 3 — reach it
/// through these four bridges. Reads are allocation-free (the inline arm
/// decodes on the stack); the insert bridge renders text per bound name,
/// exactly the allocation the pre-SmallName clone paid, and the one
/// remove bridge is the comprehension body's shadowed path variable.
/// The Env bridges, as a trait so the methods live beside the type
/// alias they serve without a wrapper struct.
pub(crate) trait EnvBridge {
    fn get_name(&self, name: &SmallName) -> Option<&Binding>;
    fn contains_name(&self, name: &SmallName) -> bool;
    /// Like [`HashMap::insert`]: the binding the name replaced, if any.
    fn insert_name(&mut self, name: SmallName, binding: Binding) -> Option<Binding>;
    /// Like [`HashMap::remove`]: the binding the name held, if any. The
    /// comprehension body's shadowed path variable is the one caller.
    fn remove_name(&mut self, name: &SmallName) -> Option<Binding>;
}

impl EnvBridge for HashMap<String, Binding> {
    fn remove_name(&mut self, name: &SmallName) -> Option<Binding> {
        name.with_str(|text| self.remove(text))
    }

    fn get_name(&self, name: &SmallName) -> Option<&Binding> {
        name.with_str(|text| self.get(text))
    }
    fn contains_name(&self, name: &SmallName) -> bool {
        name.with_str(|text| self.contains_key(text))
    }
    fn insert_name(&mut self, name: SmallName, binding: Binding) -> Option<Binding> {
        self.insert(name.to_string(), binding)
    }
}

/// The scope a `NEXT` stage starts from: the chain's inherited environment
/// and name order with the previous stage's exported columns added
/// (CIP-213 — an imported name stays visible in every statement of the
/// chain, a stage's own columns from the stage after it). Shared by the
/// planner's stage recursion and the validation driver's, so the seeding
/// rule has one spelling.
pub(crate) fn next_stage_scope(
    seed_env: &Env,
    seed_names: &[String],
    output_names: &[String],
) -> (Env, Vec<String>) {
    let mut env = seed_env.clone();
    let mut names = seed_names.to_vec();
    for name in output_names {
        env.insert(name.clone(), Binding::Value);
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    (env, names)
}

/// The one bare-variable projection rule: an item that is a bare
/// variable carries the variable's incoming binding to its output name —
/// `None` for every other item shape or an unbound variable.
/// [`projected_bindings`] (the WITH/RETURN continuation) and the
/// plan-cache hit veto's alias propagation both read it.
pub(crate) fn projected_item_binding(
    item: &Projection,
    index: usize,
    incoming: impl Fn(&SmallName) -> Option<Binding>,
) -> Option<(String, Binding)> {
    let Expr::Variable(v) = &item.expr else {
        return None;
    };
    Some((item.output_name(index), incoming(v)?))
}

/// The one pass-through rule a projection item over a VALUE-constant
/// name obeys: the constant's name survives a projection boundary only
/// as the bare variable it names — every other expression re-binds the
/// constant. [`refuse_value_const_rebind`] (the rule's refusal) and the
/// binding-kind readers consult it; each refusing caller keeps its own
/// site context, never a second copy of the rule.
pub(crate) fn value_const_passthrough(name: &str, expr: &Expr) -> bool {
    matches!(expr, Expr::Variable(v) if v == name)
}

/// The one spelling of the VALUE-constant rebind refusal a projection
/// item obeys: a name the scope's VALUE constants holds may be
/// re-exported only as the constant's own pass-through spelling
/// ([`value_const_passthrough`]) — every other expression over the name
/// silently re-spells the constant and is refused. The `WITH`
/// projection rule and the `NEXT`-tail rule read it, item for item;
/// `consts` is the constants' name set (the binding kinds live in the
/// caller's `env`, the one carrier).
pub(crate) fn refuse_value_const_rebind(
    consts: &std::collections::HashSet<String>,
    name: &str,
    expr: &Expr,
) -> Result<()> {
    if consts.contains(name) && !value_const_passthrough(name, expr) {
        return Err(Error::duplicate_variable(name));
    }
    Ok(())
}

/// The bindings a projection's non-`*` items re-bind, as one scope map —
/// the projection's own scope-continuation rule, read by both projection
/// checkers: a `WITH`'s post-clause scope and the `WITH`/`RETURN`
/// order-key environment (the incoming scope extended with this map). A
/// bare-variable item (aliased or not) keeps the variable's real
/// incoming binding — the alias names that variable's value, so a key
/// reading through either spelling sees the same kind — and every other
/// item carries its static shape when it has one ([`Binding::of_static_expr`])
/// and the unconstrained `Value` otherwise.
pub(crate) fn projected_bindings(env: &Env, items: &[Projection]) -> Env {
    let mut out = Env::new();
    for (i, item) in items.iter().enumerate() {
        if matches!(item.expr, Expr::Star) {
            continue;
        }
        let binding = match &item.expr {
            // Both projection checkers run `check_expr` over their items
            // against `env` before deriving this map, so a bare-variable
            // item is bound there.
            Expr::Variable(_) => {
                projected_item_binding(item, i, |v| env.get_name(v).copied())
                    .expect("projection items were validated in scope")
                    .1
            }
            other => Binding::of_static_expr(other).unwrap_or(Binding::Value),
        };
        out.insert(item.output_name(i), binding);
    }
    out
}

/// Bind one name. `shadowable` names the bindings a MATCH pattern may
/// *shadow* instead of colliding with — a subquery-expression body's
/// imported *non-entity* names, which the body's own pattern may rebind
/// (`EXISTS { (n) … }` where the enclosing scope bound `n` to a scalar).
/// CREATE/MERGE shadowing is [`bind_create_path`]'s own policy.
pub(crate) fn bind(
    env: &mut Env,
    name: &SmallName,
    kind: Binding,
    shadowable: &std::collections::HashSet<String>,
) -> Result<()> {
    // A path variable (`p = ...` or subpath `(p = ...)`) is always a fresh
    // declaration, never a reuse or shadow of an already-bound variable —
    // not even a non-entity or group variable imported into an expression
    // subquery (`MATCH (a)-[p]->+(b) WHERE EXISTS { ANY (p = ...) }`).
    if kind == Binding::Path && env.get_name(name).is_some() {
        return Err(name.with_str(Error::duplicate_variable));
    }
    // A shadowable non-entity import is a fresh binding inside this scope
    // ([`effectively_bound`]'s answer): the pattern's own declaration
    // replaces it for node/relationship variables. An unbound name is fresh
    // for the same reason.
    if !effectively_bound(env, shadowable, name) {
        env.insert_name(name.clone(), kind);
        return Ok(());
    }
    let prev = env
        .get_name(name)
        .copied()
        .expect("effectively_bound is true only for a bound name");
    match prev {
        prev if prev == kind => Ok(()),
        // A pre-bound list is the reuse shape of a var-length relationship
        // (`[rels*2]` over a projected list); the binding stays as it was.
        Binding::List if kind == Binding::Group => Ok(()),
        // The unconstrained `Value` — and the UNWIND/FOR element binding,
        // whose static kind only feeds the statically-non-map rules —
        // adopts any concrete kind.
        Binding::Value | Binding::Element(_) => {
            env.insert_name(name.clone(), kind);
            Ok(())
        }
        _ => Err(variable_type_conflict(name)),
    }
}

/// The one spelling of a reused-name type clash (`VariableTypeConflict`).
fn variable_type_conflict(name: &SmallName) -> Error {
    Error::syntax(format!(
        "VariableTypeConflict: `{name}` already bound to a different type"
    ))
}

pub(crate) fn bind_path(
    env: &mut Env,
    p: &PathPattern,
    shadowable: &std::collections::HashSet<String>,
) -> Result<()> {
    for (name, binding) in pattern_local_bindings(p) {
        bind(env, name, binding, shadowable)?;
    }
    Ok(())
}

/// The local variable bindings one pattern introduces, in declaration
/// order — the single classification table behind [`bind_path`]
/// (MATCH/CREATE patterns): a path name is a path, a node variable a
/// node, and a relationship variable a relationship — or a list when it is
/// var-length or inside a quantified path, whose subpath variable is a
/// list too. GPM `elements` are classified only for the pure element form
/// (legacy `nodes`/`rels` empty), the same shape `bind_path` binds.
pub(crate) fn pattern_local_bindings(p: &PathPattern) -> Vec<(&SmallName, Binding)> {
    let mut out = Vec::new();
    for name in p.path_names() {
        out.push((name, Binding::Path));
    }
    for n in &p.nodes {
        if let Some(v) = &n.variable {
            out.push((v, Binding::Node));
        }
    }
    for r in &p.rels {
        if let Some(v) = &r.variable {
            out.push((v, Binding::of_rel(r)));
        }
    }
    if p.nodes.is_empty() && p.rels.is_empty() {
        out.extend(collect_element_bindings(&p.elements));
    }
    out
}

/// The `elements` half of [`pattern_local_bindings`]: a node or
/// relationship inside a quantified path binds a list, and a
/// quantified subpath's own variable is a list.
fn collect_element_bindings(elements: &[PatternElement]) -> Vec<(&SmallName, Binding)> {
    let mut out = Vec::new();
    for element in elements {
        match element {
            PatternElement::Node(node) => {
                if let Some(name) = &node.variable {
                    out.push((name, Binding::Node));
                }
            }
            PatternElement::Relationship(rel) => {
                if let Some(name) = &rel.variable {
                    out.push((name, Binding::of_rel(rel)));
                }
            }
            PatternElement::Quantified(qpp) => {
                out.extend(
                    collect_element_bindings(&qpp.elements)
                        .into_iter()
                        .map(|(name, _)| (name, Binding::Group)),
                );
                if let Some(name) = &qpp.subpath_variable {
                    out.push((name, Binding::Group));
                }
            }
        }
    }
    out
}

/// Declare one CREATE-introduced binding. A shadowable name — one an
/// enclosing scope bound and a FOREACH body may rebind — is always fresh;
/// otherwise a name already in scope is a collision unless the caller's
/// shape rule says it is a *reuse* of the existing binding
/// (`may_reuse`), in which case the binding is left exactly as it was.
fn declare(
    env: &mut Env,
    name: &SmallName,
    kind: Binding,
    shadowable: &std::collections::HashSet<String>,
    may_reuse: bool,
) -> Result<()> {
    if name.with_str(|text| shadowable.contains(text)) {
        env.insert_name(name.clone(), kind);
        return Ok(());
    }
    if env.contains_name(name) {
        if may_reuse {
            return Ok(());
        }
        return Err(name.with_str(Error::duplicate_variable));
    }
    env.insert_name(name.clone(), kind);
    Ok(())
}

pub(crate) fn bind_create_path(
    env: &mut Env,
    p: &PathPattern,
    shadowable: &std::collections::HashSet<String>,
) -> Result<()> {
    if let Some(v) = &p.variable {
        declare(env, v, Binding::Path, shadowable, false)?;
    }
    // A plain variable node in a rel-bearing path (`(a)-[:R]->(b)` where the
    // pattern reuses an earlier element variable) is a reuse, not a
    // redeclaration; adding a label or a property spec makes it a
    // declaration again ([`PathPattern::node_reuses_binding`]).
    for n in &p.nodes {
        if let Some(v) = &n.variable {
            declare(env, v, Binding::Node, shadowable, p.node_reuses_binding(n))?;
        }
    }
    for r in &p.rels {
        if let Some(v) = &r.variable {
            declare(
                env,
                v,
                Binding::Rel,
                shadowable,
                r.types.is_empty() && r.properties.is_none(),
            )?;
        }
    }
    Ok(())
}
