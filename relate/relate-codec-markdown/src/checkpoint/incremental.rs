use std::collections::{BTreeMap, BTreeSet};

use relate_core::{Error, Result};
use relate_model::folder_codec::{
    EncodeNode, EncodeRel, ExistingFile, IncrementalPrepare, IncrementalPrepareInput,
};
use serde_json::Value as Json;

use super::super::label_keys::LabelKeyPlan;
use super::super::record::{EmbeddingKey, LearnedSchema, MarkdownRecord};
use super::super::views;
use super::super::{MarkdownBodyProperties, NodePlan, ResolvedBodies};
use super::{
    append_removed, derive_node, folded_paths, is_rekeyed, node_embeddings, planned_path,
    primary_label,
};

pub(super) enum Decline {
    Fallback,
    Error(Error),
}

impl From<Error> for Decline {
    fn from(error: Error) -> Self {
        Self::Error(error)
    }
}

pub(super) fn resolve_unchanged_bodies(
    explicit_bodies: Option<&MarkdownBodyProperties>,
    previous: &MarkdownBodyProperties,
) -> std::result::Result<ResolvedBodies, Decline> {
    let resolved = super::super::resolve_bodies(explicit_bodies, previous)?;
    if resolved.recorded != *previous {
        return Err(Decline::Fallback);
    }
    Ok(resolved)
}

fn path_for_vault_key(key: &str) -> std::result::Result<String, Decline> {
    let Some((label, name)) = key.split_once('/') else {
        return Err(Decline::Fallback);
    };
    if label.is_empty() || name.is_empty() {
        return Err(Decline::Fallback);
    }
    Ok(if super::super::is_root_label(label) {
        planned_path(None, name)
    } else {
        planned_path(Some(label), name)
    })
}

pub(super) struct RekeyPlan {
    rekeyed: BTreeSet<i64>,
    incoming_sources: BTreeSet<i64>,
}

impl RekeyPlan {
    fn from_rekeyed(rekeyed: BTreeSet<i64>, rels: &[EncodeRel]) -> Self {
        let mut incoming_sources = BTreeSet::new();
        if !rekeyed.is_empty() {
            for rel in rels {
                if rekeyed.contains(&rel.end) {
                    incoming_sources.insert(rel.start);
                }
            }
        }
        Self {
            rekeyed,
            incoming_sources,
        }
    }

    pub(super) fn from_plans(
        nodes: &[EncodeNode],
        rels: &[EncodeRel],
        plans: &BTreeMap<i64, NodePlan>,
    ) -> Self {
        let rekeyed = nodes
            .iter()
            .filter(|node| {
                let plan = plans
                    .get(&node.id)
                    .expect("the plan loop planned every node");
                is_rekeyed(node, &plan.vault_key)
            })
            .map(|node| node.id)
            .collect();
        Self::from_rekeyed(rekeyed, rels)
    }

    pub(super) fn from_dirty(
        nodes: &[EncodeNode],
        rels: &[EncodeRel],
        dirty_nodes: &BTreeSet<i64>,
        learned: &LearnedSchema,
        bodies: &MarkdownBodyProperties,
        existing_folded: &BTreeSet<String>,
    ) -> std::result::Result<Self, Decline> {
        let label_keys = LabelKeyPlan::of(learned);
        let mut rekeyed = BTreeSet::new();
        for node in nodes {
            if !dirty_nodes.contains(&node.id) {
                continue;
            }
            if let Some(primary) = primary_label(node) {
                if !learned.keys.contains_key(primary) {
                    return Err(Decline::Fallback);
                }
            }
            let derived = derive_node(node, &label_keys, bodies, existing_folded)?;
            if is_rekeyed(node, &derived.vault_key) {
                rekeyed.insert(node.id);
            }
        }
        Ok(Self::from_rekeyed(rekeyed, rels))
    }

    pub(super) fn extra_dirty_nodes(&self, dirty_nodes: &BTreeSet<i64>) -> BTreeSet<i64> {
        self.incoming_sources
            .difference(dirty_nodes)
            .copied()
            .collect()
    }

    pub(super) fn render_set(
        &self,
        nodes: &[EncodeNode],
        plans: &BTreeMap<i64, NodePlan>,
        dirty_nodes: &BTreeSet<i64>,
        existing: &BTreeMap<String, ExistingFile<'_>>,
    ) -> BTreeSet<i64> {
        let mut render_set = self.rekeyed.clone();
        render_set.extend(&self.incoming_sources);
        for node in nodes {
            if render_set.contains(&node.id) {
                continue;
            }
            let plan = plans
                .get(&node.id)
                .expect("the plan loop planned every node");
            if dirty_nodes.contains(&node.id) || !existing.contains_key(plan.path.as_str()) {
                render_set.insert(node.id);
            }
        }
        render_set
    }
}

pub(crate) fn prepare_incremental(
    input: &IncrementalPrepareInput<'_>,
    record: &MarkdownRecord,
    explicit_bodies: Option<&MarkdownBodyProperties>,
) -> Result<IncrementalPrepare> {
    match prepare_incremental_inner(input, record, explicit_bodies) {
        Ok(ready) => Ok(ready),
        Err(Decline::Fallback) => Ok(IncrementalPrepare::Declined),
        Err(Decline::Error(error)) => Err(error),
    }
}

fn prepare_incremental_inner(
    input: &IncrementalPrepareInput<'_>,
    record: &MarkdownRecord,
    explicit_bodies: Option<&MarkdownBodyProperties>,
) -> std::result::Result<IncrementalPrepare, Decline> {
    let ResolvedBodies {
        materialized: bodies,
        ..
    } = resolve_unchanged_bodies(explicit_bodies, &record.bodies)?;

    let existing_folded = folded_paths(input.existing_paths.iter().map(String::as_str));
    let rekey = RekeyPlan::from_dirty(
        &input.graph.nodes,
        &input.graph.rels,
        input.dirty_nodes,
        &record.learned,
        &bodies,
        &existing_folded,
    )?;
    let extra_dirty_nodes = rekey.extra_dirty_nodes(input.dirty_nodes);

    let mut paths_to_load = BTreeSet::new();
    for id in input.dirty_nodes.iter().chain(&extra_dirty_nodes) {
        let Some(key) = input.recorded_keys.get(id) else {
            continue;
        };
        let path = path_for_vault_key(key)?;
        if input.existing_paths.contains(&path) {
            paths_to_load.insert(path);
        }
    }

    Ok(IncrementalPrepare::Ready {
        extra_dirty_nodes,
        paths_to_load,
    })
}

pub(super) fn retain_untouched_embeddings(
    previous: &BTreeMap<EmbeddingKey, Json>,
    nodes: &[EncodeNode],
    plans: &BTreeMap<i64, NodePlan>,
    render_set: &BTreeSet<i64>,
    vector_props: &BTreeSet<(String, String)>,
) -> std::result::Result<BTreeMap<EmbeddingKey, Json>, Decline> {
    if previous.is_empty() && vector_props.is_empty() {
        return Ok(BTreeMap::new());
    }
    let vector_set: BTreeSet<(&str, &str)> = vector_props
        .iter()
        .map(|(label, prop)| (label.as_str(), prop.as_str()))
        .collect();
    let previous_keys: BTreeSet<(&str, &str)> = previous
        .keys()
        .map(|key| (key.vault_key.as_str(), key.property.as_str()))
        .collect();
    let mut untouched_labels: BTreeMap<&str, &str> = BTreeMap::new();
    for node in nodes {
        if render_set.contains(&node.id) {
            continue;
        }
        let plan = plans
            .get(&node.id)
            .expect("the plan loop planned every node");
        untouched_labels.insert(plan.vault_key.as_str(), plan.primary.as_str());
        for prop in node_embeddings(node, &plan.primary, vector_props) {
            if !previous_keys.contains(&(plan.vault_key.as_str(), prop)) {
                return Err(Decline::Fallback);
            }
        }
    }
    let mut retained = BTreeMap::new();
    for (entry_key, value) in previous {
        let Some(&label) = untouched_labels.get(entry_key.vault_key.as_str()) else {
            continue;
        };
        if !vector_set.contains(&(label, entry_key.property.as_str())) {
            return Err(Decline::Fallback);
        }
        retained.insert(entry_key.clone(), value.clone());
    }
    Ok(retained)
}

pub(super) fn changes_since_partial(
    existing: &BTreeMap<String, ExistingFile<'_>>,
    planned_paths: &BTreeSet<&str>,
    rendered: &BTreeMap<String, Vec<u8>>,
) -> std::result::Result<Vec<views::Change>, Decline> {
    let mut changes = Vec::new();
    for (path, bytes) in rendered {
        match existing.get(path.as_str()) {
            None => changes.push(views::Change::Added(path.clone())),
            Some(ExistingFile::PathOnly) => return Err(Decline::Fallback),
            Some(ExistingFile::Loaded(current)) if *current != bytes.as_slice() => {
                changes.push(views::Change::Changed(path.clone()));
            }
            Some(ExistingFile::Loaded(_)) => {}
        }
    }
    append_removed(
        existing.keys().map(String::as_str),
        planned_paths,
        &mut changes,
    );
    Ok(changes)
}
