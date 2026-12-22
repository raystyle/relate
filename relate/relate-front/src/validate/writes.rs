//! CREATE/MERGE write-pattern legality: exactly one relationship type,
//! directed relationships, no variable-length relationships or quantified
//! path patterns in writes, CIP-156 parameter property-map shorthand
//! (CREATE-only) and the CIP-156 dynamic label/type scope and quantifier
//! rules (the no-`$any()` half for SET/REMOVE label lists included).
//! The constant dynamic-operand check lives in [`super::dynamic`].

use crate::ident_hash::IdentHashSet;
use relate_model::{HasSpan, Span, Spanned};
use relate_names::SmallName;

use crate::ast::collect::{
    check_expr_vars_defined, has_relationship, pattern_of_expr, NameBinding,
};
use crate::ast::tree::walk_label_expr;
use relate_error::{EngineError, ErrorKind};
use relate_parser::{Clause, Expr, LabelExpr, PatternElement, PatternPath};

/// 42N59: declaring a name that is already bound is `VariableAlreadyBound`,
/// unless the enclosing scope admits shadowing it, or the use is a reference
/// to the existing entity. The one policy for the CREATE/MERGE pattern
/// binder, a `CALL … YIELD`/SHOW column binder and CIP-30's `REPORT
/// STATUS AS` (the last two pass `reference = false` and an empty shadow
/// exemption).
pub(crate) fn declare_new_name(
    name: &SmallName,
    bound: impl Fn(&SmallName) -> bool,
    shadowable: impl Fn(&SmallName) -> bool,
    reference: bool,
    at: Option<Span>,
) -> Result<(), EngineError> {
    if bound(name) && !shadowable(name) && !reference {
        return Err(name.with_str(EngineError::duplicate_variable).located(at));
    }
    Ok(())
}

/// Whether `var` re-declares an already-bound name the enclosing scope does
/// not admit shadowing — the CREATE/MERGE pattern binder's one redeclaration
/// predicate.
fn is_redeclared(
    var: &SmallName,
    bound_vars: &IdentHashSet<SmallName>,
    shadowable: &IdentHashSet<SmallName>,
) -> bool {
    bound_vars.contains(var) && !shadowable.contains(var)
}

/// 42N59 for a relationship variable that [`is_redeclared`].
fn reject_redeclared(
    var: &SmallName,
    bound_vars: &IdentHashSet<SmallName>,
    shadowable: &IdentHashSet<SmallName>,
    at: Option<Span>,
) -> Result<(), EngineError> {
    if is_redeclared(var, bound_vars, shadowable) {
        return Err(var.with_str(EngineError::duplicate_variable).located(at));
    }
    Ok(())
}

/// True if this relationship type spec is anything other than exactly one
/// plain type name -- used by the CREATE/MERGE "exactly one relationship
/// type" validation, which now must also reject GQL label-expression
/// operators (`|`, `&`, `!`, `%`), not just old-style multi-type pipe lists.
fn is_single_type(type_expr: &Option<Spanned<LabelExpr>>) -> bool {
    // A dynamic type atom's resolved count isn't known until runtime
    // (CIP-156) -- the exactly-one-type rule for CREATE/MERGE relationships
    // is enforced against the resolved name list instead (see
    // the executor's `eval::labels::resolve_write_labels`).
    if type_expr
        .as_deref()
        .is_some_and(LabelExpr::contains_dynamic)
    {
        return true;
    }
    matches!(
        type_expr
            .as_ref()
            .and_then(|e| e.as_label_list())
            .as_deref(),
        Some([_])
    )
}
/// Validate CREATE patterns for VariableAlreadyBound errors.
/// In CREATE, a node variable that is already bound must not introduce new labels
/// or properties — it can only be used as a reference. If it has labels or props,
/// that's an error. If it has neither and is bound, it's also VariableAlreadyBound
/// (you can't CREATE a node that's already bound).
pub(crate) fn validate_create_bindings(
    patterns: &[Spanned<PatternPath>],
    bound_vars: &IdentHashSet<SmallName>,
    shadowable: &IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    use relate_parser::Direction;
    // Track variables defined within THIS CREATE clause (across multiple paths)
    let mut create_node_vars: IdentHashSet<SmallName> = IdentHashSet::default();
    // Relationship variables this CREATE declares: a second declaration is
    // a redeclaration, reported here where it is written.
    let mut create_rel_vars: IdentHashSet<SmallName> = IdentHashSet::default();

    for path in patterns {
        for elem in &path.elements {
            match elem {
                PatternElement::Node(np) => {
                    if let Some(var) = &np.variable {
                        let declared_here = create_node_vars.contains(var);
                        // Even an already-bound node is legal as a bare
                        // reference endpoint beside a relationship — unless it
                        // introduces labels/properties ("re-creating" it).
                        let reference =
                            has_relationship(path) && !super::self_reference::declares_shape(np);
                        declare_new_name(
                            var,
                            |name| bound_vars.contains(name) || create_node_vars.contains(name),
                            // A name the enclosing scope bound (and this clause
                            // did not itself declare earlier) is shadowable: the
                            // CREATE declares a fresh binding for it. Inside a
                            // FOREACH body that is the loop's enclosing names; at
                            // top level the set is empty, so this is a no-op.
                            |name| shadowable.contains(name) && !declared_here,
                            reference,
                            np.variable_span.0,
                        )?;
                        create_node_vars.insert(var.clone());
                    }
                }
                PatternElement::Relationship(rp) => {
                    // A relationship variable that is already bound (e.g. from a
                    // preceding MATCH — Create2 [23] `MATCH ()-[r]->() CREATE
                    // ()-[r]->()`) is `VariableAlreadyBound`. This check runs
                    // before the single-type/direction checks because the
                    // already-bound diagnosis is the more specific (and
                    // openCypher-expected) one — a bound `r` reused with no type
                    // must report VariableAlreadyBound, not NoSingleRelationshipType.
                    // An enclosing name stays shadowable, so a FOREACH body may
                    // re-declare it.
                    if let Some(var) = &rp.variable {
                        reject_redeclared(var, bound_vars, shadowable, rp.variable_span.0)?;
                        if !create_rel_vars.insert(var.clone()) {
                            return Err(var
                                .with_str(EngineError::duplicate_variable)
                                .located(rp.variable_span.0));
                        }
                    }
                    // CREATE relationships must have exactly one type
                    if !is_single_type(&rp.type_expr) {
                        return Err(EngineError::semantic(
                            ErrorKind::NoSingleRelationshipType,
                            "CREATE relationships must have exactly one type".to_string(),
                        )
                        .located(rp.span()));
                    }
                    // CREATE relationships must have a direction (not undirected)
                    if rp.direction == Direction::Both {
                        return Err(EngineError::semantic(
                            ErrorKind::RequiresDirectedRelationship,
                            "CREATE relationships must have a direction".to_string(),
                        )
                        .located(rp.span()));
                    }
                    // CREATE relationships cannot be variable-length
                    if rp.is_variable_length() {
                        return Err(EngineError::semantic(
                            ErrorKind::CreatingVarLength,
                            "variable length relationships cannot be used in CREATE".to_string(),
                        )
                        .located(rp.span()));
                    }
                    // (The already-bound relationship-variable check now runs at
                    // the top of this arm, before the single-type check.)
                }
                PatternElement::Quantified(qpp) => {
                    return Err(EngineError::semantic(
                        ErrorKind::QuantifiedPathPatternNotSupported,
                        "quantified path patterns cannot be used in CREATE".to_string(),
                    )
                    .located(qpp.span()));
                }
            }
        }
    }
    Ok(())
}

/// The two write clauses whose patterns reject element predicates. The
/// variant is the single source of the diagnostic label and of whether the
/// element property values are scope-checked (CREATE's are, MERGE's are
/// not), so the two facts cannot drift apart. It is also the one
/// {Create, Merge} vocabulary the planner's write restrictions consume
/// (which clause's relationships must be directed) — the declared
/// planner→front dependency carries it, so the two layers never
/// re-declare the clause kind as a second enum or a boolean flag.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WriteClause {
    Create,
    Merge,
}

impl WriteClause {
    fn label(self) -> &'static str {
        match self {
            WriteClause::Create => "CREATE",
            WriteClause::Merge => "MERGE",
        }
    }

    fn checks_pattern_props(self) -> bool {
        matches!(self, WriteClause::Create)
    }
}

/// The CREATE/MERGE pattern-element walker: every element's pattern
/// predicate is rejected (the clause named in the message), a quantified
/// element is rejected outright, and the element's variable joins the
/// scope. The clause kind also decides whether the property values are
/// scope-checked. The scope-coupled CREATE/MERGE dispatch stays in
/// [`super::expressions`] (the DELETE precedent: the target admission
/// policy lives in its own concern module, the dispatch in `expressions`).
pub(crate) fn walk_write_elements(
    elements: &[PatternElement],
    clause: WriteClause,
    scope: &mut impl NameBinding,
) -> Result<(), EngineError> {
    for elem in elements {
        // One body over the shared element shape: the where-expression,
        // the property map and the variable are all a node and a
        // relationship element carry alike.
        let (where_expr, properties, variable) = match elem {
            PatternElement::Node(np) => {
                (np.where_expr.as_ref(), &np.properties, np.variable.as_ref())
            }
            PatternElement::Relationship(rp) => {
                (rp.where_expr.as_ref(), &rp.properties, rp.variable.as_ref())
            }
            PatternElement::Quantified(qpp) => {
                return Err(EngineError::semantic(
                    ErrorKind::QuantifiedPathPatternNotSupported,
                    format!(
                        "quantified path patterns cannot be used in {}",
                        clause.label()
                    ),
                )
                .located(qpp.span()));
            }
        };
        // Element-pattern WHERE (CIP-17) is scoped to matching only;
        // Neo4j rejects it in a write clause.
        if let Some(predicate) = where_expr {
            return Err(EngineError::semantic(
                ErrorKind::InvalidNodePatternPredicate,
                format!(
                    "node and relationship pattern predicates cannot be used in a {} clause",
                    clause.label()
                ),
            )
            .located(predicate.span()));
        }
        if clause.checks_pattern_props() {
            for val_expr in properties.exprs() {
                check_expr_vars_defined(val_expr, scope)?;
            }
        }
        if let Some(v) = variable {
            scope.bind_name(v.clone());
        }
    }
    Ok(())
}

/// CIP-156's `$paramName` whole-property-map pattern shorthand (e.g.
/// `CREATE (n:Label $props)`) is CREATE-only -- the parser accepts the
/// syntax generically for any pattern position, but Neo4j rejects it in
/// MATCH/MERGE patterns with `InvalidParameterUse` (TCK
/// `clauses/match/Match1.feature` scenario 6, `Match2.feature` scenario 8,
/// `clauses/merge/Merge1.feature` scenario 16) and in every
/// expression-embedded pattern the same way (a pattern predicate
/// `WHERE (a $props)-[:R]->(b)`, a pattern comprehension, a
/// `shortestPath()` argument -- live 2026.10: "Parameter maps cannot be
/// used in `MATCH` patterns").
///
/// The rule is split the way the traversal-bound pair is: this pass owns
/// the clause-borne patterns of one linear body (a MATCH's and a MERGE's
/// own pattern list -- not expressions), while
/// [`validate_expr_param_property_shorthand`] is the expression half the
/// battery's expression visitor calls on every expression node of every
/// clause at every depth. Nested bodies (`CALL { }`, `WHEN`/`ELSE`, UNION
/// arms, NEXT stages, expression-embedded subqueries) are covered by that
/// whole-tree walk.
pub fn validate_param_property_shorthand(clauses: &[Clause]) -> Result<(), EngineError> {
    for clause in clauses {
        match clause {
            Clause::Match(mc) => {
                for path in &mc.pattern {
                    check_no_param_property_shorthand_in_elements(&path.elements)?;
                }
            }
            Clause::Merge(mc) => {
                check_no_param_property_shorthand_in_elements(&mc.pattern.elements)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// The expression half of the CREATE-only whole-map shorthand rule: the
/// pattern an expression embeds -- a WHERE pattern predicate (the bare
/// spelling and the `exists()` argument), a pattern comprehension, a
/// `shortestPath()` argument -- is a MATCH pattern exactly like a MATCH
/// clause's own, so the shorthand is CREATE-only in all of them. Called
/// by the validation battery's expression visitor on every expression
/// node, so whatever boolean structure nests the predicate -- and
/// whatever clause position carries it -- is covered without a second
/// clause enumeration.
pub(crate) fn validate_expr_param_property_shorthand(expr: &Expr) -> Result<(), EngineError> {
    if let Some(pattern) = pattern_of_expr(expr) {
        check_no_param_property_shorthand_in_elements(&pattern.elements)?;
    }
    Ok(())
}

fn check_no_param_property_shorthand_in_elements(
    elements: &[PatternElement],
) -> Result<(), EngineError> {
    for elem in elements {
        let (properties, noun) = match elem {
            PatternElement::Node(np) => (&np.properties, "node"),
            PatternElement::Relationship(rp) => (&rp.properties, "relationship"),
            PatternElement::Quantified(qpp) => {
                check_no_param_property_shorthand_in_elements(&qpp.elements)?;
                continue;
            }
        };
        if let Some(param) = properties.param() {
            return Err(EngineError::semantic(
                ErrorKind::InvalidParameterUse,
                format!("a parameter may not be used as a {noun} predicate outside of CREATE"),
            )
            .located(param.span()));
        }
    }
    Ok(())
}
/// CIP-156: `$any(...)` is a MATCH-only disjunction quantifier for dynamic
/// label/type expressions -- Neo4j rejects it in CREATE/MERGE (GQLSTATUS
/// `42I55`) for both node labels and relationship types, since a
/// conjunction is required to unambiguously determine what to create.
/// `$(...)`/`$all(...)` remain allowed (checked at runtime by
/// the executor's `eval::labels::resolve_write_labels`); a SET/REMOVE
/// label specification rejects `$any()` here instead
/// ([`validate_set_remove_label_no_any`]).
pub(crate) fn validate_dynamic_label_no_any(
    patterns: &[Spanned<PatternPath>],
) -> Result<(), EngineError> {
    for path in patterns {
        for elem in &path.elements {
            let label_expr = match elem {
                PatternElement::Node(np) => &np.label_expr,
                PatternElement::Relationship(rp) => &rp.type_expr,
                PatternElement::Quantified(_) => continue,
            };
            if let Some(le) = label_expr {
                check_no_any_quantifier(le, CREATE_MERGE_NO_ANY, le.span())?;
            }
        }
    }
    Ok(())
}

/// The no-`$any()` leaf rule every write position shares; the shared
/// walker ([`walk_label_expr`]) owns the `Not`/`And`/`Or` fold, and
/// `message` is the position's one authored spelling.
fn check_no_any_quantifier(
    expr: &LabelExpr,
    message: &str,
    at: Option<Span>,
) -> Result<(), EngineError> {
    walk_label_expr(expr, &mut |le| match le {
        LabelExpr::Dynamic(d) if d.quantifier == relate_parser::DynamicLabelQuantifier::Any => Err(
            EngineError::semantic(ErrorKind::InvalidLabelExpression, message.to_string())
                .located(at),
        ),
        _ => Ok(()),
    })
}

/// The CREATE/MERGE pattern spelling of the no-`$any()` rule.
const CREATE_MERGE_NO_ANY: &str =
    "Dynamic labels/types using $any() are not allowed in CREATE/MERGE";

/// The SET/REMOVE label-list spelling, the text the executor's backstop
/// arm has always rendered.
const SET_REMOVE_NO_ANY: &str = "$any() is not allowed in SET/REMOVE";

/// The SET/REMOVE label-list half of the no-`$any()` rule (CIP-156:
/// `$any()` is MATCH-only; live 2026.10 rejects `SET n:$any([1])` at
/// parse time, 42I06, regardless of rows or matched data). The rule
/// fired per row in the executor's `resolve_write_labels` until the
/// null-target whole-RHS skip (REL8-2596) made a null-target row skip
/// the item's payload -- and with it the rejection, so a statically
/// invalid statement's outcome depended on matched data; the battery
/// owns the row-invariant rule now, and the executor's arm stays as the
/// backstop. Covers SET's items, MERGE's `ON CREATE`/`ON MATCH` items,
/// and REMOVE's items -- every label list that lowers into a write.
pub(crate) fn validate_set_remove_label_no_any(clauses: &[Clause]) -> Result<(), EngineError> {
    for clause in clauses {
        check_items_no_any(clause.set_items().map(relate_parser::SetItem::labels))?;
        if let Clause::Remove(rc) = clause {
            check_items_no_any(rc.items.iter().map(relate_parser::RemoveItem::labels))?;
        }
    }
    Ok(())
}

/// The item-list half of [`validate_set_remove_label_no_any`]: every
/// SET/REMOVE item's label list (a flat list by the parser's own
/// contract -- see `SetItem::labels`) carries the rule.
fn check_items_no_any<'a>(
    lists: impl IntoIterator<Item = &'a [LabelExpr]>,
) -> Result<(), EngineError> {
    for labels in lists {
        for label in labels {
            check_no_any_quantifier(label, SET_REMOVE_NO_ANY, None)?;
        }
    }
    Ok(())
}

/// CIP-156: a dynamic label/type expression (`$(...)`/`$all(...)`/`$any(...)`)
/// within a CREATE/MERGE clause cannot reference any variable that this
/// same clause itself creates -- unlike ordinary property values, which may
/// freely reference an earlier-created node/relationship of the same
/// clause. MATCH is exempt (its dynamic expressions are resolved against
/// already-bound rows with no such restriction -- see
/// `EvalContext::label_expr_matches`).
pub(crate) fn validate_dynamic_label_scope(
    patterns: &[Spanned<PatternPath>],
    bound_vars: &IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    let mut created_here: IdentHashSet<SmallName> = IdentHashSet::default();
    for path in patterns {
        for elem in &path.elements {
            let var = match elem {
                PatternElement::Node(np) => &np.variable,
                PatternElement::Relationship(rp) => &rp.variable,
                PatternElement::Quantified(_) => continue,
            };
            if let Some(v) = var {
                if !bound_vars.contains(v) {
                    created_here.insert(v.clone());
                }
            }
        }
    }
    if created_here.is_empty() {
        return Ok(());
    }
    for path in patterns {
        for elem in &path.elements {
            let label_expr = match elem {
                PatternElement::Node(np) => &np.label_expr,
                PatternElement::Relationship(rp) => &rp.type_expr,
                PatternElement::Quantified(_) => continue,
            };
            if let Some(le) = label_expr {
                super::self_reference::check_dynamic_label_scope(le, &created_here)?;
            }
        }
    }
    Ok(())
}

/// Validate MERGE pattern for VariableAlreadyBound errors.
pub(crate) fn validate_merge_bindings(
    pattern: &PatternPath,
    bound_vars: &IdentHashSet<SmallName>,
    shadowable: &IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    // Check if all node variables in the pattern are already bound
    // A MERGE with a fully-bound pattern is fine (it's matching)
    // But a MERGE with a node variable that is bound AND has new labels = error
    // Also check that relationship variables aren't already bound
    let has_rels = has_relationship(pattern);

    for elem in &pattern.elements {
        match elem {
            PatternElement::Node(np) => {
                if let Some(var) = &np.variable {
                    // An enclosing-scope name is shadowable in a FOREACH body:
                    // the MERGE declares a fresh binding for it (empty set at
                    // top level, so this is a no-op there).
                    // For MERGE, a bound node used as endpoint for relationships is ok
                    // But a bare MERGE (n) or MERGE (n:Label) where n is already bound is an error,
                    // and even with rels, introducing new labels/properties is an error
                    let introduces_shape = super::self_reference::declares_shape(np);
                    declare_new_name(
                        var,
                        |name| bound_vars.contains(name),
                        |name| shadowable.contains(name),
                        has_rels && !introduces_shape,
                        np.variable_span.0,
                    )?;
                }
            }
            PatternElement::Relationship(rp) => {
                if let Some(var) = &rp.variable {
                    reject_redeclared(var, bound_vars, shadowable, rp.variable_span.0)?;
                }
                // Check for variable-length relationships in MERGE
                if rp.is_variable_length() {
                    return Err(EngineError::semantic(
                        ErrorKind::CreatingVarLength,
                        "variable length relationships cannot be used in MERGE".to_string(),
                    )
                    .located(rp.span()));
                }
                // Check for missing/non-single relationship type in MERGE
                if !is_single_type(&rp.type_expr) {
                    return Err(EngineError::semantic(
                        ErrorKind::NoSingleRelationshipType,
                        "MERGE relationships must have exactly one type".to_string(),
                    )
                    .located(rp.span()));
                }
            }
            PatternElement::Quantified(qpp) => {
                return Err(EngineError::semantic(
                    ErrorKind::QuantifiedPathPatternNotSupported,
                    "quantified path patterns cannot be used in MERGE".to_string(),
                )
                .located(qpp.span()));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod set_remove_no_any_tests {
    use super::SET_REMOVE_NO_ANY;

    /// The no-`$any()` rule for SET/REMOVE label lists is
    /// row-independent (live 2026.10: a parse-time 42I06 rejection):
    /// a null-target row, a zero-row MATCH, a present target, and
    /// MERGE's two SET arms all reject identically — the outcome never
    /// depends on matched data (REL8-2596 round 2: the per-row home the
    /// executor kept made a null-target row skip the rejection with the
    /// item's payload).
    #[test]
    fn any_quantifier_in_set_remove_labels_is_rejected_regardless_of_rows() {
        for query in [
            "OPTIONAL MATCH (n:Person {name:'nobody'}) SET n:$any([1])",
            "MATCH (n:NoSuch) SET n:$any([1])",
            "CREATE (n:Person {name:'x'}) SET n:$any([1])",
            "MATCH (n:NoSuch) REMOVE n:$any([1])",
            "MERGE (n:Person {name:'x'}) ON CREATE SET n:$any([1])",
            "MERGE (n:Person {name:'x'}) ON MATCH SET n:$any([1])",
        ] {
            let error = super::super::parse_and_validate_tree(query).unwrap_err();
            assert!(
                error.contains(SET_REMOVE_NO_ANY),
                "{query}: expected {SET_REMOVE_NO_ANY:?} in {error}"
            );
        }
    }

    /// A runtime `$(...)` operand stays legal in a SET label list: the
    /// rule rejects the quantifier, not the dynamic feature.
    #[test]
    fn a_runtime_dynamic_label_atom_still_validates() {
        super::super::parse_and_validate_tree(
            "MATCH (h:Holder) MATCH (n:Thing) SET n:$(h.lbl) RETURN labels(n) AS ls",
        )
        .unwrap();
    }
}
