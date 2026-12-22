//! Index and constraint DDL (`CREATE`/`DROP INDEX`/`CONSTRAINT`).

use std::collections::BTreeMap;

use relate_catalog::{derived_install_disposition, ConstraintDef, RuleDisposition};
use relate_core::{Error, Result, Value};
use relate_ir::DropIndexTarget;
use relate_names::SmallName;

use crate::overlay::ExecGraph;
use crate::redo::{backing_constraint_by_name, IndexDetailSpec, RedoOp};

use super::schema_conflict::{index_conflict_gate, Gate, IndexFacts};

pub(crate) fn default_index_name(label: &str, property: &str) -> String {
    format!("{label}_{property}")
}

/// Create the range backing index of an index-backed (`unique`/`key`)
/// constraint: the index shares the constraint's name and label and
/// encodes the first constrained property with the shared legacy encoder.
/// The pair itself — the row and its seek-postings detail — is
/// [`crate::redo::constraint_backing_pair`], the one construction the
/// derived-migration install shares and the caller builds before the
/// constraint's def moves into its row; this fn owns the DDL half only: the
/// detail push through [`push_index_detail`] and the encoded
/// `CreateIndex` redo. A relationship constraint's backing detail
/// records the flag truthfully (SHOW INDEXES reports it as a
/// relationship index), while `covered_pairs` — the postings machinery
/// being node-only today — yields no pairs for it, so nothing is
/// materialized.
pub(crate) fn create_constraint_backing_index(
    graph: &ExecGraph<'_>,
    (row, detail): (relate_catalog::IndexDef, crate::redo::IndexDetailSpec),
) -> Result<()> {
    // The catalog detail is what materializes the backing index's seek
    // postings (`RedoOp::CatalogIndexDetail` → `materialize_detail` — the
    // same path `exec_create_index` takes through
    // [`push_index_detail`]). Without it the constraint's backing
    // index is a catalog ghost: SHOW INDEXES lists it, but every equality
    // lookup on the constrained property label-scans instead of seeking —
    // the LABS-328 quadratic merge/match. The encoded `CreateIndex` redo
    // below keeps the catalog's `IndexDef` (whose property consumers split
    // back via `split_legacy_property_encoding`).
    push_index_detail(graph, &row.name, detail, &BTreeMap::new());
    // The constraint's backing index is part of the constraint, so it is
    // not counted in `QueryStats::indexes_added` (ADR-0309) — the branch's
    // `create_backing_index` call, kept beside main's LABS-328 detail push.
    graph.create_backing_index(row.name, row.label, row.property)
}

/// The one construction of the `CatalogIndexDetail` redo — the push that
/// puts the index's seek postings into the floor (ADR-0202) and
/// materializes them at commit. `CREATE INDEX` (both spellings) and the
/// index-backed constraints' backing indexes all record their detail
/// through this one place; `options` is the resolved `OPTIONS` map.
/// The `CatalogIndexDetail` op's one construction — the DDL push and
/// the committed open tail ([`crate::exec::ddl_options::
/// committed_catalog_ops`]) both build it here, so a change to the
/// detail's shape or its options encoding reaches every producer.
pub(crate) fn index_detail_op(
    name: &str,
    detail: IndexDetailSpec,
    options: &BTreeMap<String, Value>,
) -> RedoOp {
    RedoOp::CatalogIndexDetail {
        name: name.to_string(),
        detail,
        options: crate::redo::props_json(options),
    }
}

pub(crate) fn push_index_detail(
    graph: &ExecGraph<'_>,
    name: &str,
    detail: IndexDetailSpec,
    options: &BTreeMap<String, Value>,
) {
    graph.push_catalog_redo(index_detail_op(name, detail, options));
}

pub(crate) fn exec_create_index(
    graph: &ExecGraph<'_>,
    name: Option<&str>,
    if_not_exists: bool,
    label: &SmallName,
    property: &SmallName,
) -> Result<()> {
    // The catalog's String domain crossing, once per name: the index name
    // (a catalog identifier, never the front-end name representation) and
    // the label/property renders every catalog-facing consumer below reads.
    let label_text = label.to_string();
    let property_text = property.to_string();
    let name = name
        .map(str::to_string)
        .unwrap_or_else(|| default_index_name(&label_text, &property_text));
    // The conflict family is one policy: the same named gate the catalog
    // `CREATE INDEX` handler calls, fed this path's facts -- a node-only,
    // single-label RANGE index. Delegating (rather than carrying a second
    // ladder of rungs) is what keeps the two spellings' verdicts from
    // drifting on duplicate names, equivalent schemas, and serving pairs.
    let facts = IndexFacts::legacy_range(
        name,
        label_text.clone(),
        property_text.clone(),
        if_not_exists,
    );
    if matches!(index_conflict_gate(graph, &facts)?, Gate::Skip(_)) {
        return Ok(());
    }
    // The IR path is the single-label range index. Record the same detail the
    // catalog path records for TEXT and POINT, so the range posting is in
    // the floor (ADR-0202) and drop removes it by name.
    push_index_detail(graph, &facts.name, facts.to_detail(), &BTreeMap::new());
    graph.create_named_index(facts.name.clone(), label_text, property_text)
}

/// One `DROP` target in the form its caller holds it: the IR path's name or
/// legacy schema, or a parsed clause's resolved name.
#[derive(Clone, Copy)]
pub(crate) enum SchemaTarget<'a> {
    IndexName(&'a str),
    IndexSchema { label: &'a str, property: &'a str },
    ConstraintName(&'a str),
}

/// The one DROP-target existence rule: the catalog name the target resolves
/// to, or `None`. `exec_drop_index`, the parsed-clause `00NA1` note and the
/// legacy IR note all read this, never a second probe spelling.
pub(crate) fn drop_target_exists(
    graph: &ExecGraph<'_>,
    target: SchemaTarget<'_>,
) -> Option<String> {
    match target {
        SchemaTarget::IndexName(name) => graph.named_index(name).map(|def| def.name),
        SchemaTarget::IndexSchema { label, property } => graph
            .named_index_by_schema(label, property)
            .map(|def| def.name),
        SchemaTarget::ConstraintName(name) => graph.named_constraint(name).map(|def| def.name),
    }
}

pub(crate) fn exec_drop_index(
    graph: &ExecGraph<'_>,
    if_exists: bool,
    target: &DropIndexTarget,
) -> Result<()> {
    // One existence decision, and a resolved name when it holds.
    let resolved = match target {
        DropIndexTarget::Name(name) => drop_target_exists(graph, SchemaTarget::IndexName(name)),
        DropIndexTarget::Schema { label, property } => {
            // Text render: the catalog target speaks String.
            label.with_str(|label_text| {
                property.with_str(|property_text| {
                    drop_target_exists(
                        graph,
                        SchemaTarget::IndexSchema {
                            label: label_text,
                            property: property_text,
                        },
                    )
                })
            })
        }
    };
    let Some(name) = resolved else {
        return if if_exists {
            Ok(())
        } else {
            // The error text is built only on this miss path.
            Err(Error::semantic(match target {
                DropIndexTarget::Name(name) => no_such_index_text(name),
                DropIndexTarget::Schema { label, property } => {
                    format!("NoSuchIndex: (:{label} {{{property}}})")
                }
            }))
        };
    };
    // A constraint's backing index is part of the constraint: it cannot be
    // dropped on its own (`DROP CONSTRAINT` owns its lifecycle). `IF EXISTS`
    // does not change that.
    let constraints = graph.named_constraints();
    if backing_constraint_by_name(&name, &constraints).is_some() {
        return Err(Error::execution(format!(
            "Unable to drop '{name}': the index belongs to a constraint."
        )));
    }
    graph.drop_named_index(name)
}

/// The one creation half of both constraint paths: install the named
/// constraint, push the derived theater record the statement path carries
/// (between the constraint row and its backing index), and, when the kind is
/// index-backed, its range backing index (an index already holding the name
/// is left alone). `CREATE CONSTRAINT` reaches it through the
/// `Clause::Catalog` passthrough's catalog handler;
/// [`sync_derived_constraints`] calls it directly with no derived record.
pub(crate) fn create_constraint_core(
    graph: &ExecGraph<'_>,
    def: ConstraintDef,
    derived: Option<relate_model::Constraint>,
) -> Result<()> {
    let name = def.name.clone();
    // The backing pair reads the def's fields, so it is built before the
    // def moves into its row.
    let backing = crate::redo::constraint_backing_pair(&def)?;
    graph.create_named_constraint(def)?;
    if let Some(constraint) = derived {
        graph.push_catalog_redo(RedoOp::CatalogDerivedConstraint { constraint });
    }
    // An index-backed constraint (unique/key) owns a range backing index
    // under the same effective name; an index already holding the name is
    // left alone.
    if let Some(pair) = backing {
        if graph.named_index(&name).is_none() {
            create_constraint_backing_index(graph, pair)?;
        }
    }
    Ok(())
}

/// The `NoSuchIndex` class text for an index named `name` — the one
/// spelling `DROP INDEX` and `db.awaitIndex` share.
pub(crate) fn no_such_index_text(name: &str) -> String {
    format!("NoSuchIndex: `{name}`")
}

pub(crate) fn exec_drop_constraint(
    graph: &ExecGraph<'_>,
    name: &str,
    if_exists: bool,
) -> Result<()> {
    // The one DROP-target existence rule, not a second by-name probe.
    if drop_target_exists(graph, SchemaTarget::ConstraintName(name)).is_none() {
        if if_exists {
            return Ok(());
        }
        return Err(Error::semantic("ConstraintNotFound"));
    }
    graph.drop_named_constraint(name.to_string())?;
    if graph.named_index(name).is_some() {
        graph.drop_backing_index(name.to_string())?;
    }
    Ok(())
}

/// Which constraints an `ALTER CURRENT GRAPH TYPE` purges before the
/// derived set is re-synced (ADR-0211). `SET` replaces the whole type, so
/// every committed named constraint goes; every other verb purges only
/// the constraints the previous graph type derived.
pub(crate) fn constraints_to_purge(
    committed: Vec<String>,
    derived_before: &BTreeMap<String, relate_model::Constraint>,
    verb: relate_parser::AlterGraphTypeVerb,
) -> Vec<String> {
    if matches!(verb, relate_parser::AlterGraphTypeVerb::Set) {
        committed
    } else {
        derived_before.keys().cloned().collect()
    }
}

/// Sync the physical catalog to a graph type's derived constraint set:
/// drop the purged constraints (backing indexes go with them, via the
/// canonical [`exec_drop_constraint`]) and create the derived ones,
/// skipping schema-equivalent survivors. The one place the
/// constraint-plus-backing-index invariant is applied to a bulk
/// re-sync, next to the single-statement DDL it mirrors.
pub(crate) fn sync_derived_constraints(
    graph: &ExecGraph<'_>,
    purge: Vec<String>,
    derived: Vec<crate::graph_type::DerivedConstraint>,
) -> Result<()> {
    for name in purge {
        exec_drop_constraint(graph, &name, true)?;
    }
    for derived_constraint in derived {
        let crate::graph_type::DerivedConstraint { constraint, entity } = derived_constraint;
        let def = ConstraintDef::from_model(&constraint, entity);
        // A committed constraint that is schema-equivalent to the derived
        // one survives the purge; the derived constraint is skipped, not
        // re-created (no `CREATE CONSTRAINT` error behaviors here). The
        // enforced label joins the equivalence (CIP-266's multi-parent
        // `(:A => :B&C)`): without it, a node element type's second implied
        // label looked schema-equivalent to its first and was silently
        // skipped. The effective view resolves a legacy row's label first
        // (ADR-0450), so an upgraded store keeps its old skip behavior.
        // The skip/refuse/install decision is
        // [`relate_catalog::derived_install_disposition`] — the one home
        // the replay-path plan shares — so a conflict here (ADR-0489: a
        // graph-type DDL body is validated as syntax, so a derived
        // constraint clashing with an independent one is Neo4j's
        // syntax-class conflict (42001), unlike the same conflict through
        // `CREATE CONSTRAINT`) and the cross-kind backing-index claim
        // (a KEY and a UNIQUE on the same subject) cannot exist in one
        // path and not the other.
        let existing = graph.effective_constraints()?;
        match derived_install_disposition(existing.iter(), &def) {
            RuleDisposition::Equivalent(_) => continue,
            RuleDisposition::Conflicts => return Err(Error::syntax("ConstraintConflict")),
            RuleDisposition::New => {}
        }
        create_constraint_core(graph, def, None)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use relate_core::Value;

    use crate::exec::test_support::{
        commit_scratch, error_of, exec_autocommit, exec_cypher, write_scratch,
    };
    use crate::graph::Graph;
    use crate::overlay::ExecGraph;

    /// R1: a pre-`CatalogIndexDetail` store — a restored image whose
    /// `index_details` is `#[serde(default)]` empty while its
    /// `named_indexes` row survives — must reject an equivalent legacy
    /// create without `IF NOT EXISTS`, exactly as the pre-detail IR path
    /// did; `IF NOT EXISTS` still accepts it. The legacy probe is therefore
    /// unconditional in the shared gate, not folded into the
    /// `IF NOT EXISTS` branch.
    #[test]
    fn pre_detail_legacy_index_rejects_an_equivalent_create() {
        let g = Graph::default();
        // The pre-detail shape: the catalog row without a
        // `CatalogIndexDetail` redo (the row alone commits).
        let scratch = write_scratch(&g);
        {
            let view = ExecGraph::write(&g, &scratch);
            view.create_named_index("legacy".into(), "L".into(), "p".into())
                .unwrap();
        }
        commit_scratch(&g, scratch);
        assert_eq!(g.named_indexes().len(), 1);
        assert!(ExecGraph::read(&g)
            .show_schema()
            .unwrap()
            .data
            .index_details
            .is_empty());

        let error = error_of(exec_autocommit(&g, "CREATE INDEX ON :L(p)"));
        assert!(error.contains("IndexAlreadyExists"), "{error}");

        exec_autocommit(&g, "CREATE INDEX IF NOT EXISTS ON :L(p)").unwrap();
        assert_eq!(g.named_indexes().len(), 1);
    }

    /// A constraint's backing index is not droppable on its own — the
    /// constraint owns its lifecycle — and `IF EXISTS` does not change
    /// that: both spellings of the named drop raise the constraint-owned
    /// rejection.
    #[test]
    fn a_constraint_backing_index_is_not_droppable() {
        let g = Graph::default();
        exec_autocommit(&g, "CREATE CONSTRAINT c FOR (n:L) REQUIRE n.p IS UNIQUE").unwrap();

        for statement in ["DROP INDEX c", "DROP INDEX c IF EXISTS"] {
            let error = error_of(exec_autocommit(&g, statement));
            assert!(
                error.contains("the index belongs to a constraint"),
                "{statement}: {error}"
            );
        }
    }

    /// The equivalence gate's two outcomes, pinned for the `exists` kind too:
    /// a duplicate schema rule is rejected whatever the kind, and
    /// `IF NOT EXISTS` accepts the existing rule unchanged.
    #[test]
    fn equivalent_constraint_schemas_are_rejected_and_if_not_exists_accepts() {
        let g = Graph::default();
        exec_autocommit(
            &g,
            "CREATE CONSTRAINT e1 FOR (n:P) REQUIRE n.name IS NOT NULL",
        )
        .unwrap();
        let error = match exec_autocommit(
            &g,
            "CREATE CONSTRAINT e2 FOR (n:P) REQUIRE n.name IS NOT NULL",
        ) {
            Ok(_) => panic!("an equivalent exists rule must be rejected"),
            Err(error) => error,
        };
        assert_eq!(error.to_string(), "semantic error: ConstraintAlreadyExists");
        exec_autocommit(
            &g,
            "CREATE CONSTRAINT e3 IF NOT EXISTS FOR (n:P) REQUIRE n.name IS NOT NULL",
        )
        .unwrap();
        assert_eq!(g.named_constraints().len(), 1);
        exec_autocommit(&g, "CREATE CONSTRAINT u1 FOR (n:Q) REQUIRE n.id IS UNIQUE").unwrap();
        let error =
            match exec_autocommit(&g, "CREATE CONSTRAINT u2 FOR (n:Q) REQUIRE n.id IS UNIQUE") {
                Ok(_) => panic!("a duplicate unique rule must be rejected"),
                Err(error) => error,
            };
        assert_eq!(error.to_string(), "semantic error: ConstraintAlreadyExists");
    }

    /// The one `CREATE CONSTRAINT` path: the front-end lowers the clause into
    /// the `Clause::Catalog` passthrough (the IR has no constraint clause),
    /// and the catalog handler creates it. Pins the path the removed dead IR
    /// family could otherwise suggest exists.
    #[test]
    fn create_constraint_lowers_to_the_catalog_passthrough() {
        let query =
            relate_front::parse_and_lower("CREATE CONSTRAINT c FOR (n:P) REQUIRE n.id IS UNIQUE")
                .expect("lowers");
        let clauses = &query.parts[0].clauses;
        assert!(matches!(
            clauses.as_slice(),
            [relate_ir::Clause::Catalog(command)]
                if matches!(
                    command.as_ref(),
                    relate_parser::Clause::CreateConstraint(_)
                )
        ));
        let g = Graph::default();
        exec_autocommit(&g, "CREATE CONSTRAINT c FOR (n:P) REQUIRE n.id IS UNIQUE").unwrap();
        assert!(g.named_constraints().iter().any(|def| def.name == "c"));
    }

    /// LABS-328: an index-backed constraint's backing range index is
    /// materialized (present in the schema's `index_details`), not a
    /// catalog ghost. Before the fix, `CREATE CONSTRAINT … REQUIRE n.id IS
    /// UNIQUE` recorded only the catalog `IndexDef` — SHOW INDEXES listed
    /// the backing range index, but no `CatalogIndexDetail` ever reached
    /// `materialize_detail`, so the seek postings never existed and every
    /// equality lookup on the constrained property label-scanned instead
    /// of seeking (the quadratic merge/match: 5k MERGE lookups took 5.5s;
    /// with postings, 0.047s).
    #[test]
    fn constraint_backing_index_is_materialized_not_a_catalog_ghost() {
        let g = Graph::default();
        exec_autocommit(
            &g,
            "UNWIND range(1, 100) AS id CREATE (p:Person {name: 'p'+id, id: id})",
        )
        .unwrap();
        exec_autocommit(
            &g,
            "CREATE CONSTRAINT bulk_person_id FOR (p:Person) REQUIRE p.id IS UNIQUE",
        )
        .unwrap();
        let view = ExecGraph::read(&g);
        let details = view.show_schema().unwrap().data.index_details;
        let backing = details.values().any(|detail| {
            detail.kind == crate::redo::IndexKindSpec::Range
                && !detail.relationship
                && detail.labels == ["Person"]
                && detail.properties == ["id"]
        });
        assert!(
            backing,
            "the constraint's backing range index must carry a materialized index detail"
        );
        // And the materialized postings serve equality: the lookup finds
        // the constrained node.
        let found = exec_cypher(&g, "MATCH (p:Person {id: 42}) RETURN p.id AS id");
        assert_eq!(
            found.rows.first().map(|row| row.first().cloned()),
            Some(Some(Value::Int(42))),
            "the seek path still answers correctly"
        );
    }
    /// ADR-0372: the schema-rule conflict is narrowed to serving pairs —
    /// only a RANGE index conflicts with an index-backed constraint on the
    /// same label/property. A property-type/existence constraint coexists
    /// with a FULLTEXT index in both creation orders (the Stack Overflow
    /// notebook case, LABS-275): before, the constraint-first order failed
    /// with `IndexWithNameAlreadyExists` and the declared schema was less
    /// expressive than the data's real one.
    /// CIP-266: two label-existence rules on one label with different
    /// enforced labels are two schema rules (a multi-parent element type),
    /// so both create cleanly; a repeat of one enforced label is the same
    /// rule and is rejected. The catalog row carries the enforced label, so
    /// the identity survives the round trip through the redo op.
    #[test]
    fn enforced_label_joins_the_constraint_identity() {
        let g = Graph::default();
        exec_autocommit(&g, "CREATE CONSTRAINT q FOR (n:P) REQUIRE n:Q").unwrap();
        exec_autocommit(&g, "CREATE CONSTRAINT r FOR (n:P) REQUIRE n:R").unwrap();
        let names: Vec<String> = g
            .named_constraints()
            .iter()
            .map(|def| def.name.clone())
            .collect();
        assert_eq!(names, vec!["q", "r"]);
        assert_eq!(
            g.named_constraints()[0].enforced_label.as_deref(),
            Some("Q")
        );
        let error = match exec_autocommit(&g, "CREATE CONSTRAINT q_again FOR (n:P) REQUIRE n:Q") {
            Ok(_) => panic!("a repeat of one enforced label is the same schema rule"),
            Err(error) => error,
        };
        assert_eq!(error.to_string(), "semantic error: ConstraintAlreadyExists");
    }

    #[test]
    fn fulltext_index_and_existence_constraint_coexist_both_orders() {
        assert_both_orders(
            "CREATE CONSTRAINT q_title_exists FOR (q:Question) REQUIRE q.title IS NOT NULL",
            "CREATE FULLTEXT INDEX ft1 FOR (q:Question) ON EACH [q.title]",
            true,
        );
    }

    /// The ADR-0372 both-orders verdict, the one canonical scaffold: run
    /// the pair in each order on a fresh graph and assert the expectation
    /// inside, naming the order and the pair that broke it. `coexists`
    /// false also asserts the conflict carries an AlreadyExists-class
    /// error (the ADR's vocabulary), so the collapsing of the second
    /// statement's `Result` to its outcome still pins the error class.
    fn assert_both_orders(first: &str, second: &str, coexists: bool) {
        for (order, (f, s)) in [(first, second), (second, first)].into_iter().enumerate() {
            let g = Graph::default();
            exec_autocommit(&g, f).unwrap();
            // One match on the outcome: the Ok/Err arm carries both the
            // coexistence verdict and (for conflicts) the error class, so
            // no arm re-derives what the other proved.
            match exec_autocommit(&g, s) {
                Ok(_) => assert!(
                    coexists,
                    "order {order} (`{f}` then `{s}`): expected a conflict"
                ),
                Err(e) => {
                    assert!(
                        !coexists,
                        "order {order} (`{f}` then `{s}`): expected coexistence"
                    );
                    assert!(
                        e.to_string().contains("AlreadyExists"),
                        "order {order}: the conflict must be an AlreadyExists-class error, got {e}"
                    );
                }
            }
        }
    }

    /// ADR-0372: the serving pair still conflicts in both orders — a RANGE
    /// index and an index-backed (uniqueness) constraint on the same
    /// label/property never coexist, because the constraint's backing
    /// (ADR-0339) would duplicate the range index.
    #[test]
    fn range_index_and_backed_constraint_conflict_both_orders() {
        assert_both_orders(
            "CREATE INDEX r1 FOR (q:Question) ON (q.title)",
            "CREATE CONSTRAINT q_title_unique FOR (q:Question) REQUIRE q.title IS UNIQUE",
            false,
        );
    }

    /// ADR-0372 (the blocker pin): a RANGE index coexists with a
    /// NON-backed constraint (existence) in both orders — the serving pair
    /// needs both halves (kind RANGE AND constraint backed); a
    /// property-type/existence constraint is not backed, so even a RANGE
    /// index coexists with it. Before the canonical-helper fix, the catalog
    /// direction gated on the kind alone and wrongly rejected this pair.
    #[test]
    fn range_index_and_existence_constraint_coexist_both_orders() {
        assert_both_orders(
            "CREATE INDEX r1 FOR (q:Question) ON (q.title)",
            "CREATE CONSTRAINT q_title_exists FOR (q:Question) REQUIRE q.title IS NOT NULL",
            true,
        );
    }

    /// ADR-0372: a FULLTEXT index coexists with an index-backed (uniqueness)
    /// constraint too — non-serving kinds never conflict — and SHOW INDEXES
    /// lists both: the full-text index and the constraint's own backing
    /// range index (`owningConstraint` set).
    #[test]
    fn fulltext_index_and_backed_constraint_coexist() {
        let g = Graph::default();
        exec_autocommit(
            &g,
            "CREATE FULLTEXT INDEX ft1 FOR (q:Question) ON EACH [q.title]",
        )
        .unwrap();
        exec_autocommit(
            &g,
            "CREATE CONSTRAINT q_title_unique FOR (q:Question) REQUIRE q.title IS UNIQUE",
        )
        .unwrap();
        let view = ExecGraph::read(&g);
        let details = view.show_schema().unwrap().data.index_details;
        let fulltext = details.values().any(|detail| {
            detail.kind == crate::redo::IndexKindSpec::Fulltext
                && detail.labels == ["Question"]
                && detail.properties == ["title"]
        });
        let backing = details.values().any(|detail| {
            detail.kind == crate::redo::IndexKindSpec::Range
                && detail.labels == ["Question"]
                && detail.properties == ["title"]
        });
        assert!(fulltext, "the FULLTEXT index must coexist");
        assert!(backing, "the constraint's backing range index must exist");
    }
}
