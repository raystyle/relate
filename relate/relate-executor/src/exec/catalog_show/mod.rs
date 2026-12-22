//! `SHOW ...` catalog command row producers (extracted `execute_catalog` arms).

use relate_core::{Error, Result, Value};
use relate_model::EntityKind;
use relate_parser::RoleModifier;

use crate::graph::Graph;
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::catalog::{backtick, catalog_row, constraint_binding};

pub(crate) mod constraints;
mod contract_settings;
mod databases;
pub(crate) mod indexes;
mod settings;
mod transactions;

pub(crate) use constraints::show_constraints_rows;
pub(crate) use databases::show_databases_rows;
pub(crate) use indexes::{show_indexes_result, show_indexes_rows};
pub(crate) use settings::show_settings_rows;
pub(crate) use transactions::{show_transactions_rows, terminate_transactions_rows};

/// The pattern variable Neo4j CE's rendered statements use — the single
/// place the `n`-for-nodes / `r`-for-relationships decision lives; both
/// the `SHOW INDEXES` and the `SHOW CONSTRAINTS` createStatement
/// renderings read it.
fn entity_variable(entity: EntityKind) -> &'static str {
    match entity {
        EntityKind::Node => "n",
        EntityKind::Relationship => "r",
    }
}

/// The `FOR` pattern for a label/type-token index, quoting and
/// `|`-joining the labels itself: `(n:`A`|`B`)` / `()-[r:`T`]-()`.
pub(super) fn entity_pattern(entity: EntityKind, labels: &[String]) -> Option<String> {
    // An empty token list would render `(n:)`: no faithful pattern exists.
    if labels.is_empty() {
        return None;
    }
    let variable = entity_variable(entity);
    let tokens = labels
        .iter()
        .map(|label| backtick(label))
        .collect::<Vec<_>>()
        .join("|");
    Some(match entity {
        EntityKind::Node => format!("({variable}:{tokens})"),
        EntityKind::Relationship => format!("()-[{variable}:{tokens}]-()"),
    })
}

/// The store's whole-catalog DDL statements (ADR-0481 §3): one `CREATE
/// INDEX` / `CREATE CONSTRAINT` statement per named catalog entry, in the
/// order the checkpoint manifest persists the catalog
/// ([`Graph::named_indexes`] then [`Graph::named_constraints`] — the
/// name-keyed catalog's order; the catalog keeps no creation sequence).
/// Every statement is the `SHOW INDEXES` / `SHOW CONSTRAINTS`
/// `createStatement` rendering — the dialect's full form, since a schema
/// mirror must recreate, not hide.
/// An entry whose renderer returns `None` — exactly the rows where the
/// SHOW column is NULL (a legacy detail-less index row, a
/// graph-type-managed dependent constraint, a kind with no standalone
/// CREATE form) — is absent: its schema is already carried by the graph
/// type's canonical text or the manifest, never a fabricated statement.
pub fn catalog_create_statements(graph: &Graph) -> Vec<String> {
    let snapshot = graph.schema_snapshot();
    let data = &snapshot.show.data;
    let current = data.current_graph_type.to_body();
    snapshot
        .indexes
        .iter()
        // A backing index's entry is absent because `index_ddl_statement`
        // suppresses it (the constraint's own statement recreates it).
        .filter_map(|idx| {
            indexes::index_ddl_statement(
                idx,
                &data.index_details,
                &data.index_options,
                &snapshot.constraints,
            )
        })
        .chain(snapshot.constraints.iter().filter_map(|def| {
            // The schema mirror's constraint statement (ADR-0481 §3) is
            // the SHOW row's own binding — a mirror must recreate, not
            // hide: `constraint_statement_for` classifies and renders
            // exactly as the `SHOW CONSTRAINTS` row does, and `None` (a
            // graph-type-managed dependent constraint, a kind with no
            // standalone CREATE form) omits the entry rather than
            // fabricate a statement, its schema already carried by the
            // graph type's canonical text.
            constraints::constraint_statement_for(def, &current, &data.derived_constraints)
        }))
        .collect()
}

pub(crate) fn show_roles_rows(c: &relate_parser::ShowRolesClause) -> Vec<Row> {
    let roles = [
        ("admin", Some("neo4j")),
        ("architect", None),
        ("publisher", None),
        ("editor", None),
        ("reader", None),
        ("PUBLIC", None),
    ];
    roles
        .into_iter()
        .filter(|(_, member)| !matches!(c.modifier, RoleModifier::Populated) || member.is_some())
        .map(|(role, member)| {
            let mut row = catalog_row([("role", Value::String(role.into()))]);
            if c.with_users {
                row.insert(
                    "member".into(),
                    member
                        .map(|m| Value::String(m.into()))
                        .unwrap_or(Value::Null),
                );
            }
            row
        })
        .collect()
}

pub(crate) fn show_graph_type_rows(
    graph: &ExecGraph<'_>,
    c: &relate_parser::ShowGraphTypeClause,
) -> Result<Vec<Row>> {
    Ok({
        let state = graph.show_schema()?;
        // The stored graph-type table is String-keyed (persisted names);
        // the query's name reads through the text bridge.
        let body = c
            .name
            .with_str(|text| state.data.graph_types.get(text))
            .ok_or_else(|| Error::semantic("GraphTypeNotFound"))?;
        vec![catalog_row([
            ("name", Value::String(c.name.to_string().into())),
            (
                "body",
                Value::String(
                    crate::graph_type::canonicalize_graph_type_body(&body.to_body())
                        .map_err(crate::graph_type::persisted_derive_error)?
                        .into(),
                ),
            ),
        ])]
    })
}

pub(crate) fn show_current_graph_type_rows(
    graph: &ExecGraph<'_>,
    c: &relate_parser::ShowCurrentGraphTypeClause,
) -> Result<Vec<Row>> {
    let state = graph.show_schema()?;
    let extras = graph
        .named_constraints()
        .into_iter()
        .filter(|constraint| {
            !state
                .data
                .derived_constraints
                .contains_key(constraint.name.as_str())
        })
        .map(|constraint| {
            // The one def→model crossing, through the one binding: a stored
            // kind tag that does not parse is a corrupt catalog row, not a
            // row to drop.
            let binding = constraint_binding(&constraint, &state.data.derived_constraints);
            let kind = binding.kind.ok_or_else(|| {
                Error::internal(format!(
                    "constraint `{}` carries the unrecognized kind tag `{}`",
                    constraint.name, constraint.kind
                ))
            })?;
            Ok(constraint.to_model(kind))
        })
        .collect::<Result<Vec<_>>>()?;
    // CIP-275: a display variant transforms the stored body and extras
    // before either renderer runs; nothing is written back.
    let stored_body = state.data.current_graph_type.to_body();
    let (body, extras) = match c.variant {
        Some(variant) => crate::graph_type::apply_show_variant(variant, &stored_body, &extras)?,
        None => (stored_body, extras),
    };
    Ok(if let Some(as_graph) = c.as_graph {
        let (nodes, rels) =
            crate::graph_type_visualize::render_graph_type_as_graph(&body, &extras, as_graph)?;
        vec![catalog_row([
            (
                "nodes",
                Value::List(
                    nodes
                        .iter()
                        .map(relate_core::cypher_to_value)
                        .collect::<Vec<_>>()
                        .into(),
                ),
            ),
            (
                "relationships",
                Value::List(
                    rels.iter()
                        .map(relate_core::cypher_to_value)
                        .collect::<Vec<_>>()
                        .into(),
                ),
            ),
        ])]
    } else {
        vec![catalog_row([(
            "specification",
            Value::String(
                crate::graph_type::current_graph_type_specification(&body, &extras)
                    .map_err(crate::graph_type::persisted_derive_error)?
                    .into(),
            ),
        )])]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Graph;

    /// Runs a SHOW DATABASES statement through the real catalog path
    /// (the shared [`show_catalog_rows`](crate::exec::test_support)
    /// harness) against a default theater.
    fn show_databases(query: &str) -> Vec<Row> {
        crate::exec::test_support::show_catalog_rows(&Graph::default(), query)
    }

    fn row_named<'a>(rows: &'a [Row], name: &str) -> &'a Row {
        rows.iter()
            .find(|row| row.get("name") == Some(&Value::String(name.into())))
            .unwrap_or_else(|| panic!("no row for {name}"))
    }

    /// Pins the ADR-0142 Browser/Desktop-compat values *and* types
    /// on every row of an embedded store: strings for access/role/requestedStatus/
    /// currentStatus/statusMessage, a null `address` (no surface serves the
    /// store, ADR-0729), booleans for writer/default/home. Only
    /// `default`/`home` vary by namespace.
    fn assert_browser_compat_row(row: &Row, is_default: bool) {
        // Every listed namespace is read-write (ADR-0830: the one
        // read-only namespace is hidden).
        assert!(
            matches!(row.get("access"), Some(Value::String(s)) if &**s == "read-write"),
            "access: {:?}",
            row.get("access")
        );
        assert_eq!(
            row.get("address"),
            Some(&Value::Null),
            "an embedded store advertises no address (ADR-0729)"
        );
        assert!(
            matches!(row.get("role"), Some(Value::String(s)) if &**s == "primary"),
            "role: {:?}",
            row.get("role")
        );
        assert!(
            matches!(row.get("requestedStatus"), Some(Value::String(s)) if &**s == "online"),
            "requestedStatus: {:?}",
            row.get("requestedStatus")
        );
        assert!(
            matches!(row.get("currentStatus"), Some(Value::String(s)) if &**s == "online"),
            "currentStatus: {:?}",
            row.get("currentStatus")
        );
        assert!(
            matches!(row.get("statusMessage"), Some(Value::String(s)) if s.is_empty()),
            "statusMessage: {:?}",
            row.get("statusMessage")
        );
        assert_eq!(row.get("writer"), Some(&Value::Bool(true)));
        assert_eq!(row.get("default"), Some(&Value::Bool(is_default)));
        assert_eq!(row.get("home"), Some(&Value::Bool(is_default)));
    }

    /// The listing carries exactly the listed namespaces (ADR-0830):
    /// `neo4j` (default/home) and `system` — CE's two rows; every row
    /// must carry the Browser-compat values.
    fn assert_fixed_namespace_rows(rows: &[Row]) {
        assert_eq!(rows.len(), 2);
        assert_browser_compat_row(row_named(rows, "neo4j"), true);
        assert_browser_compat_row(row_named(rows, "system"), false);
    }

    #[test]
    fn bare_show_databases_rows_carry_browser_compat_values() {
        assert_fixed_namespace_rows(&show_databases("SHOW DATABASES"));
    }

    #[test]
    fn show_databases_yield_exposes_browser_compat_values() {
        // Front validation must still accept a YIELD of these columns
        // (values changed, not the column set).
        relate_front::parse_and_lower(
            "SHOW DATABASES YIELD name, access, address, role, writer, \
             requestedStatus, currentStatus, statusMessage, default, home \
             RETURN name",
        )
        .expect("front validates the YIELD list");
        assert_fixed_namespace_rows(&show_databases(
            "SHOW DATABASES YIELD name, access, address, role, writer, \
             requestedStatus, currentStatus, statusMessage, default, home",
        ));
    }

    #[test]
    fn show_databases_yield_star_exposes_browser_compat_values() {
        assert_fixed_namespace_rows(&show_databases("SHOW DATABASES YIELD *"));
    }

    /// ADR-0830: a hidden namespace stays out of the listing whatever
    /// the preview set — the `ontology` opt-in no longer shows it — and
    /// the named form finds nothing for it, as for an unknown name.
    #[test]
    fn hidden_namespaces_are_never_listed() {
        let mut graph = Graph::default();
        graph.configure_preview(relate_core::PreviewSources {
            env: relate_core::PreviewFeatures::parse("ontology").features(),
            ..relate_core::PreviewSources::default()
        });
        let rows = crate::exec::test_support::show_catalog_rows(&graph, "SHOW DATABASES");
        assert_fixed_namespace_rows(&rows);
        for hidden in relate_core::Namespace::ALL
            .into_iter()
            .filter(|ns| ns.is_hidden())
        {
            let named = format!("SHOW DATABASE {}", hidden.as_str());
            assert!(
                crate::exec::test_support::show_catalog_rows(&graph, &named).is_empty(),
                "{named}"
            );
        }
    }

    #[test]
    fn show_default_database_row_marks_neo4j_default_and_home() {
        let rows = show_databases("SHOW DEFAULT DATABASE");
        assert_eq!(rows.len(), 1);
        assert_browser_compat_row(row_named(&rows, "neo4j"), true);
    }

    /// Pins the load-bearing YIELD-* invariant: `show_databases_rows`
    /// inserts keys in exactly
    /// `relate_front::show_columns::full_database_columns()` order —
    /// the front crate's own composition of its DEFAULT ++ NON_DEFAULT
    /// tables; the shared key-order pin (`assert_row_keys_match`, no
    /// setup needed here) carries the invariant.
    #[test]
    fn show_databases_row_key_order_matches_front_column_tables() {
        crate::exec::test_support::assert_row_keys_match(
            None,
            "SHOW DATABASES YIELD *",
            &relate_front::show_columns::full_database_columns(),
        );
    }

    /// ADR-0481 §3: the whole-catalog DDL statements are exactly the SHOW
    /// `createStatement` column's renderings of the same committed state —
    /// one renderer, two callers, byte-identical output — and the pinned
    /// renderings are the exact text the `schema.cypher` mirror carries.
    #[test]
    fn catalog_create_statements_are_the_show_create_statement_renders() {
        use crate::exec::test_support::{column, exec_autocommit, exec_cypher, string_cell};

        let g = Graph::default();
        exec_autocommit(&g, "CREATE INDEX person_name FOR (n:Person) ON (n.name)").unwrap();
        exec_autocommit(&g, "CREATE TEXT INDEX book_title FOR (n:Book) ON (n.title)").unwrap();
        exec_autocommit(
            &g,
            "CREATE CONSTRAINT person_email FOR (n:Person) REQUIRE n.email IS NOT NULL",
        )
        .unwrap();

        let ddl = super::catalog_create_statements(&g);
        assert_eq!(ddl.len(), 3, "{ddl:?}");

        // The SHOW columns, read through the SHOW row producers. Catalog
        // order is the name-keyed maps' order and the SHOW rows come from
        // the same maps, so the two orders agree without sorting. The two
        // default lookup rows are synthesized, not catalog entries, so the
        // mirror omits them and so does this comparison (every catalog row
        // is non-LOOKUP).
        let show_indexes = exec_cypher(
            &g,
            "SHOW INDEXES YIELD name, type, createStatement \
             WHERE type <> 'LOOKUP' RETURN createStatement",
        );
        let index_statements = column(&show_indexes, "createStatement", string_cell);
        let show_constraints = exec_cypher(&g, "SHOW CONSTRAINTS YIELD createStatement");
        let constraint_statements = column(&show_constraints, "createStatement", string_cell);
        assert_eq!(&ddl[..index_statements.len()], &index_statements[..]);
        assert_eq!(&ddl[index_statements.len()..], &constraint_statements[..]);

        // The pinned renderings, in the catalog's name order.
        assert_eq!(
            ddl,
            vec![
                "CREATE TEXT INDEX `book_title` FOR (n:`Book`) ON (n.`title`)",
                "CREATE RANGE INDEX `person_name` FOR (n:`Person`) ON (n.`name`)",
                "CREATE CONSTRAINT `person_email` FOR (n:`Person`) REQUIRE (n.`email`) IS NOT NULL",
            ]
        );
    }
}
