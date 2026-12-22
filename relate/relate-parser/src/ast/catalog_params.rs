//! The catalog/admin clause family's parameter references (REL8-1843):
//! the IR's `Clause::Catalog` retains the parser clause, and the IR
//! walk treats it as a leaf, so a parameter that appears only inside a
//! catalog/admin clause was invisible to the planner's ADR-0308
//! predicate (the admission gate and the 01N60 notice both read it).
//! [`catalog_parameter_names`] is the family's answer: every parameter
//! the clause references, from its expression slots (a `WHERE`, the
//! `SKIP`/`LIMIT`/`ORDER BY` page stages, the `SHOW/TERMINATE
//! TRANSACTIONS` id lists, the `OPTIONS` map values) and the
//! `OPTIONS $param` name form (a name, not an expression). The clause
//! match is exhaustive — a new parser variant is a compile error here,
//! so a consumer cannot drift from the parser shape.

use super::expr_children::ExprEdge;
use super::{Clause, Expr, ExprKind, OptionsForm, PageStage, Statement};

/// The clause's `OPTIONS` forms — the schema/graph-type family's own
/// slots, from the one exhaustive slot match. relate-front's
/// compile-time key check reads this; the catalog parameter walk reads
/// [`catalog_parameter_names`].
pub fn catalog_options_forms(clause: &Clause) -> Vec<&OptionsForm> {
    clause_expression_slots(clause).option_forms
}

/// Every parameter name `clause` references (`$name`), each once, in
/// the order of first appearance: the clause's expression slots walked
/// for `Parameter` leaves, plus the `OPTIONS $param` name form. A
/// non-catalog clause answers empty — the IR's own clauses carry their
/// expressions; only the retained parser clause of `Clause::Catalog`
/// needs this walk.
/// Called on the parser clause the IR's `Clause::Catalog` retains — the
/// call site (the planner's Catalog arm) holds that fact; the catalog
/// arms of the slot match are the family.
pub fn catalog_parameter_names(clause: &Clause) -> Vec<&str> {
    let mut names: Vec<&str> = Vec::new();
    clause_parameter_names(clause_expression_slots(clause), &mut names);
    names
}

/// One clause's parameters into the deduped list: the expression slots
/// walked for `Parameter` leaves, then the parameter names the
/// `OPTIONS $param` forms carry.
fn clause_parameter_names<'a>(slots: ClauseSlots<'a>, names: &mut Vec<&'a str>) {
    for expr in slots.exprs {
        walk_parameter_names(expr, names);
    }
    for name in slots.names {
        push_name(names, name);
    }
}

/// One clause's slots: the catalog family's own expressions (the IR's
/// `Catalog` leaf) plus the ordinary clauses' slots the catalog walk
/// meets inside a nested subquery (projections, a WHERE, an UNWIND
/// source). The match is exhaustive over [`Clause`]: a new parser
/// variant fails compilation here. The `OPTIONS` forms are partitioned
/// at the boundary: a literal map's values are expressions, the
/// `$param` form a name — neither consumer matches `OptionsForm`.
struct ClauseSlots<'a> {
    exprs: Vec<&'a Expr>,
    names: Vec<&'a str>,
    /// The raw `OPTIONS` forms — the front's compile-time key check
    /// reads them; consumers of the parameter walk never see them (the
    /// partition is [`options_slots`]').
    option_forms: Vec<&'a OptionsForm>,
}

// The Show-family slot list is one shape: the YIELD WHERE plus the
// page stages' expressions.
fn show_clause<'a>(where_expr: Option<&'a Expr>, stages: &'a [PageStage]) -> ClauseSlots<'a> {
    let mut exprs: Vec<&Expr> = Vec::new();
    if let Some(e) = where_expr {
        exprs.push(e);
    }
    for stage in stages {
        match stage {
            PageStage::OrderBy(items) => exprs.extend(items.iter().map(|i| &i.expr)),
            PageStage::Skip(e) | PageStage::Limit(e) => exprs.push(e),
        }
    }
    ClauseSlots {
        exprs,
        names: Vec::new(),
        option_forms: Vec::new(),
    }
}
// The OptionsForm partition, hoisted once: a literal map's values
// are expressions, the $param form a name.
fn options_slots(forms: Vec<&OptionsForm>) -> (Vec<&Expr>, Vec<&str>) {
    let mut exprs = Vec::new();
    let mut names = Vec::new();
    for form in forms {
        if let Some(entries) = form.literal() {
            exprs.extend(entries.iter().map(|(_, value)| value));
        }
        if let Some(name) = form.parameter() {
            names.push(name);
        }
    }
    (exprs, names)
}
fn empty<'a>() -> ClauseSlots<'a> {
    ClauseSlots {
        exprs: Vec::new(),
        names: Vec::new(),
        option_forms: Vec::new(),
    }
}
fn clause_expression_slots(clause: &Clause) -> ClauseSlots<'_> {
    use super::Clause as C;
    match clause {
        C::ShowDatabases(c) => show_clause(c.where_expr.as_ref(), &c.stages),
        C::ShowIndexes(c) => show_clause(c.where_expr.as_ref(), &c.stages),
        C::ShowConstraints(c) => show_clause(c.where_expr.as_ref(), &c.stages),
        C::ShowFunctions(c) => show_clause(c.where_expr.as_ref(), &c.stages),
        C::ShowProcedures(c) => show_clause(c.where_expr.as_ref(), &c.stages),
        C::ShowRoles(c) => show_clause(c.where_expr.as_ref(), &c.stages),
        C::ShowServers(c) => show_clause(c.where_expr.as_ref(), &c.stages),
        C::ShowUsers(c) => show_clause(c.where_expr.as_ref(), &c.stages),
        C::ShowSettings(c) => {
            let mut slots = show_clause(c.where_expr.as_ref(), &c.stages);
            if let Some(e) = &c.names {
                slots.exprs.push(e);
            }
            slots
        }
        C::ShowTransactions(c) => {
            // The id list precedes the YIELD in source order.
            let mut slots = show_clause(c.where_expr.as_ref(), &c.stages);
            slots.exprs.splice(0..0, c.ids.iter());
            slots
        }
        C::TerminateTransactions(c) => ClauseSlots {
            exprs: c.ids.iter().collect(),
            names: Vec::new(),
            option_forms: Vec::new(),
        },
        C::ShowCurrentGraphType(c) => show_clause(c.where_expr.as_ref(), &c.stages),
        C::ShowGraphType(_) => empty(),
        // The graph-type body stores its constraint specs verbatim
        // (CIP-180's worked example echoes `indexProvider` back) — the
        // standalone key rule does not read them.
        C::CreateGraphType(c) => {
            let forms = c.body.constraint_options();
            let (exprs, names) = options_slots(forms);
            ClauseSlots {
                exprs,
                names,
                option_forms: Vec::new(),
            }
        }
        // An inline body's constraint specs carry their OPTIONS; a named
        // reference is a name.
        // Same verbatim rule as CREATE GRAPH TYPE.
        C::AlterCurrentGraphType(c) => {
            let (exprs, names) = options_slots(match &c.node.target {
                super::AlterCurrentGraphTypeTarget::Body(body) => body.constraint_options(),
                super::AlterCurrentGraphTypeTarget::Named(_) => Vec::new(),
            });
            ClauseSlots {
                exprs,
                names,
                option_forms: Vec::new(),
            }
        }
        C::AlterDatabase(_) | C::DropConstraint(_) => empty(),
        C::CreateConstraint(c) => {
            let (exprs, names) = options_slots(vec![&c.options]);
            ClauseSlots {
                exprs,
                names,
                option_forms: vec![&c.options],
            }
        }
        // The named index forms read the key rule; the legacy
        // range/lookup forms admit `indexProvider` (REL8-1843; the
        // corpus's index setups carry it) — the check reads the named
        // forms only.
        C::CreateIndex(c) => {
            let (exprs, names) = options_slots(vec![&c.options]);
            ClauseSlots {
                exprs,
                names,
                option_forms: vec![&c.options],
            }
        }
        C::DropIndex(_) => empty(),
        // The ordinary clauses' own expression slots — the subset the
        // catalog walk meets only inside a nested subquery.
        C::With(c) => {
            let c = &c.node;
            ClauseSlots {
                option_forms: Vec::new(),
                exprs: c
                    .items
                    .iter()
                    .map(|i| &i.expr)
                    .chain(c.where_expr.iter())
                    .chain(c.order_by.iter().map(|i| &i.expr))
                    .chain(c.skip.iter())
                    .chain(c.limit.iter())
                    .collect(),
                names: Vec::new(),
            }
        }
        C::Return(c) => {
            let c = &c.node;
            ClauseSlots {
                option_forms: Vec::new(),
                exprs: c
                    .items
                    .iter()
                    .map(|i| &i.expr)
                    .chain(c.order_by.iter().map(|i| &i.expr))
                    .chain(c.skip.iter())
                    .chain(c.limit.iter())
                    .collect(),
                names: Vec::new(),
            }
        }
        C::Unwind(c) => ClauseSlots {
            exprs: vec![&c.node.expr],
            names: Vec::new(),
            option_forms: Vec::new(),
        },
        C::Match(c) => {
            // The pattern slots precede the clause's own WHERE.
            let mut exprs: Vec<&Expr> = Vec::new();
            for path in &c.node.pattern {
                super::pattern_exprs(&path.node, &mut exprs);
            }
            exprs.extend(c.node.where_expr.iter());
            ClauseSlots {
                exprs,
                names: Vec::new(),
                option_forms: Vec::new(),
            }
        }
        // The remaining ordinary clauses carry no parameter-bearing
        // slots this walk reads (patterns are the IR walk's; a nested
        // statement is the subquery edge's).
        // The nested-body clauses carry their bodies' statements; the
        // slot list is the body's, not the clause's.
        C::CallSubquery(c) => {
            let mut slots = empty();
            statement_slots(&c.node.statement, &mut slots);
            slots
        }
        C::Foreach(c) => {
            let mut slots = empty();
            slots.exprs.push(&c.node.list_expr);
            for clause in &c.node.clauses {
                let inner = clause_expression_slots(clause);
                slots.exprs.extend(inner.exprs);
                slots.names.extend(inner.names);
            }
            slots
        }
        C::Conditional(c) => {
            let mut slots = empty();
            for branch in &c.node.branches {
                slots.exprs.push(&branch.predicate);
                statement_slots(&branch.body, &mut slots);
            }
            if let Some(else_body) = &c.node.else_body {
                statement_slots(else_body, &mut slots);
            }
            slots
        }
        C::CallProcedure(c) => {
            let mut slots = empty();
            slots.exprs.extend(c.node.args.iter());
            slots.exprs.extend(c.node.where_expr.iter());
            slots
        }
        C::Create(_)
        | C::Merge(_)
        | C::Delete(_)
        | C::Set(_)
        | C::Remove(_)
        | C::LoadCSV(_)
        | C::Use(_)
        | C::Finish(_)
        | C::StandaloneOrderBy(_) => empty(),
    }
}

/// The `Parameter` leaves of one expression, in source order, through
/// the parser's own edge table ([`Expr::try_for_each_edge`]). A nested
/// statement's clauses are walked with the same split
/// ([`walk_statement_parameters`]).
fn walk_parameter_names<'a>(expr: &'a Expr, names: &mut Vec<&'a str>) {
    // Visit order is the edge table's arrival order: recurse per edge.
    if let ExprKind::Parameter(name) = &expr.kind {
        push_name(names, name);
    }
    expr.try_for_each_edge(|edge| {
        match edge {
            ExprEdge::Expr(child) => walk_parameter_names(child, names),
            ExprEdge::Pattern(path) => {
                let mut slots = Vec::new();
                super::pattern_exprs(&path.node, &mut slots);
                for e in slots {
                    walk_parameter_names(e, names);
                }
            }
            ExprEdge::Subquery(statement) => walk_statement_parameters(statement, names),
            // A dynamic label's `$(expr)`/`$all(expr)`/`$any(expr)`
            // holds a runtime expression (CIP-249/156/221) — it can be
            // a parameter.
            ExprEdge::Label(label) => {
                if let super::LabelExpr::Dynamic(dyn_label) = label {
                    walk_parameter_names(&dyn_label.expr, names);
                }
            }
        }
        Ok::<(), std::convert::Infallible>(())
    })
    .expect("infallible");
}

/// A statement's slots into `slots` — the one statement descent: VALUE
/// definitions, the clauses' slots, UNION parts, NEXT stages.
/// [`walk_statement_parameters`] drains it into names.
fn statement_slots<'a>(statement: &'a Statement, slots: &mut ClauseSlots<'a>) {
    for def in statement.all_value_defs() {
        for binding in &def.bindings {
            slots.exprs.push(&binding.expr);
        }
    }
    for clause in &statement.clauses {
        let inner = clause_expression_slots(clause);
        slots.exprs.extend(inner.exprs);
        slots.names.extend(inner.names);
    }
    if let Some(union) = &statement.union {
        statement_slots(&union.statement, slots);
    }
    if let Some(next) = &statement.next {
        statement_slots(next, slots);
    }
}

/// A statement's parameters into the deduped list: the slots, drained.
fn walk_statement_parameters<'a>(statement: &'a Statement, names: &mut Vec<&'a str>) {
    let mut slots = ClauseSlots {
        exprs: Vec::new(),
        names: Vec::new(),
        option_forms: Vec::new(),
    };
    statement_slots(statement, &mut slots);
    clause_parameter_names(slots, names);
}

/// One name into the deduped list. (The IR's `push_unique` is the
/// spelling; the parser is below it — this is its own three lines.)
fn push_name<'a>(names: &mut Vec<&'a str>, name: &'a str) {
    if !names.contains(&name) {
        names.push(name);
    }
}

#[cfg(test)]
mod tests {
    use super::catalog_parameter_names;
    use crate::parse;

    fn names(cypher: &str) -> Vec<String> {
        let statement = parse(cypher).unwrap();
        statement
            .clauses
            .iter()
            .flat_map(|c| catalog_parameter_names(c).into_iter().map(str::to_string))
            .collect()
    }

    #[test]
    fn a_yield_where_parameter_is_found() {
        assert_eq!(
            names("SHOW DATABASES YIELD name WHERE name = $p"),
            vec!["p"]
        );
    }

    #[test]
    fn the_page_stage_and_id_list_parameters_are_found() {
        assert_eq!(
            names("SHOW TRANSACTIONS $a YIELD name SKIP $b LIMIT $c"),
            vec!["a", "b", "c"]
        );
        assert_eq!(names("TERMINATE TRANSACTIONS $t"), vec!["t"]);
    }

    #[test]
    fn the_options_parameter_and_map_values_are_found() {
        assert_eq!(
            names("CREATE INDEX i FOR (n:L) ON (n.x) OPTIONS $p"),
            vec!["p"]
        );
        assert_eq!(
            names("CREATE CONSTRAINT c FOR (n:L) REQUIRE n.x IS UNIQUE OPTIONS {indexConfig: $q}"),
            vec!["q"]
        );
    }

    #[test]
    fn an_alter_body_options_parameter_is_found() {
        assert_eq!(
            names("ALTER CURRENT GRAPH TYPE ADD { CONSTRAINT c FOR (n:L) REQUIRE n.x IS UNIQUE OPTIONS $p }"),
            vec!["p"]
        );
    }

    #[test]
    fn a_dynamic_label_parameter_in_a_subquery_is_found() {
        assert_eq!(
            names(
                "SHOW DATABASES YIELD name WHERE EXISTS { MATCH (n:$($p)) RETURN n } RETURN name"
            ),
            vec!["p"]
        );
    }

    #[test]
    fn first_appearance_is_source_order() {
        // Two parameters in one WHERE, left to right.
        assert_eq!(
            names("SHOW DATABASES YIELD name WHERE name = $a OR name = $b"),
            vec!["a", "b"]
        );
    }

    #[test]
    fn a_value_definition_parameter_in_a_subquery_is_found() {
        assert_eq!(
            names("SHOW DATABASES YIELD name WHERE EXISTS { VALUE x = $p MATCH (n) WHERE n.name = x RETURN n } RETURN name"),
            vec!["p"]
        );
    }

    #[test]
    fn a_pattern_payload_parameter_in_a_subquery_is_found() {
        assert_eq!(
            names(
                "SHOW DATABASES YIELD name WHERE EXISTS { MATCH (n {x: $p}) RETURN n } RETURN name"
            ),
            vec!["p"]
        );
        // The element predicate (CIP-17/18) and the $param whole-map form.
        assert_eq!(
            names(
                "SHOW DATABASES YIELD name WHERE EXISTS { MATCH (n WHERE n.x = $p) RETURN n } RETURN name"
            ),
            vec!["p"]
        );
        assert_eq!(
            names("SHOW DATABASES YIELD name WHERE EXISTS { MATCH (n $p) RETURN n } RETURN name"),
            vec!["p"]
        );
    }

    #[test]
    fn a_page_stage_parameter_in_a_subquery_is_found() {
        assert_eq!(
            names(
                "SHOW DATABASES YIELD name WHERE EXISTS { MATCH (n) RETURN n SKIP $p } RETURN name"
            ),
            vec!["p"]
        );
    }

    #[test]
    fn a_call_subquery_body_parameter_in_a_subquery_is_found() {
        assert_eq!(
            names("SHOW DATABASES YIELD name WHERE EXISTS { CALL { RETURN $p AS x } RETURN name } RETURN name"),
            vec!["p"]
        );
    }

    #[test]
    fn a_nested_dynamic_label_parameter_is_found() {
        assert_eq!(
            names(
                "SHOW DATABASES YIELD name WHERE EXISTS { MATCH (n:A&$($p)) RETURN n } RETURN name"
            ),
            vec!["p"]
        );
    }

    #[test]
    fn a_call_procedure_argument_in_a_subquery_is_found() {
        assert_eq!(
            names(
                "SHOW DATABASES YIELD name WHERE EXISTS { CALL db.labels($p) YIELD label RETURN label } RETURN name"
            ),
            vec!["p"]
        );
    }

    #[test]
    fn a_nested_subquery_parameter_is_found() {
        assert_eq!(
            names("SHOW DATABASES YIELD name WHERE EXISTS { MATCH (n) WHERE n.x = $p RETURN n } RETURN name"),
            vec!["p"]
        );
    }
}
