//! The system under test and the model's own record of what it did.
//!
//! [`Run`] drives a real [`Wal`] and the real checkpoint publication over a
//! [`CrashVfs`]. Alongside the VFS trace it keeps a [`Model`]: the commits,
//! the byte writes each commit frame made, and the manifest bytes each
//! checkpoint published. The oracles read the model and the trace; they never
//! run the WAL scanner to learn what a crash image should recover to.

use std::collections::BTreeMap;
use std::sync::Arc;

use relate_core::{PropertyMap, Value};
use relate_executor::{Graph, RedoOp};
use relate_storage::{
    checkpoint_with_lsn, open_store, MemoryVfs, SnapshotCodecKind, StoreTarget, Vfs, Wal,
};
use relate_test_support::crash_vfs::{
    crash_image, Annotation, CrashImage, CrashPolicy, CrashState, CrashVfs, EntryDurability,
    Persistence, VfsEvent,
};

use crate::facts::CodecFacts;
use crate::oracle::recovered_prefix;
use crate::state_support::state_json;

/// The policy a kill image is built under: syncing a file persists its entry.
pub const KILL_POLICY: CrashPolicy = CrashPolicy::pessimistic(EntryDurability::FileSyncPersists);

/// The image a kill of `vfs` leaves right now.
pub fn kill_image(vfs: &CrashVfs) -> CrashImage {
    let trace = vfs.trace();
    crash_image(&trace, trace.len(), &Persistence::Kill, &KILL_POLICY).expect("kill image")
}

/// Declares [`Step`] and [`ALPHABET`] from one variant list, so a new step
/// cannot be left out of the enumeration.
macro_rules! steps {
    ($($(#[$doc:meta])* $variant:ident),+ $(,)?) => {
        /// The finite transition alphabet the exhaustive driver enumerates.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Step {
            $($(#[$doc])* $variant,)+
        }

        /// Every step, power cut last; the one-epoch sweeps use
        /// [`ALPHABET`], which drops it.
        pub const CUT_ALPHABET: &[Step] = &[$(Step::$variant),+];
    };
}

steps! {
    /// Append commit shape A (one node), no barrier.
    AppendA,
    /// Append commit shape B (two nodes, a relationship, a property), no barrier.
    AppendB,
    /// The durability barrier on the active segment (stands in for a group sync).
    Sync,
    /// `Wal::rotate`: barrier the old segment, sync the new magic.
    Rotate,
    /// `Wal::rotate_relaxed`: the Snapshot-mode rotation, no barrier at all.
    RotateRelaxed,
    /// The checkpoint publication: rotate, pin, dump, recycle.
    Checkpoint,
    /// Drop the handle and run the recovery open on the live store.
    Restart,
    /// A power loss: the store continues on the pessimistic image (nothing
    /// unsynced survives) as a new epoch, the model rebased to what the image
    /// recovers to (ADR-0985). Only [`CUT_ALPHABET`] holds it.
    PowerCut,
}

/// Why a run stopped where the model cannot judge it. Each is counted by the
/// sweep and named in its report: a stop is a stated limit of the tier, never
/// a silent skip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stop {
    /// A cut image holds a manifest no checkpoint published (a finding of the
    /// shorter sequence).
    CutImageUnexplained,
    /// A cut image does not open (a finding of the shorter sequence).
    CutOpenFailed,
    /// A cut image opens to a state other than the model's (a finding of the
    /// shorter sequence).
    CutRecoveredElsewhere,
    /// A checkpoint whose pin is below the store's LSN: the engine dumps the
    /// live graph under the lower label, and the oracle has no data-LSN
    /// notion (ADR-0985).
    StalePin,
    /// The image a killed step left holds a manifest no checkpoint published.
    KillImageUnexplained,
    /// The image a killed step left does not open.
    KillOpenFailed,
    /// The image a killed step left opens to other than the model's prefix
    /// (the relaxed rotation's hole, H1, or a restart's adopted segment, H8).
    KillRecoveredElsewhere,
}

/// The steps of the one-epoch sweeps: every step but the power cut.
pub const ALPHABET: &[Step] = match CUT_ALPHABET.split_last() {
    Some((Step::PowerCut, rest)) => rest,
    _ => panic!("the power cut is the last step"),
};

/// The steps since the last power cut: the ones that can have caused what an
/// image of the current epoch shows (a rotation before a cut left its bytes
/// in a world that no longer exists).
pub fn epoch_steps(steps: &[Step]) -> &[Step] {
    match steps.iter().rposition(|step| *step == Step::PowerCut) {
        Some(cut) => &steps[cut + 1..],
        None => steps,
    }
}

/// The policy the cut image is built under: syncing a file persists its entry.
pub const CUT_POLICY: CrashPolicy = KILL_POLICY;

/// The shape of one appended commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// One node.
    A,
    /// Two nodes, a relationship, a property.
    B,
}

/// One commit: its LSN, its ops, and the bytes its frame wrote as the trace
/// recorded them.
#[derive(Clone, Debug)]
pub struct Commit {
    pub lsn: u64,
    pub ops: Vec<RedoOp>,
    /// `(path, offset, bytes)` of every write the append made.
    pub writes: Vec<(String, u64, Vec<u8>)>,
    /// Trace length right after the append returned.
    pub end_idx: usize,
}

impl Commit {
    /// The one segment path the frame lives in.
    pub fn path(&self) -> &str {
        &self.writes.first().expect("an append writes bytes").0
    }

    /// Whether every byte the frame wrote is present in `img`.
    pub fn complete_in(&self, img: &CrashImage) -> bool {
        self.writes.iter().all(|(path, off, data)| {
            img.file(path).is_some_and(|bytes| {
                let (start, end) = (*off as usize, *off as usize + data.len());
                bytes.len() >= end && &bytes[start..end] == data.as_slice()
            })
        })
    }
}

/// The model's record of a run.
#[derive(Clone, Debug, Default)]
pub struct Model {
    /// The codec the run publishes checkpoints under: it names where the
    /// anchor and the WAL live (see [`CodecFacts`]).
    pub codec: SnapshotCodecKind,
    pub commits: Vec<Commit>,
    /// `(manifest path, manifest bytes, checkpoint LSN)` per publication.
    pub manifests: Vec<(String, Vec<u8>, u64)>,
    /// `(graph.json bytes, checkpoint LSN)` per JSON-codec publication.
    pub graph_json: Vec<(Vec<u8>, u64)>,
    /// Trace length at the start of each live restart's open.
    pub restarts: Vec<usize>,
}

impl Model {
    /// The per-codec facts of the run's codec.
    pub fn facts(&self) -> CodecFacts {
        CodecFacts::of(self.codec)
    }

    /// The checkpoint LSN a pending journal intent would roll the store
    /// forward to, for a codec whose publication is journaled (the markdown
    /// vault, ADR-0406 section 5): the intent is the full new manifest, and an
    /// open that finds the store matching it publishes it, so the image
    /// recovers to that checkpoint although its manifest still names the
    /// previous one. `Ok(None)` when the codec has no journal or the image
    /// holds no intent (or one the engine cannot read, which its open reports
    /// itself); an intent naming an LSN no checkpoint of the run published is
    /// an error, never a guessed LSN.
    pub fn roll_forward_lsn(&self, img: &CrashImage) -> Result<Option<u64>, String> {
        let Some(bytes) = self
            .facts()
            .journal_intent()
            .and_then(|path| img.file(path))
        else {
            return Ok(None);
        };
        let Some(lsn) = serde_json::from_slice::<serde_json::Value>(bytes)
            .ok()
            .and_then(|intent| intent["checkpoint_lsn"].as_u64())
        else {
            return Ok(None);
        };
        if self
            .manifests
            .iter()
            .any(|(_, _, published)| *published == lsn)
        {
            Ok(Some(lsn))
        } else {
            Err(format!(
                "the journal intent names checkpoint LSN {lsn}, which no checkpoint published"
            ))
        }
    }

    /// Whether `path` is inside the codec's WAL directory.
    pub fn is_wal_path(&self, path: &str) -> bool {
        path.strip_prefix(self.facts().wal_dir())
            .is_some_and(|rest| rest.starts_with('/'))
    }

    /// `c(I)`: the checkpoint LSN of the manifest in `img`, from the bytes the
    /// model recorded each publication writing. An image holding manifest
    /// bytes no checkpoint published is an error, never a guessed LSN.
    pub fn checkpoint_lsn(&self, img: &CrashImage) -> Result<u64, String> {
        if let Some(graph) = self.facts().payload_image().and_then(|path| img.file(path)) {
            return self
                .graph_json
                .iter()
                .rev()
                .find(|(recorded, _)| recorded.as_slice() == graph)
                .map(|(_, lsn)| *lsn)
                .ok_or_else(|| {
                    "the payload image holds bytes no checkpoint published".to_string()
                });
        }
        let Some(path) = self.manifests.first().map(|(p, _, _)| p.as_str()) else {
            // No checkpoint was recorded: an image holding a manifest anyway
            // holds bytes no checkpoint published, never checkpoint LSN 0.
            return match img.iter().find(|(path, _)| path.ends_with("manifest.json")) {
                Some((path, _)) => Err(format!(
                    "manifest {path} holds bytes no checkpoint published"
                )),
                None => Ok(0),
            };
        };
        match img.file(path) {
            None => Ok(0),
            Some(bytes) => self
                .manifests
                .iter()
                .find(|(_, recorded, _)| recorded == bytes)
                .map(|(_, _, lsn)| *lsn)
                .ok_or_else(|| format!("manifest {path} holds bytes no checkpoint published")),
        }
    }

    /// The canonical state of the first `upto` commits, built from the ops
    /// alone (no WAL, no snapshot, no scanner).
    pub fn prefix_graph(&self, upto: u64) -> Graph {
        let graph = Graph::default();
        for commit in self.commits.iter().filter(|c| c.lsn <= upto) {
            graph
                .apply_redo(commit.ops.clone(), commit.lsn)
                .expect("model apply");
        }
        graph
    }
}

/// What one epoch adds to a property value: larger than any LSN a sequence
/// reaches, so two epochs never produce the same value at one LSN.
const EPOCH_STRIDE: i64 = 1_000_000;

/// The ops of the commit shape `step` at `lsn` (ids derive from the LSN, so
/// no two commits collide and every sequence is applicable).
pub fn ops_for(shape: Shape, lsn: u64, epoch: u64) -> Vec<RedoOp> {
    let id = lsn as i64;
    // The property values carry the epoch, so a frame of an earlier epoch
    // that resurfaces at the same LSN replays to a different state.
    assert!(
        lsn < EPOCH_STRIDE as u64,
        "an LSN must stay below the epoch stride"
    );
    let tag = id + EPOCH_STRIDE * epoch as i64;
    let props =
        |k: &str, v: i64| PropertyMap::share(BTreeMap::from([(k.to_string(), Value::Int(v))]));
    match shape {
        Shape::A => vec![RedoOp::CreateNode {
            id,
            labels: vec!["A".to_string()].into(),
            properties: props("v", tag),
        }],
        Shape::B => vec![
            RedoOp::CreateNode {
                id,
                labels: vec!["B".to_string()].into(),
                properties: PropertyMap::share(BTreeMap::new()),
            },
            RedoOp::CreateNode {
                id: id + 1000,
                labels: vec!["B".to_string()].into(),
                properties: PropertyMap::share(BTreeMap::new()),
            },
            RedoOp::CreateRel {
                id,
                start: id,
                end: id + 1000,
                rel_type: "R".to_string(),
                properties: props("w", tag),
            },
            RedoOp::SetNodeProp {
                id,
                key: "p".to_string(),
                value: Value::Int(tag),
            },
        ],
    }
}

/// The canonical tagged state of `graph` as the sweep compares it under `codec`.
///
/// The one place a codec's representation differs from the model's:
/// a codec's id allocators can read back above a graph built from ops (the
/// vault seeds both at 1 on every open, a graph from ops starts them at 0). A store holding no node, or no
/// relationship, therefore reads back with the allocator at 1 where the model
/// holds 0 (a representation difference, not a lost commit: no id is
/// reused). The allocators are compared as `max(counter, floor)`, the floor being the codec's own
/// ([`CodecFacts::id_allocator_floor`]).
pub fn codec_state(codec: SnapshotCodecKind, graph: &Graph) -> serde_json::Value {
    let mut state = state_json(graph);
    let floor = CodecFacts::of(codec).id_allocator_floor();
    for key in ["next_node_id", "next_rel_id"] {
        let counter = state[key].as_u64().expect("an allocator is a number");
        state[key] = serde_json::json!(counter.max(floor));
    }
    state
}

/// [`ops_for`] under the codec's own constraints on what a node must carry.
///
/// The markdown vault names each node's file from a required, unique `name`
/// property (ADR-0406), so its workload gives every node one: the ops the
/// vault cannot represent are narrowed away for this codec only, every other
/// property value and shape is unchanged. The name embeds the epoch, so a
/// frame of an earlier epoch that resurfaces still replays to another state.
pub fn ops_for_codec(codec: SnapshotCodecKind, shape: Shape, lsn: u64, epoch: u64) -> Vec<RedoOp> {
    let mut ops = ops_for(shape, lsn, epoch);
    if CodecFacts::of(codec).names_nodes() {
        for op in &mut ops {
            if let RedoOp::CreateNode { id, properties, .. } = op {
                let mut named: BTreeMap<String, Value> = properties
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect();
                named.insert(
                    "name".to_string(),
                    Value::String(format!("n{id}e{epoch}").into()),
                );
                *properties = PropertyMap::share(named);
            }
        }
    }
    ops
}

/// A live store on a [`CrashVfs`] plus the model of what was done to it.
pub struct Run {
    pub vfs: Arc<CrashVfs>,
    target: StoreTarget,
    wal: Option<Wal>,
    pub model: Model,
    codec: SnapshotCodecKind,
    /// Power cuts so far; salts the ops of the commits appended after them.
    epoch: u64,
    /// Set when the run went somewhere the model cannot judge, so it goes no further:
    /// a cut whose image did not recover to what the model says (a finding of
    /// the shorter sequence), or a checkpoint whose pin is below the store's
    /// LSN (see [`Run::checkpoint`]).
    stopped: Option<Stop>,
}

impl Run {
    /// Open a fresh store over `inner` (empty). The creating open is part of
    /// the trace.
    pub fn start(inner: Arc<dyn Vfs>, codec: SnapshotCodecKind) -> Self {
        let vfs = CrashVfs::over(inner, true);
        let target = StoreTarget::from_vfs_with_codec(Arc::clone(&vfs) as _, codec)
            .expect("target over CrashVfs");
        let (_graph, wal) = open_store::<Graph>(&target).expect("creating open");
        let mut model = Model {
            codec,
            ..Model::default()
        };
        // A manifest-anchored store (the vault) publishes its manifest at the
        // creating open, covering LSN 0: that publication is the first anchor.
        if model.facts().payload_image().is_none() {
            let anchor = model.facts().anchor();
            if let Some(bytes) = kill_image(&vfs).file(anchor) {
                model
                    .manifests
                    .push((anchor.to_string(), bytes.to_vec(), 0));
            }
        }
        Self {
            vfs,
            target,
            wal: Some(wal),
            model,
            codec,
            epoch: 0,
            stopped: None,
        }
    }

    /// A run over a fresh memory disk.
    pub fn on_memory(codec: SnapshotCodecKind) -> Self {
        Self::start(Arc::new(MemoryVfs::new()), codec)
    }

    fn wal(&mut self) -> &mut Wal {
        self.wal.as_mut().expect("handle is open")
    }

    /// Whether the run stopped where the model cannot judge it.
    pub fn stopped(&self) -> Option<Stop> {
        self.stopped
    }

    /// Drive one transition on the real store and record it in the model.
    pub fn apply(&mut self, step: Step) {
        if self.stopped.is_some() {
            return;
        }
        match step {
            Step::AppendA => self.append(Shape::A),
            Step::AppendB => self.append(Shape::B),
            Step::Sync => {
                self.wal().sync().expect("sync");
            }
            Step::Rotate => {
                self.wal().rotate().expect("rotate");
            }
            Step::RotateRelaxed => {
                self.wal().rotate_relaxed().expect("rotate_relaxed");
            }
            Step::Checkpoint => self.checkpoint(),
            Step::Restart => self.restart(),
            Step::PowerCut => self.power_cut(),
        }
    }

    fn append(&mut self, shape: Shape) {
        self.append_attempt(shape).expect("append_record");
    }

    /// Append one commit. The model records it only when the call returned: a
    /// frame is three writes (checksum, length, payload) and the last is the
    /// call's final mutation, so a call the kill interrupted left a torn
    /// frame, which is no commit (the recovery open trims it).
    fn append_attempt(&mut self, shape: Shape) -> relate_core::Result<()> {
        let lsn = self.wal().lsn + 1;
        let ops = ops_for_codec(self.codec, shape, lsn, self.epoch);
        let begin = self.vfs.trace().len();
        self.vfs.mark(Annotation::new("append_begin", &[lsn]));
        let result = self.wal().append_record(lsn, &ops);
        self.vfs.mark(Annotation::new("append_end", &[lsn]));
        let trace = self.vfs.trace();
        let writes: Vec<_> = trace[begin..]
            .iter()
            .filter_map(|event| match event {
                VfsEvent::Write { path, off, data } => Some((path.clone(), *off, data.clone())),
                _ => None,
            })
            .collect();
        if result.is_ok() {
            self.model.commits.push(Commit {
                lsn,
                ops,
                writes,
                end_idx: trace.len(),
            });
        }
        result.map(|_| ())
    }

    /// Run `step` (not a checkpoint, restart or cut) with the process killed
    /// after `after` more mutating calls. A step that finishes inside the
    /// budget is a plain step; one the kill interrupts leaves its bytes in the
    /// trace, and the process restarts on them: the model keeps the commits
    /// the kill image recovers to, and the open must agree. Returns whether
    /// the kill interrupted the step (the sequence then holds a restart).
    pub fn apply_killed(&mut self, step: Step, after: usize) -> bool {
        if self.stopped.is_some() {
            return false;
        }
        self.vfs.arm_crash_after(after);
        let outcome = match step {
            Step::AppendA => self.append_attempt(Shape::A),
            Step::AppendB => self.append_attempt(Shape::B),
            Step::Sync => self.wal().sync().map(|_| ()),
            Step::Rotate => self.wal().rotate().map(|_| ()),
            Step::RotateRelaxed => self.wal().rotate_relaxed().map(|_| ()),
            Step::Checkpoint | Step::Restart | Step::PowerCut => {
                panic!("{step:?} is not killed mid-step")
            }
        };
        let killed = self.vfs.state() == CrashState::Dead;
        self.vfs.revive();
        match outcome {
            Ok(()) => return false,
            // An error the kill did not cause is the store's own, never a
            // crash to model.
            Err(error) if !killed => panic!("{step:?} failed without a kill: {error}"),
            Err(_) => {}
        }
        self.wal = None;
        self.model.restarts.push(self.vfs.trace().len());
        let img = kill_image(&self.vfs);
        let Ok(recovered) = recovered_prefix(&self.model, &img) else {
            self.stopped = Some(Stop::KillImageUnexplained);
            return true;
        };
        self.model
            .commits
            .retain(|commit| commit.lsn <= recovered.k);
        let Ok((graph, wal)) = open_store::<Graph>(&self.target) else {
            self.stopped = Some(Stop::KillOpenFailed);
            return true;
        };
        if wal.lsn != recovered.k
            || codec_state(self.codec, &graph)
                != codec_state(self.codec, &self.model.prefix_graph(recovered.k))
        {
            self.stopped = Some(Stop::KillRecoveredElsewhere);
            return true;
        }
        self.wal = Some(wal);
        true
    }

    /// The checkpoint publication, on the pin the WAL names.
    fn checkpoint(&mut self) {
        let wal = self.wal();
        wal.rotate().expect("rotate before pin");
        let (pin, _ts) = wal.checkpoint_pin();
        if pin < wal.lsn {
            // After a recovery that leaves a closed segment of already
            // checkpointed commits, the pin is 0 below the store's LSN: the
            // engine dumps the live graph under the lower label, and the
            // model's dump of `prefix(pin)` would be a different state. The
            // oracle has no data-LSN notion yet, so the run stops here.
            self.stopped = Some(Stop::StalePin);
            return;
        }
        let begin = self.vfs.trace().len();
        self.vfs.mark(Annotation::new("checkpoint_begin", &[pin]));
        let graph = self.model.prefix_graph(pin);
        checkpoint_with_lsn(&self.target, &graph, pin, None).expect("checkpoint dump");
        self.vfs
            .mark(Annotation::new("checkpoint_published", &[pin]));
        let trace = self.vfs.trace();
        let renames: Vec<(String, String)> = trace[begin..]
            .iter()
            .filter_map(|event| match event {
                VfsEvent::Rename { from, to } if to.ends_with("manifest.json") => {
                    Some((from.clone(), to.clone()))
                }
                _ => None,
            })
            .collect();
        for (from, to) in &renames[..renames.len().saturating_sub(1)] {
            let mut anchor_bytes = Vec::new();
            for ev in &trace[begin..] {
                if let VfsEvent::Write { path, off, data } = ev {
                    if path == from {
                        let end = *off as usize + data.len();
                        if anchor_bytes.len() < end {
                            anchor_bytes.resize(end, 0);
                        }
                        anchor_bytes[*off as usize..end].copy_from_slice(data);
                    }
                }
            }
            self.model.manifests.push((to.clone(), anchor_bytes, 0));
        }
        let manifest_path = renames
            .last()
            .map(|(_, to)| to.clone())
            .expect("a checkpoint publishes a manifest by rename");
        let kill = kill_image(&self.vfs);
        let bytes = kill
            .file(&manifest_path)
            .expect("the manifest exists after publication")
            .to_vec();
        if let Some(graph) = self
            .model
            .facts()
            .payload_image()
            .and_then(|path| kill.file(path))
        {
            self.model.graph_json.push((graph.to_vec(), pin));
        }
        self.model.manifests.push((manifest_path, bytes, pin));
        self.wal().recycle(pin).expect("recycle");
    }

    /// A power loss and the recovery open of what survived, as a new epoch on
    /// a fresh trace. The model keeps the commits the image recovers to, as
    /// frames the image holds durably (the new trace seeds them synced).
    fn power_cut(&mut self) {
        self.wal = None;
        let trace = self.vfs.trace();
        let img = crash_image(&trace, trace.len(), &Persistence::PowerLoss, &CUT_POLICY)
            .expect("power-cut image");
        let Ok(recovered) = recovered_prefix(&self.model, &img) else {
            self.stopped = Some(Stop::CutImageUnexplained);
            return;
        };
        let vfs = CrashVfs::over_image(&img, true).expect("the cut image seeds a disk");
        let target = StoreTarget::from_vfs_with_codec(Arc::clone(&vfs) as _, self.codec)
            .expect("target over the cut image");
        let Ok((graph, wal)) = open_store::<Graph>(&target) else {
            self.stopped = Some(Stop::CutOpenFailed);
            return;
        };
        self.model
            .commits
            .retain(|commit| commit.lsn <= recovered.k);
        for commit in &mut self.model.commits {
            commit.end_idx = 0;
        }
        self.model.restarts.clear();
        let state = codec_state(self.codec, &graph);
        if wal.lsn != recovered.k
            || state != codec_state(self.codec, &self.model.prefix_graph(recovered.k))
        {
            self.stopped = Some(Stop::CutRecoveredElsewhere);
            return;
        }
        self.epoch += 1;
        self.vfs = vfs;
        self.target = target;
        self.wal = Some(wal);
    }

    fn restart(&mut self) {
        self.wal = None;
        self.model.restarts.push(self.vfs.trace().len());
        let (graph, wal) = open_store::<Graph>(&self.target).expect("live restart");
        let head = wal.lsn;
        assert_eq!(
            codec_state(self.codec, &graph),
            codec_state(self.codec, &self.model.prefix_graph(head)),
            "INV-DUR-2: a live restart changed the state"
        );
        self.wal = Some(wal);
    }
}

/// What [`Run::checkpoint_the_live_graph`] leaves.
pub struct LiveCheckpoint {
    /// The pin the WAL named.
    pub pin: u64,
    /// The LSN of the graph dumped (the store's LSN).
    pub head: u64,
    /// The kill image after publication, before the recycle.
    pub before_recycle: CrashImage,
    /// The kill image after the recycle.
    pub after_recycle: CrashImage,
}

impl Run {
    /// The checkpoint the engine publishes: the live graph under the pin the
    /// WAL names, which can be below the store's LSN after a recovery.
    pub fn checkpoint_the_live_graph(&mut self) -> LiveCheckpoint {
        let head = self.wal().lsn;
        let live = self.model.prefix_graph(head);
        let wal = self.wal();
        wal.rotate().expect("rotate");
        let (pin, _ts) = wal.checkpoint_pin();
        checkpoint_with_lsn(&self.target, &live, pin, None).expect("dump");
        let before_recycle = kill_image(&self.vfs);
        self.wal().recycle(pin).expect("recycle");
        LiveCheckpoint {
            pin,
            head,
            before_recycle,
            after_recycle: kill_image(&self.vfs),
        }
    }
}
