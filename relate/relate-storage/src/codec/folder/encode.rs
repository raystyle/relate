//! The folder store's encode half (ADR-0834 §7, ADR-0877): the
//! checkpoint's plan — the codec's patch over the guarded files, checked
//! and keyed, its views beside them — applied under the journal.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use relate_core::{CancellableGuard, CancellableLock, Node, Result};
use relate_engine_api::{CheckpointDirty, CheckpointTheater, GraphExport};
use relate_model::folder_codec::{
    CodecOntology, CodecState, EncodeGraph, EncodeInput, Encoded, FolderFile, FolderPatch, NodeKey,
};

use super::identity::{rel_identities, RelKey};
use super::{
    check_codec_path, check_codec_write_path, check_identity, codec_failure, encode_graph,
    folder_error, require_open, vector_properties_of, EncodeBaseline, FolderCheckpoint,
    FolderFiles, FolderOpen, LoadedFolder,
};
use crate::codec::catalog::{self, CatalogWire};
use crate::codec::cut::CheckpointCut;
use crate::codec::model::SnapshotContents;
use crate::codec::paths::fold_path;
use crate::codec::sidecar::{
    apply_journaled_delta, read_walked, stat_first_census, vault_stats, ApplyDelta, DeltaIntent,
    FileStat, GuardedFiles, IdAssigner, IdKind, SidecarManifest, StatFirstCensus, WalkedPath,
};
use crate::StoreTarget;

mod incremental;

struct PlannedCheckpoint {
    patch: ValidatedPatch,
    stats: BTreeMap<String, FileStat>,
    ontology: Option<Arc<CodecOntology>>,
}

struct ValidatedPatch {
    writes: GuardedFiles,
    deletes: Vec<String>,
    keys: BTreeMap<i64, String>,
    state: CodecState,
}

impl ValidatedPatch {
    fn fold_into(
        &mut self,
        class: &FolderFiles<'_>,
        stats: &mut BTreeMap<String, FileStat>,
        is_unchanged: impl Fn(&str, &[u8]) -> bool,
    ) {
        self.writes.retain(|path, bytes| !is_unchanged(path, bytes));
        for path in &self.deletes {
            if !class.is_view(path) {
                stats.remove(path);
            }
        }
        for (path, bytes) in &self.writes {
            if class.is_view(path) {
                continue;
            }
            let next = FileStat::of(bytes);
            if stats.get(path) != Some(&next) {
                stats.insert(path.clone(), next);
            }
        }
    }
}

struct Census<'a> {
    target: &'a StoreTarget,
    open: &'a FolderOpen,
    class: FolderFiles<'a>,
    last_load: Option<LoadedFolder>,
    previous: Option<SidecarManifest>,
    paths: Vec<WalkedPath>,
    views: Vec<String>,
    recorded: BTreeMap<i64, String>,
    snapshot_ts: u64,
    contents: SnapshotContents,
    theater: CheckpointTheater,
    graph: EncodeGraph,
    dirty: CheckpointDirty,
    vector_properties: BTreeSet<(String, String)>,
    _io: CancellableGuard<&'a CancellableLock>,
}

impl<'a> Census<'a> {
    fn take(target: &'a StoreTarget, cut: &CheckpointCut<'_>) -> Result<Self> {
        let open = require_open(target)?;
        let io = open.hold_io(None)?;
        let last_load = open.last_load();
        let class = match &last_load {
            Some(loaded) => FolderFiles::over(open, loaded),
            None => FolderFiles::unloaded(target, open, cut.markdown_exclude())?,
        };
        class.recover(target)?;
        let StatFirstCensus {
            previous,
            paths,
            views,
        } = stat_first_census(target, &class)?;
        check_identity(&class, previous.as_ref().map(|manifest| &manifest.codec))?;
        let snapshot_ts = cut.snapshot_ts();
        let contents = SnapshotContents::from_graph(cut, snapshot_ts)?;
        let theater = cut.checkpoint_theater_for_write()?;
        let vector_properties =
            vector_properties_of(contents.indexes.iter().map(|i| i.name.as_str()), &theater);
        let dirty = cut.checkpoint_dirty();
        let recorded: BTreeMap<i64, String> = previous
            .iter()
            .flat_map(|manifest| &manifest.node_ids)
            .map(|(key, id)| (*id, key.clone()))
            .collect();
        let graph = encode_graph(&contents.nodes, &contents.relationships, &recorded)?;
        Ok(Self {
            target,
            open,
            class,
            last_load,
            previous,
            paths,
            views,
            recorded,
            snapshot_ts,
            contents,
            theater,
            graph,
            dirty,
            vector_properties,
            _io: io,
        })
    }

    fn baseline(&self) -> Option<(&LoadedFolder, &SidecarManifest)> {
        match (&self.last_load, &self.previous) {
            (Some(loaded), Some(previous)) if previous.guards_store_files => {
                Some((loaded, previous))
            }
            _ => None,
        }
    }
}

fn validate_encoded(
    census: &Census<'_>,
    encoded: Encoded,
    store_paths: &BTreeSet<String>,
    existing_data_paths: &BTreeSet<String>,
    ontology: Option<&CodecOntology>,
) -> Result<ValidatedPatch> {
    let Encoded { patch, state } = encoded;
    SidecarManifest::admit_state(&census.class, &state)?;
    let FolderPatch {
        writes,
        deletes,
        keys,
    } = patch;
    let (view_writes, data_writes): (Vec<FolderFile>, Vec<FolderFile>) = writes
        .into_iter()
        .partition(|file| census.class.is_view(&file.path));
    let (mut writes, mut deletes) = validate_patch_paths(
        census.target,
        &census.class,
        store_paths,
        existing_data_paths,
        data_writes,
        deletes,
        ontology,
    )?;
    let views = plan_views(&census.class, view_writes)?;
    let keys = check_keys(
        &census.class,
        &census.contents.nodes,
        census.recorded.clone(),
        keys,
    )?;
    for view in &census.views {
        if !views.contains_key(view) {
            deletes.push(view.clone());
        }
    }
    writes.extend(views);
    Ok(ValidatedPatch {
        writes,
        deletes,
        keys,
        state,
    })
}

fn plan_full(census: &Census<'_>) -> Result<PlannedCheckpoint> {
    let class = &census.class;
    let walked_files = read_walked(&*census.target.vfs(), &census.paths)?;
    let mut stats = vault_stats(&walked_files);
    let existing_all: GuardedFiles = walked_files
        .into_iter()
        .map(|file| (file.walked.path, file.bytes))
        .collect();
    let (store_files, files) = class.split(existing_all);
    let store_paths: BTreeSet<String> = store_files.keys().cloned().collect();
    let existing_data: BTreeMap<&str, &[u8]> = files
        .iter()
        .map(|file| (file.path.as_str(), file.bytes.as_slice()))
        .collect();
    let existing_data_paths: BTreeSet<String> =
        files.iter().map(|file| file.path.clone()).collect();

    let ontology = match census.baseline() {
        Some((loaded, _)) => loaded.ontology.clone(),
        None => class
            .for_codec(|| class.committed(census.target, &store_files))?
            .map(Arc::new),
    };

    let empty = CodecState::default();
    let state = census
        .previous
        .as_ref()
        .map_or(&empty, |manifest| &manifest.state);
    let encoded = class
        .codec()
        .encode(EncodeInput {
            files: &files,
            graph: &census.graph,
            ontology: ontology.as_deref(),
            state,
            vector_properties: &census.vector_properties,
        })
        .map_err(|e| codec_failure(class.name(), "encode", e))?;
    let mut patch = validate_encoded(
        census,
        encoded,
        &store_paths,
        &existing_data_paths,
        ontology.as_deref(),
    )?;
    patch.fold_into(class, &mut stats, |path, bytes| {
        existing_data.get(path).is_some_and(|old| *old == bytes)
    });

    Ok(PlannedCheckpoint {
        patch,
        stats,
        ontology,
    })
}

pub(crate) fn checkpoint_at(
    target: &StoreTarget,
    cut: &CheckpointCut<'_>,
) -> Result<crate::version::PublishedMarker> {
    let census = Census::take(target, cut)?;
    let planned = match incremental::try_plan(&census)? {
        Some(planned) => planned,
        None => plan_full(&census)?,
    };
    let PlannedCheckpoint {
        patch,
        stats,
        ontology,
    } = planned;
    let ids = stable_ids(&census.contents, &patch.keys)?;

    let ontology_doc = cut.ontology_document();
    let value_encoding = census.contents.write_version(ontology_doc.is_some());
    let envelope = Envelope {
        checkpoint_lsn: cut.lsn(),
        commit_ts: census.snapshot_ts,
        value_encoding: Some(value_encoding),
        catalog: catalog::to_json(&census.contents, &census.theater),
        theater: Some(census.theater),
        ontology: ontology_doc.map(str::to_owned),
        state: patch.state,
    };

    let selection: BTreeSet<String> = stats
        .keys()
        .filter(|path| !census.class.is_store_file(path))
        .cloned()
        .collect();
    let manifest = folder_manifest(&census.class, envelope, stats, ids);

    let mut preimage_paths: BTreeSet<String> = census
        .paths
        .iter()
        .map(|walked| walked.path.clone())
        .collect();
    preimage_paths.extend(census.views.iter().cloned());

    let mut intents = Vec::with_capacity(patch.writes.len() + patch.deletes.len());
    for (path, bytes) in &patch.writes {
        intents.push(DeltaIntent::Write(path.as_str(), bytes.as_slice()));
    }
    for path in &patch.deletes {
        intents.push(DeltaIntent::Delete(path.as_str()));
    }

    let published = {
        let _applying = census.open.applying(&census._io)?;
        apply_journaled_delta(
            target,
            &census.class,
            cut,
            ApplyDelta {
                preimage_paths: &preimage_paths,
                intents: &intents,
            },
            manifest,
        )?
    };
    census.open.record_checkpoint(LoadedFolder::new(
        &census.class,
        FolderCheckpoint {
            lsn: cut.lsn(),
            ts: census.snapshot_ts,
        },
        Arc::new(selection),
        published.files,
        patch.keys,
        ontology,
        EncodeBaseline::Incremental {
            vector_properties: Arc::new(census.vector_properties),
        },
    ));
    Ok(crate::version::PublishedMarker::ValueEncoding(
        value_encoding,
    ))
}

struct Envelope {
    checkpoint_lsn: u64,
    commit_ts: u64,
    value_encoding: Option<u64>,
    catalog: CatalogWire,
    theater: Option<CheckpointTheater>,
    ontology: Option<String>,
    state: CodecState,
}

struct StableIds {
    nodes: IdAssigner,
    rels: IdAssigner,
}

fn folder_manifest(
    class: &FolderFiles<'_>,
    envelope: Envelope,
    files: BTreeMap<String, FileStat>,
    ids: StableIds,
) -> SidecarManifest {
    let Envelope {
        checkpoint_lsn,
        commit_ts,
        value_encoding,
        catalog,
        theater,
        ontology,
        state,
    } = envelope;
    SidecarManifest {
        codec: class.identity(),
        checkpoint_lsn,
        commit_ts,
        value_encoding,
        next_node_id: ids.nodes.next_id(),
        next_rel_id: ids.rels.next_id(),
        catalog,
        theater,
        read_only: false,
        ontology,
        state,
        guards_store_files: true,
        exclude: class.exclusions.declared(),
        files,
        node_ids: ids.nodes.into_ids(),
        rel_ids: ids.rels.into_ids(),
    }
}

fn check_keys(
    class: &FolderFiles<'_>,
    nodes: &[Node],
    mut keys: BTreeMap<i64, String>,
    patch_keys: Vec<NodeKey>,
) -> Result<BTreeMap<i64, String>> {
    let name = class.name();
    let live: BTreeSet<i64> = nodes.iter().map(|node| node.id).collect();
    keys.retain(|id, _| live.contains(id));
    let mut rekeyed = BTreeSet::new();
    for NodeKey { id, key } in patch_keys {
        if !live.contains(&id) {
            return Err(folder_error(
                name,
                format!("encode: a key names node {id}, which the graph does not hold"),
            ));
        }
        if !rekeyed.insert(id) {
            return Err(folder_error(
                name,
                format!("encode: the patch keys node {id} twice"),
            ));
        }
        keys.insert(id, key);
    }
    let mut taken = BTreeSet::new();
    for node in nodes {
        let key = keys.get(&node.id).ok_or_else(|| {
            folder_error(
                name,
                format!("encode: node {} was left without a key", node.id),
            )
        })?;
        if !taken.insert(key.as_str()) {
            return Err(folder_error(
                name,
                format!("encode: two nodes share the key '{key}'"),
            ));
        }
    }
    Ok(keys)
}

fn stable_ids(contents: &SnapshotContents, keys: &BTreeMap<i64, String>) -> Result<StableIds> {
    let key_of = |id: i64| {
        keys.get(&id)
            .map(String::as_str)
            .expect("check_keys keyed every live node, and an endpoint is one")
    };
    let mut nodes = IdAssigner::new(IdKind::Node, contents.next_node_id)?;
    for (id, key) in keys {
        nodes.assign(Some(*id), key)?;
    }
    let rel_keys = contents
        .relationships
        .iter()
        .map(|rel| {
            RelKey::new(
                key_of(rel.start),
                rel.rel_type(),
                key_of(rel.end),
                rel.properties(),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let mut rels = IdAssigner::new(IdKind::Relationship, contents.next_rel_id)?;
    for (identity, rel) in rel_identities(&rel_keys.iter().collect::<Vec<_>>())
        .iter()
        .zip(&contents.relationships)
    {
        rels.assign(Some(rel.id), identity)?;
    }
    Ok(StableIds { nodes, rels })
}

const PATCH_PATH: &str = "encode: the patch path";

fn validate_patch_paths(
    target: &StoreTarget,
    class: &FolderFiles<'_>,
    store_paths: &BTreeSet<String>,
    existing_data_paths: &BTreeSet<String>,
    writes: Vec<FolderFile>,
    deletes: Vec<String>,
    ontology: Option<&CodecOntology>,
) -> Result<(GuardedFiles, Vec<String>)> {
    let name = class.name();
    let mut planned_paths: BTreeSet<String> = store_paths
        .iter()
        .chain(existing_data_paths.iter())
        .cloned()
        .collect();
    let mut deleted = BTreeSet::new();
    let mut delete_list = Vec::with_capacity(deletes.len());
    for path in deletes {
        check_codec_path(class, PATCH_PATH, &path)?;
        if !existing_data_paths.contains(&path) {
            return Err(folder_error(
                name,
                format!("encode: deletes '{path}', which the folder does not hold"),
            ));
        }
        if !deleted.insert(path.clone()) {
            return Err(folder_error(
                name,
                format!("encode: the patch deletes '{path}' twice"),
            ));
        }
        planned_paths.remove(&path);
        delete_list.push(path);
    }
    let mut written = BTreeSet::new();
    let mut data_writes = GuardedFiles::new();
    for FolderFile { path, bytes } in writes {
        check_codec_write_path(class, PATCH_PATH, &path)?;
        refuse_excluded(class, &path)?;
        if deleted.contains(&path) || !written.insert(path.clone()) {
            return Err(folder_error(
                name,
                format!("encode: the patch names '{path}' twice"),
            ));
        }
        planned_paths.insert(path.clone());
        data_writes.insert(path, bytes);
    }
    let fresh: Vec<String> = written
        .iter()
        .filter(|path| !existing_data_paths.contains(*path))
        .cloned()
        .collect();
    refuse_unselected(class, &fresh, ontology)?;
    refuse_unread(target, class, &fresh, &deleted)?;
    refuse_folded_collisions(class, &planned_paths, &written)?;
    Ok((data_writes, delete_list))
}

fn refuse_unread(
    target: &StoreTarget,
    class: &FolderFiles<'_>,
    fresh: &[String],
    deleted: &BTreeSet<String>,
) -> Result<()> {
    let vfs = target.vfs();
    let renamed: BTreeSet<String> = deleted.iter().map(|path| fold_path(path)).collect();
    for path in fresh {
        if !renamed.contains(&fold_path(path)) && vfs.exists(path)? {
            return Err(folder_error(
                class.name(),
                format!(
                    "encode: the patch writes '{path}', which the folder holds but the load did \
                     not read; the folder changed on disk while the database was open; close the \
                     database, let your edits in, and reopen"
                ),
            ));
        }
    }
    Ok(())
}

fn refuse_unselected(
    class: &FolderFiles<'_>,
    fresh: &[String],
    ontology: Option<&CodecOntology>,
) -> Result<()> {
    if fresh.is_empty() {
        return Ok(());
    }
    let chosen = class.select(fresh, ontology)?;
    match fresh.iter().find(|path| !chosen.contains(*path)) {
        Some(path) => Err(folder_error(
            class.name(),
            format!("encode: the patch path '{path}' is not one of the codec's selected files"),
        )),
        None => Ok(()),
    }
}

fn refuse_folded_collisions(
    class: &FolderFiles<'_>,
    planned_paths: &BTreeSet<String>,
    written: &BTreeSet<String>,
) -> Result<()> {
    if written.is_empty() {
        return Ok(());
    }
    let mut by_fold: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for path in planned_paths {
        by_fold.entry(fold_path(path)).or_default().push(path);
    }
    for path in written {
        let Some(twins) = by_fold.get(&fold_path(path)) else {
            return Err(relate_core::Error::internal(format!(
                "encode: written path '{path}' missing from planned fold index"
            )));
        };
        if let Some(other) = twins.iter().find(|other| **other != path) {
            return Err(folder_error(
                class.name(),
                format!(
                    "encode: the patch writes '{path}', which is the same file as '{other}' on \
                     a case-insensitive or normalizing filesystem"
                ),
            ));
        }
    }
    Ok(())
}

fn plan_views(class: &FolderFiles<'_>, writes: Vec<FolderFile>) -> Result<GuardedFiles> {
    let mut views = GuardedFiles::new();
    for FolderFile { path, bytes } in writes {
        check_codec_write_path(class, PATCH_PATH, &path)?;
        refuse_excluded(class, &path)?;
        if views.insert(path.clone(), bytes).is_some() {
            return Err(folder_error(
                class.name(),
                format!("encode: the patch names '{path}' twice"),
            ));
        }
    }
    Ok(views)
}

fn refuse_excluded(class: &FolderFiles<'_>, path: &str) -> Result<()> {
    let exclusions = class.exclusions();
    if exclusions.excludes(path) || exclusions.excludes_case_folded(path) {
        return Err(folder_error(
            class.name(),
            format!(
                "encode: the patch writes '{path}', which the store's exclude list keeps out of \
                 the walk; move what the codec writes there, or change the list in {}",
                relate_core::STORE_CONFIG_FILE
            ),
        ));
    }
    Ok(())
}
