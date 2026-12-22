//! Out-of-process RSS of each graph shape.
//!
//! Each filled shape is loaded to a fixed node and relationship count. The
//! logical memory limit stays as a ceiling: reaching it before that count
//! fails the run. Logical bytes come from an in-process database on a
//! filesystem directory that is dropped before the server starts. Disk bytes
//! are the full size of that directory after checkpoint, including the WAL.
//! RSS is read from the `relate serve` child's `/proc` status, never from
//! this process. The Bolt child uses its own directory next to the measured
//! one.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
use relate_test_support::sampling::process_status;
use serde::{Deserialize, Serialize};

use crate::serve_child::ServeChild;
use relate_test_support::bolt::client::Session;
use relate_test_support::relate_bin_or_default;

mod progress;
use crate::shapes::{
    mid_degree_hops, rss_matrix, FillCursor, GraphShape, IndexCounts, ShapeScale,
    DEFAULT_LOGICAL_TARGET_BYTES, DEFAULT_NODE_ATTRIBUTES, MID_DEGREE_LARGE_NODES,
};
use progress::{
    abbreviate, announce, begin_phase, begin_statement, clear_active, end_statement,
    format_elapsed, mark, progress, FillPhase, Heartbeat, Live,
};

pub const REPORT_SCHEMA_VERSION: u32 = 2;
const RSS_SAMPLES: usize = 5;
const SAMPLE_PAUSE: Duration = Duration::from_millis(50);

#[derive(Debug, Clone)]
pub struct MemoryShapeConfig {
    pub bolt_bin: PathBuf,
    /// Run directory. Each shape is stored at `<store>/<shape>`.
    pub store: PathBuf,
    pub out: Option<PathBuf>,
    /// Memory limit for each filled shape. MB in the CLI is 1024×1024 bytes.
    /// Ceiling for each filled shape. The load stops at [`shape_target`];
    /// reaching this limit first fails the run.
    pub logical_target_bytes: u64,
    /// Integer properties on every node. The first is `id`.
    pub attributes: u32,
    /// Text, point, and range indexes applied to every filled shape.
    pub indexes: IndexCounts,
}

impl Default for MemoryShapeConfig {
    fn default() -> Self {
        Self {
            bolt_bin: relate_bin_or_default(),
            store: default_store_uri(),
            out: None,
            logical_target_bytes: DEFAULT_LOGICAL_TARGET_BYTES,
            attributes: DEFAULT_NODE_ATTRIBUTES,
            indexes: IndexCounts::NONE,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ShapeSample {
    pub shape: String,
    pub index: String,
    pub nodes: u64,
    pub relationships: u64,
    pub logical_bytes: u64,
    /// Full size of this shape's database directory after checkpoint.
    /// Every file is counted, including the WAL.
    pub disk_bytes: u64,
    pub rss_bytes: u64,
    pub peak_rss_bytes: u64,
    pub baseline_rss_bytes: u64,
    pub attributed_rss_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ratio: Option<f64>,
    /// Given / When / Then text quoted by the compare document.
    #[serde(default)]
    pub scenario: ScenarioText,
}

/// The words a run and the pull-request comment share for one shape.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ScenarioText {
    pub given: String,
    pub when: String,
    pub then: String,
    pub outcome: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkloadKind {
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReportConfig {
    pub scale: String,
    pub logical_target_bytes: u64,
    /// Integer properties created on every node.
    pub attributes: u32,
    /// String attributes per node, each with a TEXT index.
    pub text_indexes: u32,
    /// Point attributes per node, each with a POINT index.
    pub point_indexes: u32,
    /// Integer attributes per node that carry a RANGE index.
    pub range_indexes: u32,
    /// Run directory. Shape stores are `<uri>/<shape>`.
    pub uri: String,
    /// cgroup memory max of this process, when the run is inside the baseline
    /// container. Absent on a host run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container_memory_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MemoryShapeReport {
    pub schema_version: u32,
    pub name: String,
    pub started_at: String,
    pub finished_at: String,
    pub workload: WorkloadKind,
    pub config: ReportConfig,
    pub shapes: Vec<ShapeSample>,
}

/// `/tmp/memory-shape-loadtest-<unix seconds>`. One directory per invocation.
pub fn default_store_uri() -> PathBuf {
    let run = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    PathBuf::from(format!("/tmp/memory-shape-loadtest-{run}"))
}

pub fn run(cfg: &MemoryShapeConfig) -> Result<MemoryShapeReport, String> {
    crate::memory::require_loadtest_preflight("memory-shape", "relate serve", &cfg.bolt_bin)?;
    let store_root = store_root(&cfg.store)?;
    let scale = ShapeScale::Large {
        logical_bytes: cfg.logical_target_bytes,
    };
    crate::shapes::validate(cfg.attributes, cfg.indexes, scale)?;
    let matrix = rss_matrix();
    let total_shapes = matrix.len();
    let container = container_cgroup_memory_max();
    let container_label = container
        .map(|bytes| format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0)))
        .unwrap_or_else(|| "unset".into());
    progress(&format!(
        "memory-shape   {total_shapes} shapes   memory ceiling {}   attributes {}   text {}   point {}   range {}   container {container_label}   uri {}",
        crate::memory_controls::format_mem(cfg.logical_target_bytes),
        cfg.attributes,
        cfg.indexes.text,
        cfg.indexes.point,
        cfg.indexes.range,
        store_root.display()
    ));
    progress("filling each shape to a fixed count; rss is the relate serve child");
    let started_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    let live = Arc::new(Mutex::new(Live::default()));
    let heartbeat = Heartbeat::start(Arc::clone(&live));
    let mut shapes = Vec::with_capacity(total_shapes);
    for (nth, shape) in matrix.into_iter().enumerate() {
        shapes.push(measure_shape(
            cfg,
            &store_root,
            shape,
            nth + 1,
            total_shapes,
            &live,
        )?);
    }
    drop(heartbeat);
    let baseline_rss = shapes
        .iter()
        .find(|sample| sample.shape == GraphShape::Base.as_str())
        .map(|sample| sample.rss_bytes)
        .ok_or_else(|| "base shape missing from the RSS matrix".to_string())?;
    for sample in &mut shapes {
        sample.baseline_rss_bytes = baseline_rss;
        sample.attributed_rss_bytes = sample.rss_bytes.saturating_sub(baseline_rss);
        sample.ratio = if sample.logical_bytes == 0 {
            None
        } else {
            Some(sample.attributed_rss_bytes as f64 / sample.logical_bytes as f64)
        };
        sample.scenario = scenario_for(cfg, sample);
    }
    let report = MemoryShapeReport {
        schema_version: REPORT_SCHEMA_VERSION,
        name: "memory-shape".into(),
        started_at,
        finished_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        workload: WorkloadKind {
            kind: "memory-shape".into(),
        },
        config: ReportConfig {
            scale: scale.as_str().into(),
            logical_target_bytes: cfg.logical_target_bytes,
            attributes: cfg.attributes,
            text_indexes: cfg.indexes.text,
            point_indexes: cfg.indexes.point,
            range_indexes: cfg.indexes.range,
            uri: store_root.display().to_string(),
            container_memory_bytes: container,
        },
        shapes,
    };
    if let Some(path) = &cfg.out {
        crate::report::write_report(path, &report)?;
    }
    Ok(report)
}

fn measure_shape(
    cfg: &MemoryShapeConfig,
    store_root: &Path,
    shape: GraphShape,
    nth: usize,
    total_shapes: usize,
    live: &Mutex<Live>,
) -> Result<ShapeSample, String> {
    let store = store_root.join(shape.to_string());
    let bolt_store = store_root.join(format!("{shape}-bolt"));
    let indexes = cfg.indexes;
    progress("");
    progress(&format!(
        "[{nth}/{total_shapes}] {} {}",
        shape.as_str(),
        indexes.token()
    ));
    let target = shape_target(shape);
    progress(&format!(
        "      filling to {} nodes and {} relationships",
        target.nodes, target.rels
    ));

    let (logical_bytes, disk_bytes, nodes, relationships) = probe_phase(cfg, shape, &store, live)?;
    let (rss_bytes, peak_rss_bytes) = bolt_phase(
        cfg,
        shape,
        &bolt_store,
        live,
        Filled {
            nodes,
            rels: relationships,
        },
    )?;
    Ok(ShapeSample {
        shape: shape.as_str().into(),
        index: indexes.token(),
        nodes,
        relationships,
        logical_bytes,
        disk_bytes,
        rss_bytes,
        peak_rss_bytes,
        baseline_rss_bytes: 0,
        attributed_rss_bytes: 0,
        ratio: None,
        scenario: ScenarioText::default(),
    })
}

/// The in-process leg: fill a fresh store to the shape's target, checkpoint
/// and measure it: `(logical, disk, nodes, rels)`.
fn probe_phase(
    cfg: &MemoryShapeConfig,
    shape: GraphShape,
    store: &Path,
    live: &Mutex<Live>,
) -> Result<(u64, u64, u64, u64), String> {
    let probe_started = Instant::now();
    let (logical_bytes, disk_bytes, nodes, relationships) = probe_store(
        shape,
        cfg.logical_target_bytes,
        store,
        live,
        &mut |run_one| {
            fill_to_target(
                shape,
                cfg.attributes,
                cfg.indexes,
                cfg.logical_target_bytes,
                live,
                FillPhase::Probe,
                run_one,
            )
        },
    )?;
    progress(&format!(
        "      probe done   {nodes:>8} nodes   {relationships:>8} rels   logical {:>10}   disk {:>10}   {}",
        crate::memory_controls::format_mem(logical_bytes),
        crate::memory_controls::format_mem(disk_bytes),
        format_elapsed(probe_started.elapsed())
    ));
    Ok((logical_bytes, disk_bytes, nodes, relationships))
}

/// The Bolt leg: replay the same fill through a `relate serve` child, check it
/// stopped where the in-process load did, and sample the child's RSS:
/// `(rss, peak)`.
fn bolt_phase(
    cfg: &MemoryShapeConfig,
    shape: GraphShape,
    bolt_store: &Path,
    live: &Mutex<Live>,
    probed: Filled,
) -> Result<(u64, u64), String> {
    mark(live, FillPhase::Bolt, "starting relate serve")?;
    reset_store(bolt_store)?;
    let server = ServeChild::spawn_bolt(&cfg.bolt_bin, bolt_store, cfg.logical_target_bytes)?;
    clear_active(live)?;
    announce(FillPhase::Bolt, &format!("listening {}", server.addr));
    let bolt_started = Instant::now();
    let mut session = Session::connect(&server.addr)?;
    let bolted = fill_to_target(
        shape,
        cfg.attributes,
        cfg.indexes,
        cfg.logical_target_bytes,
        live,
        FillPhase::Bolt,
        |statement| {
            session
                .run(statement)
                .map(|_| ())
                .map_err(|err| format!("{err}\n{}", server.log_tail()))
        },
    )?;
    if bolted.nodes != probed.nodes || bolted.rels != probed.rels {
        return Err(format!(
            "{} bolt load stopped at {} nodes and {} rels; the in-process load stopped at {} nodes and {} rels",
            shape.as_str(),
            bolted.nodes,
            bolted.rels,
            probed.nodes,
            probed.rels
        ));
    }
    session
        .goodbye()
        .map_err(|err| format!("{err}\n{}", server.log_tail()))?;
    announce(FillPhase::Bolt, "sampling rss");
    let (rss_bytes, peak_rss_bytes) = sample_child_rss(server.pid())?;
    progress(&format!(
        "      bolt  done                         rss   {:>10}   peak {:>10}   {}",
        crate::memory_controls::format_mem(rss_bytes),
        crate::memory_controls::format_mem(peak_rss_bytes),
        format_elapsed(bolt_started.elapsed())
    ));
    drop(server);
    reset_store(bolt_store)?;
    Ok((rss_bytes, peak_rss_bytes))
}

/// Fill the probe's store through `run_one`, one statement at a time.
type ProbeFill<'a> =
    &'a mut dyn FnMut(&mut dyn FnMut(&str) -> Result<(), String>) -> Result<Filled, String>;

/// Open a fresh store under `limit`, fill it with `fill`, verify the counts,
/// checkpoint, and measure it: `(used, disk, nodes, rels)`. The fill policy
/// is the caller's: the run composes [`fill_to_target`], the capacity tests
/// compose `fill_until_capacity` (in the tests).
fn probe_store(
    shape: GraphShape,
    limit: u64,
    store: &Path,
    live: &Mutex<Live>,
    fill: ProbeFill<'_>,
) -> Result<(u64, u64, u64, u64), String> {
    reset_store(store)?;
    let db = relate::Database::open_with(
        &store.display().to_string(),
        relate::OpenOptions {
            logical_graph_size_limit: Some(limit),
            ..relate::OpenOptions::default()
        },
    )
    .map_err(|e| e.to_string())?;
    let filled = {
        let mut conn = db.connect().map_err(|e| e.to_string())?;
        let mut run_one = |statement: &str| {
            conn.query(statement)
                .map(|_| ())
                .map_err(|e| format!("{statement}: {e}"))
        };
        let filled = fill(&mut run_one)?;
        let nodes = scalar(&mut conn, "MATCH (n) RETURN count(n) AS n")?;
        let rels = scalar(&mut conn, "MATCH ()-[r]->() RETURN count(r) AS n")?;
        if nodes != filled.nodes || rels != filled.rels {
            return Err(format!(
                "{} fill counted {} nodes and {} rels; the database has {nodes} nodes and {rels} rels",
                shape.as_str(),
                filled.nodes,
                filled.rels
            ));
        }
        filled
    };
    mark(live, FillPhase::Probe, "checkpoint snapshot")?;
    db.checkpoint().map_err(|e| e.to_string())?;
    clear_active(live)?;
    let (used, _) = db.memory_usage().map_err(|e| e.to_string())?;
    drop(db);
    let disk = store_directory_bytes(store)?;
    Ok((used, disk, filled.nodes, filled.rels))
}

/// A filesystem directory for this run. `:memory:` and a remote scheme have
/// nothing on disk to measure. `file://` is the same prefix `parse_uri` strips.
fn store_root(store: &Path) -> Result<PathBuf, String> {
    let uri = store.to_str().ok_or("store uri is not valid UTF-8")?;
    if relate_storage::is_memory_uri(uri) {
        return Err(
            "memory-shape needs a filesystem directory (--uri); :memory: has no directory to measure"
                .into(),
        );
    }
    if let Some((scheme, _)) = uri.split_once("://") {
        if !scheme.eq_ignore_ascii_case("file") {
            return Err(format!("remote store URIs are not supported: {uri}"));
        }
        let (_, path) = uri.split_once("://").expect("scheme split checked above");
        return Ok(PathBuf::from(path));
    }
    if uri.is_empty() {
        return Err(
            "memory-shape needs a filesystem directory (--uri); :memory: has no directory to measure"
                .into(),
        );
    }
    Ok(store.to_path_buf())
}

/// Remove an existing store so the next open starts empty. A missing path is
/// an empty store.
fn reset_store(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    relate_storage::reset_uri(&path.display().to_string(), None).map_err(|e| e.to_string())
}

/// Full size of a checkpointed directory store, including the WAL.
fn store_directory_bytes(root: &Path) -> Result<u64, String> {
    relate_storage::store_info(root)
        .map(|info| info.total_bytes)
        .map_err(|e| e.to_string())
}

struct Filled {
    nodes: u64,
    rels: u64,
}

struct ShapeTarget {
    nodes: u64,
    rels: u64,
}

/// The graph the RSS loadtest builds for each shape. Counts sit on a batch
/// boundary of the fill cursor, including the ring's closing edge.
fn shape_target(shape: GraphShape) -> ShapeTarget {
    match shape {
        GraphShape::Base => ShapeTarget { nodes: 0, rels: 0 },
        GraphShape::Flat => ShapeTarget {
            nodes: 120_000,
            rels: 0,
        },
        GraphShape::Fanout => ShapeTarget {
            nodes: 52_016,
            rels: 52_000,
        },
        GraphShape::Ring => ShapeTarget {
            nodes: 46_000,
            rels: 46_000,
        },
        GraphShape::DenseRing => ShapeTarget {
            nodes: 5_000,
            rels: 100_000,
        },
        // 77 whole ladder groups: the census solver's own answer at the
        // 32 MiB default, rounded to groups so the average-degree charge
        // stays exact.
        GraphShape::MidDegree => ShapeTarget {
            nodes: u64::from(MID_DEGREE_LARGE_NODES),
            rels: mid_degree_hops(MID_DEGREE_LARGE_NODES),
        },
    }
}

/// How one fill statement ended.
enum StatementOutcome {
    /// The statement committed and the cursor advanced.
    Acked,
    /// The database answered `capacity exceeded`; the cursor was rolled back
    /// and the active-statement marker cleared.
    CapacityRejected,
}

/// Execute one already-announced fill statement and settle the cursor: ack
/// on success, nack on `capacity exceeded`. Any other failure is returned as
/// is. The one place that classifies a statement's result.
fn run_and_settle(
    cursor: &mut FillCursor,
    statement: &str,
    run_one: &mut impl FnMut(&str) -> Result<(), String>,
) -> Result<StatementOutcome, String> {
    match run_one(statement) {
        Ok(()) => {
            cursor.ack()?;
            Ok(StatementOutcome::Acked)
        }
        Err(err) if is_capacity(&err) => {
            cursor.nack()?;
            Ok(StatementOutcome::CapacityRejected)
        }
        Err(err) => Err(err),
    }
}

/// Run one fill statement through the shared protocol: announce it, settle
/// it with [`run_and_settle`], then mark it ended (or clear the marker on a
/// capacity rejection).
fn run_statement(
    cursor: &mut FillCursor,
    live: &Mutex<Live>,
    phase: FillPhase,
    n: usize,
    statement: &str,
    run_one: &mut impl FnMut(&str) -> Result<(), String>,
) -> Result<StatementOutcome, String> {
    let label = abbreviate(statement);
    begin_statement(live, phase, n, &label)?;
    let outcome = run_and_settle(cursor, statement, run_one)?;
    match outcome {
        StatementOutcome::Acked => end_statement(live)?,
        StatementOutcome::CapacityRejected => clear_active(live)?,
    }
    Ok(outcome)
}

/// Write batches until the shape reaches [`shape_target`].
///
/// The logical limit is a ceiling. A `capacity exceeded` error before the
/// count fails the run. A ring that has its nodes and is one relationship
/// short takes the closing edge.
fn fill_to_target(
    shape: GraphShape,
    attributes: u32,
    indexes: IndexCounts,
    limit: u64,
    live: &Mutex<Live>,
    phase: FillPhase,
    mut run_one: impl FnMut(&str) -> Result<(), String>,
) -> Result<Filled, String> {
    let target = shape_target(shape);
    begin_phase(live, phase)?;
    let mut cursor = FillCursor::new(shape, attributes, indexes);
    let mut n = 0usize;
    loop {
        if cursor.nodes == target.nodes && cursor.rels == target.rels {
            clear_active(live)?;
            return Ok(Filled {
                nodes: cursor.nodes,
                rels: cursor.rels,
            });
        }
        if cursor.nodes > target.nodes || cursor.rels > target.rels {
            return Err(format!(
                "{} passed {} nodes and {} relationships; the fixed graph is {} nodes and {} relationships",
                shape.as_str(),
                cursor.nodes,
                cursor.rels,
                target.nodes,
                target.rels
            ));
        }
        let Some(statement) = cursor.next_statement_toward(target.nodes, target.rels)? else {
            return Err(format!(
                "{} stopped at {} nodes and {} relationships before {} nodes and {} relationships",
                shape.as_str(),
                cursor.nodes,
                cursor.rels,
                target.nodes,
                target.rels
            ));
        };
        n += 1;
        match run_statement(&mut cursor, live, phase, n, &statement, &mut run_one)? {
            StatementOutcome::Acked => {}
            StatementOutcome::CapacityRejected => {
                return Err(format!(
                    "{} reached the {limit} byte memory limit at {} nodes and {} relationships, before {} nodes and {} relationships",
                    shape.as_str(),
                    cursor.nodes,
                    cursor.rels,
                    target.nodes,
                    target.rels
                ));
            }
        }
    }
}

fn is_capacity(err: &str) -> bool {
    err.contains("capacity exceeded")
}

fn scalar(conn: &mut relate::Connection, cypher: &str) -> Result<u64, String> {
    let result = conn.query(cypher).map_err(|e| e.to_string())?;
    let value = result
        .rows
        .first()
        .and_then(|row| row.first())
        .ok_or_else(|| format!("no row from {cypher}"))?;
    let n = value
        .as_int()
        .ok_or_else(|| format!("expected an integer from {cypher}"))?;
    u64::try_from(n).map_err(|_| format!("negative count from {cypher}"))
}

/// Docker's memory cap, from the cgroup this process is in.
fn container_cgroup_memory_max() -> Option<u64> {
    for path in [
        "/sys/fs/cgroup/memory.max",
        "/sys/fs/cgroup/memory/memory.limit_in_bytes",
    ] {
        let Ok(text) = fs::read_to_string(path) else {
            continue;
        };
        let text = text.trim();
        if text == "max" {
            return None;
        }
        if let Ok(bytes) = text.parse::<u64>() {
            // cgroup v1 reports a huge number when the limit is unset.
            if bytes < 1 << 60 {
                return Some(bytes);
            }
        }
    }
    None
}

fn scenario_for(cfg: &MemoryShapeConfig, sample: &ShapeSample) -> ScenarioText {
    let shape = sample.shape.as_str();
    let ratio = sample
        .ratio
        .map(|ratio| format!("{ratio:.3}x"))
        .unwrap_or_else(|| "-".into());
    ScenarioText {
        given: format!(
            "an empty relate serve, {} integer properties on every node, text indexes {}, point indexes {}, range indexes {}, and a {} logical ceiling.",
            cfg.attributes,
            cfg.indexes.text,
            cfg.indexes.point,
            cfg.indexes.range,
            crate::memory_controls::format_mem(cfg.logical_target_bytes),
        ),
        when: format!(
            "the {shape} shape is loaded to {} nodes and {} relationships, then checkpointed. The child RSS is sampled.",
            sample.nodes, sample.relationships
        ),
        then: "the database holds those counts. The load finishes under the ceiling. Logical bytes, disk, attributed RSS, and the ratio stay inside the frozen boundaries.".into(),
        outcome: format!(
            "loaded {} nodes and {} relationships. Logical {}, disk {}, attributed RSS {}, ratio {ratio}.",
            sample.nodes,
            sample.relationships,
            crate::memory_controls::format_mem(sample.logical_bytes),
            crate::memory_controls::format_mem(sample.disk_bytes),
            crate::memory_controls::format_mem(sample.attributed_rss_bytes),
        ),
    }
}

fn print_block(out: &mut String, label: &str, text: &str) {
    let indent = " ".repeat(9);
    let mut rest = text.trim();
    let mut index = 0;
    while !rest.is_empty() {
        let (sentence, next) = rest
            .split_once(". ")
            .map(|(head, tail)| (format!("{head}."), tail.trim_start()))
            .unwrap_or_else(|| (rest.to_string(), ""));
        if index == 0 {
            out.push_str(&format!("{label:<8} {sentence}\n"));
        } else {
            out.push_str(&format!("{indent}{sentence}\n"));
        }
        rest = next;
        index += 1;
    }
}

pub fn format_report(report: &MemoryShapeReport) -> String {
    let mut out = String::new();
    for sample in &report.shapes {
        out.push_str(&format!("{}  {}\n", sample.shape, sample.index));
        print_block(&mut out, "Given", &sample.scenario.given);
        print_block(&mut out, "When", &sample.scenario.when);
        print_block(&mut out, "Then", &sample.scenario.then);
        print_block(&mut out, "Outcome", &sample.scenario.outcome);
        out.push('\n');
    }
    out.push_str(
        "Sizes are 1024-based. GB starts at 1024 MB. The ratio is attributed RSS divided by logical bytes. Disk is the full size of that shape's database directory after checkpoint, including the WAL.\n",
    );
    out
}

/// Sample the `relate serve` child's RSS: the minimum `VmRSS` and maximum
/// `VmHWM` over [`RSS_SAMPLES`] `/proc/<pid>/status` reads. This is child
/// sampling, unlike the loadtest harness's own-process `sample_rss`.
fn sample_child_rss(pid: u32) -> Result<(u64, u64), String> {
    let mut min_rss = u64::MAX;
    let mut peak = 0u64;
    for i in 0..RSS_SAMPLES {
        if i > 0 {
            thread::sleep(SAMPLE_PAUSE);
        }
        let status = process_status(pid)
            .ok_or_else(|| format!("failed to read /proc/{pid}/status while sampling RSS"))?;
        min_rss = min_rss.min(status.rss_bytes);
        peak = peak.max(status.peak_rss_bytes);
    }
    Ok((min_rss, peak))
}

#[cfg(test)]
mod tests;
