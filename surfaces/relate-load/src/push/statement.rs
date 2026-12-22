//! The statement text (ADR-0401 §2): the `UNWIND $rows AS row …`
//! statements per entity kind. The row wire each statement reads — the
//! field names, the typed envelopes, the request dialect — lives in
//! [`super::wire`] beside the row body builder, and this module consults
//! its one spelling of every `row.<field>` name.

use super::plan::{IdentityField, IdentityLayout, KeyedEndpoint, KeyedTarget};
use super::policy::UpdatePolicy;
use super::wire::{quote_ident, wire_field, ROWS_PARAM};

use crate::LoadError;

/// The parameter-map projection for one key under `row.<field>`:
/// `` `p`: row.<field>.`p` `` joined by commas, in the key's order.
pub(crate) fn key_map(field: &str, key: &[String]) -> Result<String, LoadError> {
    key.iter()
        .map(|prop| {
            let ident = quote_ident(prop)?;
            Ok(format!("{ident}: row.{field}.{ident}"))
        })
        .collect::<Result<Vec<_>, LoadError>>()
        .map(|parts| parts.join(", "))
}

/// The labels of a node group as pattern text: `` `A`:`B` `` — every
/// label the group's nodes carry, so secondary labels survive the push
/// (LABS-907). An empty set is the labelless spelling.
fn quoted_labels<S: AsRef<str>>(labels: &[S]) -> Result<String, LoadError> {
    let quoted = labels
        .iter()
        .map(|label| quote_ident(label.as_ref()))
        .collect::<Result<Vec<_>, LoadError>>()?;
    Ok(quoted.join(":"))
}

/// The node pattern for a label set with an optional in-pattern key
/// map: `(n)`, `(n:`A`:`B`)`, `(n {…})`, `(n:`A`:`B` {…})` — the ONE
/// place the labelless spelling (an empty set omits the `:`) is
/// decided, shared by the pre-read, the CREATE and the MERGE shapes.
fn node_pattern<S: AsRef<str>>(labels: &[S], key_map: Option<&str>) -> Result<String, LoadError> {
    let labels = quoted_labels(labels)?;
    let body = match key_map {
        Some(map) => format!(" {{{map}}}"),
        None => String::new(),
    };
    if labels.is_empty() {
        Ok(format!("(n{body})"))
    } else {
        Ok(format!("(n:{labels}{body})"))
    }
}

fn rel_pattern(rel_type: &str, start_label: &str, end_label: &str) -> Result<String, LoadError> {
    Ok(format!(
        "(a:{})-[r:{}]->(b:{})",
        quote_ident(start_label)?,
        quote_ident(rel_type)?,
        quote_ident(end_label)?
    ))
}

/// Build the pre-read `MATCH ... RETURN ...` SELECT for a keyed entity.
pub(crate) fn pre_read_statement(
    target: &KeyedTarget<'_>,
    layout: &IdentityLayout<'_>,
    candidates: &[String],
) -> Result<String, LoadError> {
    let (pattern, candidate_var) = match target {
        KeyedTarget::Node(keyed_label) => (node_pattern(&[*keyed_label], None)?, "n"),
        KeyedTarget::Rel {
            rel_type,
            start_label,
            end_label,
        } => (rel_pattern(rel_type, start_label, end_label)?, "r"),
    };
    let column = |var: &str, alias: &str, prop: &str, index: usize| -> Result<String, LoadError> {
        Ok(format!("{var}.{} AS {alias}{index}", quote_ident(prop)?))
    };
    let mut items = Vec::new();
    for run in &layout.runs {
        let (var, alias) = match (target, run.field) {
            (KeyedTarget::Node(_), IdentityField::Key) => ("n", "k"),
            (KeyedTarget::Rel { .. }, IdentityField::Start) => ("a", "k"),
            (KeyedTarget::Rel { .. }, IdentityField::End) => ("b", "e"),
            (KeyedTarget::Rel { .. }, IdentityField::Key) => ("r", "r"),
            (KeyedTarget::Node(_), field @ (IdentityField::Start | IdentityField::End)) => {
                return Err(LoadError::Push(format!(
                    "node pre-read layout carries unexpected {field:?} run"
                )));
            }
        };
        for (index, prop) in run.props.iter().enumerate() {
            items.push(column(var, alias, prop, index)?);
        }
    }
    for (index, name) in candidates.iter().enumerate() {
        items.push(column(candidate_var, "c", name, index)?);
    }
    Ok(format!("MATCH {pattern} RETURN {}", items.join(", ")))
}

/// The whole SET clause from its comma-joined items — statement.rs
/// owns every Cypher keyword; the policy contributes only its item.
fn set_clause(items: &str) -> String {
    format!("SET {items}")
}

/// `UNWIND $rows AS row MERGE (n:`A` {`p`: row.key.`p`}) SET
/// n:`B`:`C`, … SET …` (ADR-0401 §1): the merge identity is the set's
/// KEYED label alone (the label the constraint/config keys), and the
/// secondary labels are SET onto the node the merge found — never
/// spelled into the MERGE pattern. A multi-label MERGE
/// (`MERGE (n:`A`:`B` {key})`) only matches nodes carrying BOTH labels,
/// so a node that exists remotely under the keyed label but without the
/// secondary (pushed before the label was added locally, or seeded
/// otherwise) would not match and the merge would FORK a second node
/// with the label combination — an update was meant (LABS-907
/// follow-up). Merging on the keyed label makes a local label-set
/// change an update: the secondaries are added to the existing node.
/// The `SET` operator comes from the scoped policy.
pub(crate) fn node_merge_statement(
    labels: &[String],
    keyed_label: &str,
    key: &[String],
    policy: UpdatePolicy,
) -> Result<String, LoadError> {
    if key.is_empty() {
        return Err(LoadError::Push(format!(
            "the keyed node group {keyed_label:?} has an empty merge key"
        )));
    }
    if !labels.iter().any(|label| label.as_str() == keyed_label) {
        return Err(LoadError::Push(format!(
            "the keyed label {keyed_label:?} is not among the group's labels {labels:?}"
        )));
    }
    // The partition lives here, the one place it is derived: the
    // secondaries are the group's label set minus the keyed label —
    // SET onto the node the keyed-label merge found.
    let secondary_labels: Vec<String> = labels
        .iter()
        .filter(|candidate| candidate.as_str() != keyed_label)
        .cloned()
        .collect();
    let map = key_map(wire_field(IdentityField::Key), key)?;
    // One SET, assembled here — the statement module's grammar: the
    // secondary labels as a label item (`n:`A`:`B``, an empty set
    // omits the item) ahead of the policy's own item.
    let mut items = Vec::new();
    if !secondary_labels.is_empty() {
        items.push(format!("n:{}", quoted_labels(&secondary_labels)?));
    }
    items.push(policy.set_item("n"));
    Ok(format!(
        "UNWIND ${ROWS_PARAM} AS row MERGE {} {}",
        node_pattern(&[keyed_label], Some(&map))?,
        set_clause(&items.join(", "))
    ))
}

/// `UNWIND $rows AS row CREATE (n:`A`:`B`) SET …` — the
/// `--unkeyed-labels create` escape hatch (non-idempotent).
pub(crate) fn node_create_statement(
    labels: &[String],
    policy: UpdatePolicy,
) -> Result<String, LoadError> {
    Ok(format!(
        "UNWIND ${ROWS_PARAM} AS row CREATE {} {}",
        node_pattern(labels, None)?,
        set_clause(&policy.set_item("n"))
    ))
}

/// How a rel group is written (ADR-0401 §2/§5), the mode and the
/// resolved key collapsed into the three shapes the statement spells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RelWrite<'a> {
    /// `CREATE` — the non-idempotent escape hatch.
    Create,
    /// `MERGE` on the type's key properties (keyed mode, a key resolved:
    /// override or constraint).
    MergeOnKey(&'a [String]),
    /// `MERGE` on the endpoint pair alone (structural mode, or keyed with
    /// no resolved key — the structural fallback, ADR-0401 §5).
    MergeOnPair,
}

impl<'a> RelWrite<'a> {
    /// The key properties the write merges on, when it has any.
    pub(crate) fn key(self) -> Option<&'a [String]> {
        match self {
            RelWrite::MergeOnKey(key) => Some(key),
            RelWrite::Create | RelWrite::MergeOnPair => None,
        }
    }
}

/// The rel statement (ADR-0401 §2/§5): endpoints matched by their locally
/// resolved keys, then merged structurally, on the type's key properties,
/// or created.
pub(crate) fn rel_statement(
    rel_type: &str,
    start: &KeyedEndpoint,
    end: &KeyedEndpoint,
    write: RelWrite<'_>,
    policy: UpdatePolicy,
) -> Result<String, LoadError> {
    // The endpoint MATCH binds `a`/`b` but reads the row's `start`/`end`
    // key maps — the write rows carry the endpoints under those names.
    let match_endpoint =
        |var: &str, field: &str, endpoint: &KeyedEndpoint| -> Result<String, LoadError> {
            Ok(format!(
                "MATCH ({var}:{} {{{}}})",
                quote_ident(&endpoint.label)?,
                key_map(field, &endpoint.merge_key)?
            ))
        };
    let (verb, key) = match write {
        RelWrite::Create => ("CREATE", String::new()),
        RelWrite::MergeOnPair => ("MERGE", String::new()),
        RelWrite::MergeOnKey(key) => (
            "MERGE",
            format!(" {{{}}}", key_map(wire_field(IdentityField::Key), key)?),
        ),
    };
    let merge = format!("{verb} (a)-[r:{}{key}]->(b)", quote_ident(rel_type)?);
    Ok(format!(
        "UNWIND ${ROWS_PARAM} AS row {} {} {merge} {}",
        match_endpoint("a", wire_field(IdentityField::Start), start)?,
        match_endpoint("b", wire_field(IdentityField::End), end)?,
        set_clause(&policy.set_item("r"))
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The node statement shape under every policy: constraint-derived
    /// merge key in the MERGE map, the policy's SET operator, every value a
    /// parameter.
    #[test]
    fn node_statement_shapes_follow_the_policy() {
        let merge_key = ["name".to_string()];
        let person = ["Person".to_string()];
        assert_eq!(
            node_merge_statement(&person, "Person", &merge_key, UpdatePolicy::Add).unwrap(),
            "UNWIND $rows AS row MERGE (n:`Person` {`name`: row.key.`name`}) SET n += row.props"
        );
        assert_eq!(
            node_merge_statement(&person, "Person", &merge_key, UpdatePolicy::Replace).unwrap(),
            "UNWIND $rows AS row MERGE (n:`Person` {`name`: row.key.`name`}) SET n = row.props"
        );
        assert_eq!(
            node_merge_statement(&person, "Person", &merge_key, UpdatePolicy::Skip).unwrap(),
            "UNWIND $rows AS row MERGE (n:`Person` {`name`: row.key.`name`}) SET n = row.props"
        );
        // A composite key names every property.
        assert_eq!(
            node_merge_statement(
                &["Event".to_string()],
                "Event",
                &["tenant".to_string(), "code".to_string()],
                UpdatePolicy::Add
            )
            .unwrap(),
            "UNWIND $rows AS row MERGE (n:`Event` {`tenant`: row.key.`tenant`, `code`: row.key.`code`}) SET n += row.props"
        );
        assert!(node_merge_statement(&person, "Person", &[], UpdatePolicy::Add).is_err());
        // The keyed label must be one of the group's labels — the
        // partition is derived, not assumed.
        assert!(node_merge_statement(&person, "Movie", &merge_key, UpdatePolicy::Add).is_err());
    }

    /// Secondary labels survive the push (LABS-907): the merge identity
    /// is the keyed label alone and the secondaries are SET onto the
    /// node the merge found, so a re-push updates the same node instead
    /// of forking one per label combination — and the unkeyed CREATE
    /// escape hatch still writes every label in its CREATE pattern.
    #[test]
    fn node_statements_carry_secondary_labels() {
        // Chunk is the keyed label: the merge identity; SessionChunk is
        // SET onto the node the merge found — an existing :Chunk {id}
        // gains the label instead of being forked into a second node.
        assert_eq!(
            node_merge_statement(
                &["Chunk".to_string(), "SessionChunk".to_string()],
                "Chunk",
                &["id".to_string()],
                UpdatePolicy::Add
            )
            .unwrap(),
            "UNWIND $rows AS row MERGE (n:`Chunk` {`id`: row.key.`id`}) SET n:`SessionChunk`, n += row.props"
        );
        // Several secondaries, in the set's sorted order.
        assert_eq!(
            node_merge_statement(
                &["Admin".to_string(), "Person".to_string(), "Staff".to_string()],
                "Person",
                &["name".to_string()],
                UpdatePolicy::Add
            )
            .unwrap(),
            "UNWIND $rows AS row MERGE (n:`Person` {`name`: row.key.`name`}) SET n:`Admin`:`Staff`, n += row.props"
        );
        assert_eq!(
            node_create_statement(
                &["Chunk".to_string(), "SessionChunk".to_string()],
                UpdatePolicy::Add
            )
            .unwrap(),
            "UNWIND $rows AS row CREATE (n:`Chunk`:`SessionChunk`) SET n += row.props"
        );
        // The labelless spellings are unchanged.
        assert_eq!(
            node_create_statement(&[], UpdatePolicy::Add).unwrap(),
            "UNWIND $rows AS row CREATE (n) SET n += row.props"
        );
        // Every label is identifier-quoted — a secondary label with a
        // space cannot break the pattern out of its backticks.
        let odd = ["Odd Label".to_string()];
        assert_eq!(
            node_create_statement(&odd, UpdatePolicy::Add).unwrap(),
            "UNWIND $rows AS row CREATE (n:`Odd Label`) SET n += row.props"
        );
    }

    /// The rel statement shape under every mode: endpoints matched by their
    /// locally resolved keys, property-keyed MERGE when a key is resolved
    /// under the keyed default, structural as the forced/fallback shape,
    /// CREATE as the escape hatch.
    #[test]
    fn rel_statement_shapes_follow_the_mode() {
        let start = KeyedEndpoint {
            label: "Person".into(),
            merge_key: vec!["name".into()],
        };
        let end = KeyedEndpoint {
            label: "Event".into(),
            merge_key: vec!["tenant".into(), "code".into()],
        };
        let rel_key = &["slot".to_string()][..];
        let compound = &["tenant".to_string(), "slot".to_string()][..];
        // Keyed (the default) with a resolved key: property-keyed MERGE.
        assert_eq!(
            rel_statement(
                "SPOKE_AT",
                &start,
                &end,
                RelWrite::MergeOnKey(rel_key),
                UpdatePolicy::Add,
            )
            .unwrap(),
            "UNWIND $rows AS row MATCH (a:`Person` {`name`: row.start.`name`}) MATCH (b:`Event` {`tenant`: row.end.`tenant`, `code`: row.end.`code`}) MERGE (a)-[r:`SPOKE_AT` {`slot`: row.key.`slot`}]->(b) SET r += row.props"
        );
        // Keyed with a compound key: every key property in the MERGE map.
        assert_eq!(
            rel_statement(
                "SPOKE_AT",
                &start,
                &end,
                RelWrite::MergeOnKey(compound),
                UpdatePolicy::Add,
            )
            .unwrap(),
            "UNWIND $rows AS row MATCH (a:`Person` {`name`: row.start.`name`}) MATCH (b:`Event` {`tenant`: row.end.`tenant`, `code`: row.end.`code`}) MERGE (a)-[r:`SPOKE_AT` {`tenant`: row.key.`tenant`, `slot`: row.key.`slot`}]->(b) SET r += row.props"
        );
        // Keyed with no resolved key: the structural fallback (no error).
        assert_eq!(
            rel_statement(
                "SPOKE_AT",
                &start,
                &end,
                RelWrite::MergeOnPair,
                UpdatePolicy::Add,
            )
            .unwrap(),
            "UNWIND $rows AS row MATCH (a:`Person` {`name`: row.start.`name`}) MATCH (b:`Event` {`tenant`: row.end.`tenant`, `code`: row.end.`code`}) MERGE (a)-[r:`SPOKE_AT`]->(b) SET r += row.props"
        );
        assert_eq!(
            rel_statement(
                "SPOKE_AT",
                &start,
                &end,
                RelWrite::Create,
                UpdatePolicy::Replace,
            )
            .unwrap(),
            "UNWIND $rows AS row MATCH (a:`Person` {`name`: row.start.`name`}) MATCH (b:`Event` {`tenant`: row.end.`tenant`, `code`: row.end.`code`}) CREATE (a)-[r:`SPOKE_AT`]->(b) SET r = row.props"
        );
    }

    #[test]
    fn pre_read_statement_quotes_node_and_rel_patterns_with_candidates() {
        use super::super::plan::PlannedEntity;

        let node = PlannedEntity::NodeLabel {
            labels: vec!["Person".into()],
            keyed_label: "Person".into(),
            merge_key: vec!["name".into()],
            policy: UpdatePolicy::Add,
            statement: String::new(),
            rows: Vec::new(),
        };
        let node_keyed = node.keyed().unwrap();
        assert_eq!(
            pre_read_statement(
                &node_keyed.target,
                &node_keyed.layout,
                &["updatedAt".to_string()],
            )
            .unwrap(),
            "MATCH (n:`Person`) RETURN n.`name` AS k0, n.`updatedAt` AS c0"
        );

        let rel = PlannedEntity::Rel {
            rel_type: "SPOKE_AT".into(),
            start_label: "Person".into(),
            start_key: vec!["name".into()],
            end_label: "Event".into(),
            end_key: vec!["tenant".into(), "code".into()],
            merge_key: Some(vec!["slot".into()]),
            policy: UpdatePolicy::Add,
            statement: String::new(),
            rows: Vec::new(),
        };
        let rel_keyed = rel.keyed().unwrap();
        assert_eq!(
            pre_read_statement(&rel_keyed.target, &rel_keyed.layout, &[]).unwrap(),
            "MATCH (a:`Person`)-[r:`SPOKE_AT`]->(b:`Event`) RETURN a.`name` AS k0, b.`tenant` AS e0, b.`code` AS e1, r.`slot` AS r0"
        );
    }
}

#[cfg(test)]
mod round_trip;
