use std::collections::{BTreeMap, BTreeSet};

use relate_core::Result;
use relate_model::folder_codec::{
    ExistingFile, IncrementalEncodeInput, IncrementalEncoded, IncrementalPrepare,
    IncrementalPrepareInput,
};

use super::super::identity::RelIdentity;
use super::super::{codec_failure, folder_error, EncodeBaseline, LoadedFolder};
use super::{validate_encoded, Census, PlannedCheckpoint};
use crate::codec::sidecar::{read_bytes, SidecarManifest};

fn incremental_baseline<'a>(
    census: &'a Census<'_>,
) -> Option<(&'a LoadedFolder, &'a SidecarManifest)> {
    let (loaded, previous) = census.baseline()?;
    let EncodeBaseline::Incremental {
        vector_properties: prev_vp,
    } = &loaded.baseline
    else {
        return None;
    };
    (**prev_vp == census.vector_properties).then_some((loaded, previous))
}

fn base_dirty_nodes(
    census: &Census<'_>,
    previous: &SidecarManifest,
) -> Result<Option<BTreeSet<i64>>> {
    let mut dirty_nodes: BTreeSet<i64> = census.dirty.nodes.iter().copied().collect();
    dirty_nodes.extend(census.open.pending_ids());

    let live_node_ids: BTreeSet<i64> = census.contents.nodes.iter().map(|node| node.id).collect();
    for &id in &live_node_ids {
        if !census.recorded.contains_key(&id) {
            dirty_nodes.insert(id);
        }
    }
    for &id in census.recorded.keys() {
        if !live_node_ids.contains(&id) {
            dirty_nodes.insert(id);
        }
    }

    let mut live_rel_ids: BTreeSet<i64> = BTreeSet::new();
    for rel in &census.contents.relationships {
        live_rel_ids.insert(rel.id);
        if census.dirty.rels.contains(&rel.id) {
            dirty_nodes.insert(rel.start);
            dirty_nodes.insert(rel.end);
        }
    }

    let deleted_dirty_rels: BTreeSet<i64> = census
        .dirty
        .rels
        .iter()
        .copied()
        .filter(|id| !live_rel_ids.contains(id))
        .collect();
    if !deleted_dirty_rels.is_empty() {
        for (identity, &rel_id) in &previous.rel_ids {
            if !deleted_dirty_rels.contains(&rel_id) {
                continue;
            }
            let Some(parsed) = RelIdentity::parse(identity) else {
                return Ok(None);
            };
            let start_id = *previous.node_ids.get(&parsed.start).ok_or_else(|| {
                folder_error(
                    census.class.name(),
                    format!(
                        "encode: sidecar relationship identity '{identity}' references missing start key '{}'",
                        parsed.start
                    ),
                )
            })?;
            let end_id = *previous.node_ids.get(&parsed.end).ok_or_else(|| {
                folder_error(
                    census.class.name(),
                    format!(
                        "encode: sidecar relationship identity '{identity}' references missing end key '{}'",
                        parsed.end
                    ),
                )
            })?;
            dirty_nodes.insert(start_id);
            dirty_nodes.insert(end_id);
        }
    }

    Ok(Some(dirty_nodes))
}

fn read_paths(
    census: &Census<'_>,
    paths: BTreeSet<String>,
    existing_data_paths: &BTreeSet<String>,
) -> Result<Vec<(String, Vec<u8>)>> {
    if let Some(stray) = paths
        .iter()
        .find(|path| !existing_data_paths.contains(path.as_str()))
    {
        return Err(folder_error(
            census.class.name(),
            format!("encode: incremental path '{stray}' is not among the existing folder files"),
        ));
    }
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let ordered: Vec<String> = paths.into_iter().collect();
    let refs: Vec<&str> = ordered.iter().map(String::as_str).collect();
    let bytes = read_bytes(&*census.target.vfs(), &refs)?;
    Ok(ordered.into_iter().zip(bytes).collect())
}

pub(super) fn try_plan(census: &Census<'_>) -> Result<Option<PlannedCheckpoint>> {
    let Some((loaded, previous)) = incremental_baseline(census) else {
        return Ok(None);
    };
    let Some(mut dirty_nodes) = base_dirty_nodes(census, previous)? else {
        return Ok(None);
    };

    let mut store_paths: BTreeSet<String> = BTreeSet::new();
    let mut existing_data_paths: BTreeSet<String> = BTreeSet::new();
    for walked in &census.paths {
        if census.class.is_store_file(&walked.path) {
            store_paths.insert(walked.path.clone());
        } else {
            existing_data_paths.insert(walked.path.clone());
        }
    }

    let paths_to_load = match census
        .class
        .codec()
        .prepare_incremental_encode(IncrementalPrepareInput {
            existing_paths: &existing_data_paths,
            dirty_nodes: &dirty_nodes,
            recorded_keys: &census.recorded,
            graph: &census.graph,
            state: &previous.state,
        })
        .map_err(|e| codec_failure(census.class.name(), "encode", e))?
    {
        IncrementalPrepare::Declined => return Ok(None),
        IncrementalPrepare::Ready {
            extra_dirty_nodes,
            paths_to_load,
        } => {
            dirty_nodes.extend(extra_dirty_nodes);
            paths_to_load
        }
    };

    let loaded_files = read_paths(census, paths_to_load, &existing_data_paths)?;
    let mut existing: BTreeMap<String, ExistingFile<'_>> = existing_data_paths
        .iter()
        .map(|path| (path.clone(), ExistingFile::PathOnly))
        .collect();
    for (path, bytes) in &loaded_files {
        existing.insert(path.clone(), ExistingFile::Loaded(bytes.as_slice()));
    }

    let encoded = match census
        .class
        .codec()
        .encode_incremental(IncrementalEncodeInput {
            existing: &existing,
            dirty_nodes: &dirty_nodes,
            graph: &census.graph,
            ontology: loaded.ontology.as_deref(),
            state: &previous.state,
            vector_properties: &census.vector_properties,
        })
        .map_err(|e| codec_failure(census.class.name(), "encode", e))?
    {
        IncrementalEncoded::Encoded(encoded) => encoded,
        IncrementalEncoded::Declined => return Ok(None),
    };

    let mut patch = validate_encoded(
        census,
        encoded,
        &store_paths,
        &existing_data_paths,
        loaded.ontology.as_deref(),
    )?;
    let mut stats = previous.files.clone();
    for walked in &census.paths {
        if let Some(stat) = stats.get_mut(&walked.path) {
            stat.mtime = walked.meta.mtime;
        }
    }
    patch.fold_into(&census.class, &mut stats, |path, bytes| {
        existing.get(path) == Some(&ExistingFile::Loaded(bytes))
    });

    Ok(Some(PlannedCheckpoint {
        patch,
        stats,
        ontology: loaded.ontology.clone(),
    }))
}
