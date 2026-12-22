//! The push plan (ADR-0401 §2): the scope graph grouped into entities
//! — node label groups and rel groups, their merge keys resolved, their
//! row shapes built — ready for statement generation.

use std::collections::BTreeMap;

use super::collect::ScopeGraph;
use super::keys::MergeKeys;
use super::policy::{RelMode, UnkeyedAction, UpdatePolicy};
use super::statement::{node_create_statement, node_merge_statement, rel_statement, RelWrite};
use crate::LoadError;

mod rows;
use rows::{keyed_props, IdentityRun};
pub(crate) use rows::{IdentityField, IdentityLayout, PlanRow};

/// The push plan: one entry per entity group, nodes first, then rels, both
/// deterministically ordered. Dry-run renders it directly; execution
/// pre-reads, classifies, and batch-writes it.
#[derive(Debug, Clone, Default)]
pub(crate) struct PushPlan {
    pub entities: Vec<PlannedEntity>,
}

/// One entity group's push plan (ADR-0401 §2).
///
/// Writing variants (`NodeLabel`, `NodeCreate`, `Rel`) carry a policy,
/// statement, and rows. Counted-only buckets (`NodeSkipped`, `RelSkipped`,
/// `Dangling`) never write and carry only their skip count.
#[derive(Debug, Clone)]
pub(crate) enum PlannedEntity {
    /// Keyed node label set: merges on `keyed_label` + `merge_key` and sets
    /// remaining labels from `labels`.
    NodeLabel {
        labels: Vec<String>,
        keyed_label: String,
        merge_key: Vec<String>,
        policy: UpdatePolicy,
        statement: String,
        rows: Vec<PlanRow>,
    },
    /// Unkeyed node label set written via `CREATE` (`--unkeyed-labels create`).
    NodeCreate {
        labels: Vec<String>,
        policy: UpdatePolicy,
        statement: String,
        rows: Vec<PlanRow>,
    },
    /// Counted-only unkeyed node label set (`--unkeyed-labels skip`); never writes.
    NodeSkipped { labels: Vec<String>, skipped: usize },
    /// Counted-only relationship group with an unkeyed endpoint; never writes.
    RelSkipped {
        rel_type: String,
        start: String,
        end: String,
        skipped: usize,
    },
    /// Counted-only dangling relationships whose endpoints fell outside scope; never writes.
    Dangling { skipped: usize },
    /// Written relationship group whose endpoints are both key-addressable.
    Rel {
        rel_type: String,
        start_label: String,
        start_key: Vec<String>,
        end_label: String,
        end_key: Vec<String>,
        merge_key: Option<Vec<String>>,
        policy: UpdatePolicy,
        statement: String,
        rows: Vec<PlanRow>,
    },
}

/// The writing facts shared by every variant that executes statements
/// (`NodeLabel`, `NodeCreate`, `Rel`).
#[derive(Clone, Copy)]
pub(crate) struct WriteGroup<'a> {
    pub(crate) policy: UpdatePolicy,
    pub(crate) statement: &'a str,
    pub(crate) rows: &'a [PlanRow],
}

/// Skip count of a counted-only bucket: either unkeyed entities (`NodeSkipped`,
/// `RelSkipped`) or dangling relationships (`Dangling`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SkipKind {
    Unkeyed(usize),
    Dangling(usize),
}

/// Tagged body of an [`EntityFacts`] projection: either a writing group with
/// its merge key and rows, or a counted-only skip bucket.
pub(crate) enum EntityBody<'a> {
    Written {
        merge_key: Option<&'a [String]>,
        group: WriteGroup<'a>,
    },
    Counted(SkipKind),
}

/// Report- and execution-facing projection of a [`PlannedEntity`], derived in
/// one exhaustive match over the enum.
pub(crate) struct EntityFacts<'a> {
    pub(crate) name: String,
    pub(crate) is_rel: bool,
    pub(crate) body: EntityBody<'a>,
}

impl<'a> EntityFacts<'a> {
    pub(crate) fn rows(&self) -> &'a [PlanRow] {
        match self.body {
            EntityBody::Written { group, .. } => group.rows,
            EntityBody::Counted(_) => &[],
        }
    }

    pub(crate) fn row_count(&self) -> usize {
        self.rows().len()
    }
}

/// The display spelling of a node group's labels: `A:B`, or the
/// reserved labelless name when the group's nodes carry none.
pub(crate) fn display_labels(labels: &[String]) -> String {
    if labels.is_empty() {
        LABELLESS.to_string()
    } else {
        labels.join(":")
    }
}

impl PlannedEntity {
    /// Derive all report- and write-facing facts in one exhaustive match.
    pub(crate) fn report_facts(&self) -> EntityFacts<'_> {
        match self {
            PlannedEntity::NodeLabel {
                labels,
                merge_key,
                policy,
                statement,
                rows,
                ..
            } => EntityFacts {
                name: display_labels(labels),
                is_rel: false,
                body: EntityBody::Written {
                    merge_key: Some(merge_key),
                    group: WriteGroup {
                        policy: *policy,
                        statement,
                        rows,
                    },
                },
            },
            PlannedEntity::NodeCreate {
                labels,
                policy,
                statement,
                rows,
            } => EntityFacts {
                name: display_labels(labels),
                is_rel: false,
                body: EntityBody::Written {
                    merge_key: None,
                    group: WriteGroup {
                        policy: *policy,
                        statement,
                        rows,
                    },
                },
            },
            PlannedEntity::NodeSkipped { labels, skipped } => EntityFacts {
                name: format!("{} (unkeyed)", display_labels(labels)),
                is_rel: false,
                body: EntityBody::Counted(SkipKind::Unkeyed(*skipped)),
            },
            PlannedEntity::RelSkipped {
                rel_type,
                start,
                end,
                skipped,
            } => EntityFacts {
                name: format!("({start})-[:{rel_type}]->({end}) (unkeyed)"),
                is_rel: true,
                body: EntityBody::Counted(SkipKind::Unkeyed(*skipped)),
            },
            PlannedEntity::Dangling { skipped } => EntityFacts {
                name: DANGLING.to_string(),
                is_rel: true,
                body: EntityBody::Counted(SkipKind::Dangling(*skipped)),
            },
            PlannedEntity::Rel {
                rel_type,
                start_label,
                end_label,
                merge_key,
                policy,
                statement,
                rows,
                ..
            } => EntityFacts {
                name: format!("({start_label})-[:{rel_type}]->({end_label})"),
                is_rel: true,
                body: EntityBody::Written {
                    merge_key: merge_key.as_deref(),
                    group: WriteGroup {
                        policy: *policy,
                        statement,
                        rows,
                    },
                },
            },
        }
    }

    /// Pre-read identity layout, policy, and target for keyed variants
    /// (`NodeLabel`, `Rel`); `None` for unkeyed writes and counted buckets.
    pub(crate) fn keyed(&self) -> Option<Keyed<'_>> {
        let run = |field, props| IdentityRun { field, props };
        match self {
            PlannedEntity::NodeLabel {
                keyed_label,
                merge_key,
                policy,
                ..
            } => Some(Keyed {
                layout: IdentityLayout {
                    runs: vec![run(IdentityField::Key, merge_key)],
                },
                policy: *policy,
                target: KeyedTarget::Node(keyed_label),
            }),
            PlannedEntity::Rel {
                rel_type,
                start_label,
                start_key,
                end_label,
                end_key,
                merge_key,
                policy,
                ..
            } => {
                let mut runs = vec![
                    run(IdentityField::Start, start_key),
                    run(IdentityField::End, end_key),
                ];
                if let Some(merge_key) = merge_key {
                    runs.push(run(IdentityField::Key, merge_key));
                }
                Some(Keyed {
                    layout: IdentityLayout { runs },
                    policy: *policy,
                    target: KeyedTarget::Rel {
                        rel_type,
                        start_label,
                        end_label,
                    },
                })
            }
            PlannedEntity::NodeCreate { .. }
            | PlannedEntity::NodeSkipped { .. }
            | PlannedEntity::RelSkipped { .. }
            | PlannedEntity::Dangling { .. } => None,
        }
    }
}

pub(crate) enum KeyedTarget<'a> {
    Node(&'a str),
    Rel {
        rel_type: &'a str,
        start_label: &'a str,
        end_label: &'a str,
    },
}

pub(crate) struct Keyed<'a> {
    pub(crate) layout: IdentityLayout<'a>,
    pub(crate) policy: UpdatePolicy,
    pub(crate) target: KeyedTarget<'a>,
}

/// The push options the plan needs (a slice of [`super::PushOpts`], split
/// out so the builder is unit-testable without credentials).
#[derive(Debug, Clone)]
pub(crate) struct PlanOpts {
    pub nodes_update: super::policy::PolicySpec,
    pub rels_update: super::policy::PolicySpec,
    pub rel_mode: RelMode,
    pub unkeyed_labels: UnkeyedAction,
}

/// One node group's classification — the decision itself, made once at
/// the draft's creation: every later push into the group matches the
/// variant it chose, so the invalid field combinations are not
/// representable.
enum NodeDraft {
    /// A keyed label set: the keyed label, its merge key, and the rows.
    Keyed {
        label: String,
        merge_key: Vec<String>,
        rows: Vec<PlanRow>,
    },
    /// `--unkeyed-labels create`: rows without identity.
    Created { rows: Vec<PlanRow> },
    /// `--unkeyed-labels skip`: the counter, never a row.
    Skipped { count: usize },
}

/// A node as a rel endpoint: the node itself (the one id-to-node table)
/// and its endpoint identity, built once here — the rel phase never
/// re-derives it per edge.
struct EndpointSlot<'a> {
    node: &'a super::collect::LocalNode,
    id: EndpointId,
}

/// Key-addressable relationship endpoint identity: the keyed label and its
/// merge-key properties.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct KeyedEndpoint {
    pub(crate) label: String,
    pub(crate) merge_key: Vec<String>,
}

/// A rel endpoint's group identity: keyedness is part of it, so a keyed
/// label and an unkeyed label set can never collide (a label literally
/// named `A:B` is a different endpoint than the {A, B} set) and a
/// group's mode is fixed by its key — the keyed label the MATCH binds,
/// or, for an endpoint no label of which carries a key, the label set
/// whose group never writes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum EndpointId {
    Keyed(KeyedEndpoint),
    Unkeyed(Vec<String>),
}

impl EndpointId {
    /// The report spelling of the endpoint.
    fn display(&self) -> String {
        match self {
            EndpointId::Keyed(endpoint) => endpoint.label.clone(),
            EndpointId::Unkeyed(labels) => display_labels(labels),
        }
    }
}

/// The label a per-label node policy resolves on for an unkeyed group:
/// the set's first label, else the reserved labelless name.
fn policy_label(labels: &[String]) -> String {
    labels
        .first()
        .cloned()
        .unwrap_or_else(|| LABELLESS.to_string())
}

/// Build the plan: nodes grouped by label set, rels by
/// `(type, start labels, end labels)`, then the reserved buckets.
pub(crate) fn build_plan(
    graph: &ScopeGraph,
    keys: &MergeKeys,
    opts: &PlanOpts,
) -> Result<PushPlan, LoadError> {
    let (mut entities, node_groups) = plan_nodes(graph, keys, opts)?;
    plan_rels(graph, keys, opts, &node_groups, &mut entities)?;
    Ok(PushPlan { entities })
}

/// The node phase (LABS-907): the group is the node's FULL sorted label
/// set — the statement writes every label, so secondary labels survive
/// the push. The merge key comes from the first label in the set that
/// has one; a node with no keyed label follows `--unkeyed-labels`.
/// Returns the node entities plus every node's endpoint slot for the
/// rel phase.
fn plan_nodes<'a>(
    graph: &'a ScopeGraph,
    keys: &MergeKeys,
    opts: &PlanOpts,
) -> Result<(Vec<PlannedEntity>, BTreeMap<i64, EndpointSlot<'a>>), LoadError> {
    let mut drafts: BTreeMap<Vec<String>, NodeDraft> = BTreeMap::new();
    let mut node_groups: BTreeMap<i64, EndpointSlot<'a>> = BTreeMap::new();
    for node in &graph.nodes {
        let mut labels = node.labels.clone();
        labels.sort();
        // The set's keyed label with its merge key, derived once.
        let keyed = labels.iter().find_map(|label| {
            keys.node_key(label)
                .map(|key| (label.clone(), key.to_vec()))
        });
        // The draft's variant IS the classification — chosen from the
        // same derivation every node of this label set shares.
        let draft = drafts
            .entry(labels.clone())
            .or_insert_with(|| match &keyed {
                Some((label, merge_key)) => NodeDraft::Keyed {
                    label: label.clone(),
                    merge_key: merge_key.clone(),
                    rows: Vec::new(),
                },
                None => match opts.unkeyed_labels {
                    UnkeyedAction::Skip => NodeDraft::Skipped { count: 0 },
                    UnkeyedAction::Create => NodeDraft::Created { rows: Vec::new() },
                },
            });
        // The endpoint identity, built once — the rel phase clones it
        // into group keys, never re-derives it per edge. The keyed
        // derivation is moved in, not cloned again (LABS-932).
        let id = match keyed {
            Some((label, merge_key)) => EndpointId::Keyed(KeyedEndpoint { label, merge_key }),
            None => EndpointId::Unkeyed(labels),
        };
        node_groups.insert(node.id, EndpointSlot { node, id });
        match draft {
            NodeDraft::Keyed {
                label,
                merge_key,
                rows,
            } => {
                let row_key = keyed_props(label, &node.properties, merge_key)?;
                rows.push(PlanRow::KeyedNode {
                    key: row_key,
                    props: node.properties.clone(),
                });
            }
            NodeDraft::Created { rows } => rows.push(PlanRow::CreatedNode {
                props: node.properties.clone(),
            }),
            NodeDraft::Skipped { count } => *count += 1,
        }
    }
    let mut entities: Vec<PlannedEntity> = Vec::new();
    for (labels, draft) in drafts {
        match draft {
            NodeDraft::Keyed {
                label,
                merge_key,
                rows,
            } => {
                let policy = opts.nodes_update.resolve(&label);
                let statement = node_merge_statement(&labels, &label, &merge_key, policy)?;
                entities.push(PlannedEntity::NodeLabel {
                    labels,
                    keyed_label: label,
                    merge_key,
                    policy,
                    statement,
                    rows,
                });
            }
            NodeDraft::Created { rows } => {
                let policy = opts.nodes_update.resolve(&policy_label(&labels));
                let statement = node_create_statement(&labels, policy)?;
                entities.push(PlannedEntity::NodeCreate {
                    labels,
                    policy,
                    statement,
                    rows,
                });
            }
            NodeDraft::Skipped { count } => {
                entities.push(PlannedEntity::NodeSkipped {
                    labels,
                    skipped: count,
                });
            }
        }
    }
    Ok((entities, node_groups))
}

/// One rel group's classification — the decision itself, made once at
/// the draft's creation from the endpoint identities: every later row
/// matches the variant it chose, so the keyed facts (the pair, the
/// write mode) exist only where they are meaningful.
enum RelDraft<'k> {
    Keyed {
        start: KeyedEndpoint,
        end: KeyedEndpoint,
        write: RelWrite<'k>,
        rows: Vec<PlanRow>,
    },
    Unkeyed {
        start: String,
        end: String,
        skipped: usize,
    },
}

impl<'k> RelDraft<'k> {
    fn new(start: &EndpointId, end: &EndpointId, write: RelWrite<'k>) -> Self {
        match (start, end) {
            (EndpointId::Keyed(start), EndpointId::Keyed(end)) => RelDraft::Keyed {
                start: start.clone(),
                end: end.clone(),
                write,
                rows: Vec::new(),
            },
            (EndpointId::Unkeyed(_), _) | (_, EndpointId::Unkeyed(_)) => RelDraft::Unkeyed {
                start: start.display(),
                end: end.display(),
                skipped: 0,
            },
        }
    }
}

/// The rel phase: group by `(type, start label set, end label set)`; a
/// rel whose endpoint is not key-addressable is counted, never written.
/// Endpoint key properties are read from the endpoint nodes themselves —
/// the remote is never asked to guess (ADR-0401 §2).
fn plan_rels(
    graph: &ScopeGraph,
    keys: &MergeKeys,
    opts: &PlanOpts,
    node_groups: &BTreeMap<i64, EndpointSlot<'_>>,
    entities: &mut Vec<PlannedEntity>,
) -> Result<(), LoadError> {
    let mut rel_groups: BTreeMap<(String, EndpointId, EndpointId), RelDraft<'_>> = BTreeMap::new();
    for rel in &graph.rels {
        let start = node_groups
            .get(&rel.start)
            .expect("finish_graph kept only endpointed rels");
        let end = node_groups
            .get(&rel.end)
            .expect("finish_graph kept only endpointed rels");
        let draft = rel_groups
            .entry((rel.rel_type.clone(), start.id.clone(), end.id.clone()))
            .or_insert_with(|| {
                RelDraft::new(&start.id, &end.id, rel_write(keys, opts, &rel.rel_type))
            });
        match draft {
            RelDraft::Keyed {
                start: start_ep,
                end: end_ep,
                write,
                rows,
            } => {
                let start_key =
                    keyed_props(&start_ep.label, &start.node.properties, &start_ep.merge_key)?;
                let end_key = keyed_props(&end_ep.label, &end.node.properties, &end_ep.merge_key)?;
                match *write {
                    RelWrite::MergeOnKey(props) => rows.push(PlanRow::KeyedRel {
                        start: start_key,
                        end: end_key,
                        key: keyed_props(&rel.rel_type, &rel.properties, props)?,
                        props: rel.properties.clone(),
                    }),
                    RelWrite::MergeOnPair | RelWrite::Create => rows.push(PlanRow::PairRel {
                        start: start_key,
                        end: end_key,
                        props: rel.properties.clone(),
                    }),
                }
            }
            RelDraft::Unkeyed { skipped, .. } => *skipped += 1,
        }
    }
    for ((rel_type, _, _), draft) in rel_groups {
        match draft {
            RelDraft::Keyed {
                start,
                end,
                write,
                rows,
            } => {
                let policy = opts.rels_update.resolve(&rel_type);
                let statement = rel_statement(&rel_type, &start, &end, write, policy)?;
                entities.push(PlannedEntity::Rel {
                    rel_type,
                    start_label: start.label,
                    start_key: start.merge_key,
                    end_label: end.label,
                    end_key: end.merge_key,
                    merge_key: write.key().map(<[String]>::to_vec),
                    policy,
                    statement,
                    rows,
                });
            }
            RelDraft::Unkeyed {
                start,
                end,
                skipped,
            } => {
                entities.push(PlannedEntity::RelSkipped {
                    rel_type,
                    start,
                    end,
                    skipped,
                });
            }
        }
    }
    if graph.dangling_rels > 0 {
        entities.push(PlannedEntity::Dangling {
            skipped: graph.dangling_rels,
        });
    }
    Ok(())
}

/// The reserved report name for labelless nodes (never an identifier).
pub(crate) const LABELLESS: &str = "(no label)";

/// The reserved report name for the dangling-rels bucket.
pub(crate) const DANGLING: &str = "(dangling)";

/// How one relationship type is written under the plan's mode: the
/// keyed mode consults the type's key (override or constraint) and falls
/// back to the structural pair when none resolves; every other mode
/// resolves nothing. One derivation, made where a group is created.
fn rel_write<'a>(keys: &'a MergeKeys, opts: &PlanOpts, rel_type: &str) -> RelWrite<'a> {
    match opts.rel_mode {
        RelMode::Create => RelWrite::Create,
        RelMode::Structural => RelWrite::MergeOnPair,
        RelMode::Keyed => keys
            .rel_key(rel_type)
            .map_or(RelWrite::MergeOnPair, RelWrite::MergeOnKey),
    }
}

#[cfg(test)]
mod tests;
