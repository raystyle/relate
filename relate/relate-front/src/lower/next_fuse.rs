//! REL8-2651: a `NEXT` boundary whose stage ends in `RETURN` is a `WITH`.
//!
//! `stmt1 RETURN items NEXT stmt2` hands stmt2 exactly the rows and columns
//! `stmt1 WITH items stmt2` does, so the two lower to one clause list and
//! take the streaming projection path (ADR-0555) instead of a separate
//! stage that holds its rows and clones them into the next stage's seeds.
//! Stages that cannot fuse keep their own stage: a UNION on either side
//! (the parts share one seed bag), a stage that ends without a `RETURN`
//! or row-producing `WHEN`/`ELSE` (the ADR-0287 unit-output seeding), or a
//! next stage opening on `USE` (which must open a statement).

use relate_ir as mdb;

/// Fuse every fusable boundary of `query`'s `NEXT` chain. The tail is
/// fused first, so one pass at the head suffices and a boundary that cannot
/// fuse never hides a fusable one behind it.
pub(super) fn fuse_next_returns(mut query: mdb::Query) -> mdb::Query {
    if let Some(next) = query.next.take() {
        query.next = Some(Box::new(fuse_next_returns(*next)));
    }
    fuse_one(&mut query);
    query
}

/// Whether the boundary from a query (its `parts` and statement-level
/// `value_defs`) to its `next` stage fuses: one part each side,
/// the stage ends in a `RETURN` (or a row-producing `WHEN`/`ELSE`) whose
/// every column is named by the `WITH` rules (an alias, or a canonical name —
/// a bare variable or map projection), and the next stage does not open on
/// `USE`. An unaliased expression stays a stage boundary, so the planner's
/// NEXT-tail refusal ("expression in RETURN followed by NEXT must use AS")
/// still fires on it.
fn boundary_is_fusable(
    parts: &[mdb::SingleQuery],
    value_defs: &[mdb::ValueClause],
    next: &mdb::Query,
) -> bool {
    let [part] = parts else {
        return false;
    };
    let [next_part] = next.parts.as_slice() else {
        return false;
    };
    // The VALUE-isolation rule of the boundary, one spelling over both
    // sides: a brace-isolated list on either side's part, or a
    // statement-level list opening the next stage, keeps the stage (the
    // definitions scope over their own statement; a fused `WITH` cannot
    // carry them). This side's statement-level list does not: it scopes
    // over the whole NEXT chain, so the fused clauses stay inside it.
    if !part.value_defs.is_empty()
        || !next.value_defs.is_empty()
        || !next_part.value_defs.is_empty()
    {
        return false;
    }
    let next_opens_clean = !matches!(next_part.clauses.first(), Some(mdb::Clause::Use { .. }));
    if !next_opens_clean {
        return false;
    }
    match part.clauses.last() {
        Some(mdb::Clause::Return { items, .. }) => items_all_named(items),
        Some(mdb::Clause::Conditional {
            branches,
            else_query,
        }) => {
            // Statement-level VALUE definitions check NEXT-tail rebinding
            // across stage boundaries (GQL VALUE rule 2), so keep the boundary
            // when `query.value_defs` is non-empty.
            if !value_defs.is_empty() {
                return false;
            }
            // Only row-producing conditionals with named terminal returns fuse
            // into the following stage; unit-output conditionals keep their
            // ADR-0287 stage boundary so they seed one row.
            let mut has_any = false;
            for (_, body) in branches {
                has_any = true;
                if !conditional_branch_fusable_to_next(body) {
                    return false;
                }
            }
            if let Some(body) = else_query.as_deref() {
                if !conditional_branch_fusable_to_next(body) {
                    return false;
                }
            }
            has_any
        }
        _ => false,
    }
}

fn items_all_named(items: &[mdb::Projection]) -> bool {
    items.iter().all(|item| {
        !matches!(item.expr, mdb::Expr::Star)
            && (item.alias.is_some() || mdb::canonical_name(&item.expr).is_some())
    })
}

fn conditional_branch_fusable_to_next(body: &mdb::Query) -> bool {
    let final_stage = body.final_stage();
    if final_stage.parts.is_empty() {
        return false;
    }
    final_stage.parts.iter().all(|p| match p.clauses.last() {
        Some(mdb::Clause::Return { items, .. }) => items_all_named(items),
        Some(mdb::Clause::Conditional {
            branches,
            else_query,
        }) => {
            !branches.is_empty()
                && branches
                    .iter()
                    .all(|(_, b)| conditional_branch_fusable_to_next(b))
                && else_query
                    .as_deref()
                    .is_none_or(conditional_branch_fusable_to_next)
        }
        _ => false,
    })
}

/// Fuse `query`'s next stage into its one part when the boundary is
/// fusable; `false` (and `query` untouched) otherwise.
fn fuse_one(query: &mut mdb::Query) -> bool {
    // `take_if` takes the next stage only when the boundary fuses, so the
    // stage the fusion consumes is the one the check saw.
    let Some(mut next) = query
        .next
        .take_if(|next| boundary_is_fusable(&query.parts, &query.value_defs, next))
    else {
        return false;
    };
    let part = &mut query.parts[0];
    if let Some(mdb::Clause::Return {
        distinct,
        group_by,
        items,
        order,
        skip,
        limit,
    }) = part
        .clauses
        .pop_if(|c| matches!(c, mdb::Clause::Return { .. }))
    {
        part.clauses.push(mdb::Clause::With {
            distinct,
            group_by,
            items,
            order,
            skip,
            where_clause: None,
            limit,
            origin: mdb::WithOrigin::Explicit,
        });
    }
    part.clauses.extend(next.parts.remove(0).clauses);
    query.next = next.next.take();
    true
}

#[cfg(test)]
mod tests {
    use relate_ir as mdb;

    use crate::parse_and_lower;

    fn lowered(cypher: &str) -> mdb::Query {
        parse_and_lower(cypher).unwrap()
    }

    fn clause_kinds(part: &mdb::SingleQuery) -> Vec<&'static str> {
        part.clauses
            .iter()
            .map(|c| match c {
                mdb::Clause::With { .. } => "with",
                mdb::Clause::Return { .. } => "return",
                mdb::Clause::Match { .. } => "match",
                _ => "other",
            })
            .collect()
    }

    #[test]
    fn a_returning_stage_fuses_into_a_with() {
        let q = lowered("MATCH (a) RETURN a, a.x AS x NEXT RETURN count(*) AS n");
        assert!(q.next.is_none());
        assert_eq!(clause_kinds(&q.parts[0]), ["match", "with", "return"]);
        let mdb::Clause::With { items, .. } = &q.parts[0].clauses[1] else {
            panic!("the boundary is a WITH");
        };
        // A bare variable keeps its canonical name; nothing is fabricated.
        let aliases: Vec<_> = items
            .iter()
            .map(|i| i.alias.as_ref().map(|a| a.to_string()))
            .collect();
        assert_eq!(aliases, [None, Some("x".to_string())]);
    }

    #[test]
    fn a_chain_fuses_front_to_back() {
        let q = lowered("RETURN 1 AS a NEXT RETURN a + 1 AS b NEXT RETURN b + 1 AS c");
        assert!(q.next.is_none());
        assert_eq!(clause_kinds(&q.parts[0]), ["with", "with", "return"]);
    }

    #[test]
    fn a_boundary_that_cannot_fuse_does_not_hide_a_later_one() {
        let q =
            lowered("RETURN 1 AS a UNION ALL RETURN 2 AS a NEXT RETURN a AS b NEXT RETURN b AS c");
        let next = q.next.as_ref().expect("the UNION boundary stays a stage");
        assert!(next.next.is_none(), "the later boundary fused");
        assert_eq!(clause_kinds(&next.parts[0]), ["with", "return"]);
    }

    #[test]
    fn a_stage_that_cannot_fuse_keeps_its_boundary() {
        for cypher in [
            // UNION on the left or right shares the seed bag across parts.
            "RETURN 1 AS a UNION ALL RETURN 2 AS a NEXT RETURN a AS b",
            "RETURN 1 AS a NEXT RETURN a AS b UNION ALL RETURN 2 AS b",
            // `RETURN *` keeps the planner's empty-scope refusal.
            "RETURN * NEXT RETURN 1 AS x",
            // An unaliased expression stays a stage, so the planner's
            // NEXT-tail refusal still applies to it.
            "MATCH (a) RETURN a.x NEXT RETURN 1 AS n",
            // No RETURN: the ADR-0287 unit-output seeding owns the boundary.
            "CREATE (n:N) NEXT MATCH (m) RETURN m",
            // A `USE` must be the first clause of its statement.
            "RETURN 1 AS a NEXT USE neo4j RETURN a AS b",
            // A unit-output conditional keeps its ADR-0287 stage boundary so
            // it seeds one row into the following NEXT stage.
            "WHEN true THEN CREATE (:B) NEXT RETURN 1 AS x",
            // Braced VALUE definitions isolate their stage from fusion.
            "{ VALUE x = 1 RETURN 2 AS a } NEXT RETURN a",
            "RETURN 2 AS a NEXT { VALUE y = 3 RETURN a + y AS b }",
        ] {
            assert!(lowered(cypher).next.is_some(), "{cypher}");
        }
    }

    #[test]
    fn row_producing_conditional_fuses_both_next_boundaries() {
        let q = lowered(
            "UNWIND range(1, 5) AS i RETURN i NEXT \
             WHEN i % 2 = 0 THEN RETURN i AS x ELSE RETURN -i AS x \
             NEXT RETURN count(*) AS c",
        );
        assert!(q.next.is_none());
        assert_eq!(
            clause_kinds(&q.parts[0]),
            ["other", "with", "other", "return"]
        );
    }

    #[test]
    fn procedure_level_value_keeps_next_stage_fusable() {
        let q = lowered("VALUE x = 1 RETURN 2 AS a NEXT RETURN a + x AS y");
        assert!(q.next.is_none());
        assert_eq!(q.value_defs.len(), 1);
        assert_eq!(clause_kinds(&q.parts[0]), ["with", "return"]);
    }
}
