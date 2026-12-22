//! The processing family's shared harness: the run's inputs and report, the
//! serve-child lifecycle every case drives, the retry connect, the case
//! finisher, and the one [`run`] that dispatches the family's probes.
//!
//! The cases themselves keep their own files — the processing-memory
//! invariants ([`crate::memory_controls::controls`]), the logical-byte calibration
//! ([`crate::memory_controls::calibration`]) and the configured workload
//! ([`crate::memory_controls::workload`]) — and import this harness rather than any
//! one case module, so no case module is another's home.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{SecondsFormat, Utc};
use relate_test_support::sampling::process_status;
use serde::Serialize;

use crate::serve_child::{free_ports, serve_command, ServeChild, READY_DEADLINE};
use relate_test_support::bolt::client::Session;

fn parse_named<T: Copy>(
    all: &[T],
    as_str: fn(T) -> &'static str,
    raw: &str,
    what: &str,
) -> Result<T, String> {
    all.iter()
        .copied()
        .find(|item| as_str(*item) == raw)
        .ok_or_else(|| {
            let names = all
                .iter()
                .map(|item| as_str(*item))
                .collect::<Vec<_>>()
                .join(", ");
            format!("unknown {what} {raw:?}; expected one of {names}")
        })
}

/// Non-workload memory-controls cases that each produce a [`CaseReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlCase {
    ConnectionCap,
    UnlimitedConnections,
    ConcurrentLogicalWorkspaceLimit,
    WorkspaceMemoryCalibration,
}

impl ControlCase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ConnectionCap => "connection-cap",
            Self::UnlimitedConnections => "unlimited-connections",
            Self::ConcurrentLogicalWorkspaceLimit => "concurrent-logical-workspace-limit",
            Self::WorkspaceMemoryCalibration => "workspace-memory-calibration",
        }
    }
}

/// Runnable memory-controls cases, in run order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseName {
    Case(ControlCase),
    Workload,
}

impl CaseName {
    pub const ALL: &[Self] = &[
        Self::Case(ControlCase::ConnectionCap),
        Self::Case(ControlCase::UnlimitedConnections),
        Self::Case(ControlCase::ConcurrentLogicalWorkspaceLimit),
        Self::Case(ControlCase::WorkspaceMemoryCalibration),
        Self::Workload,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Case(case) => case.as_str(),
            Self::Workload => "workload",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        parse_named(Self::ALL, Self::as_str, raw, "case")
    }
}

/// Which cases a memory-controls run executes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaseSelection {
    #[default]
    All,
    WorkloadOnly,
    Single(CaseName),
}

impl CaseSelection {
    pub fn from_flags(skip_controls: bool, case: Option<&str>) -> Result<Self, String> {
        match (skip_controls, case) {
            (true, Some(_)) => Err("--skip-controls cannot be combined with --case".into()),
            (true, None) => Ok(Self::WorkloadOnly),
            (false, Some(raw)) => Ok(Self::Single(CaseName::parse(raw)?)),
            (false, None) => Ok(Self::All),
        }
    }

    pub fn includes(self, case: CaseName) -> bool {
        match self {
            Self::All => true,
            Self::WorkloadOnly => case == CaseName::Workload,
            Self::Single(selected) => selected == case,
        }
    }
}

/// A case's idle residue budget: RSS above the first idle sample that much
/// later in the same case is a leak, not measurement noise.
pub(crate) const IDLE_RESIDUE_BYTES: u64 = 8 * 1024 * 1024;

/// Workspace families supported by peak-hold calibration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceFamily {
    Sort,
    Expand,
    Aggregation,
    Distinct,
    Create,
}

impl WorkspaceFamily {
    pub const ALL: &[Self] = &[
        Self::Sort,
        Self::Expand,
        Self::Aggregation,
        Self::Distinct,
        Self::Create,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sort => "sort",
            Self::Expand => "expand",
            Self::Aggregation => "aggregation",
            Self::Distinct => "distinct",
            Self::Create => "create",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        parse_named(Self::ALL, Self::as_str, raw, "calibration family")
    }
}

/// One processing run's inputs.
#[derive(Debug, Clone)]
pub struct Config {
    pub serve_bin: PathBuf,
    pub store: PathBuf,
    pub out: PathBuf,
    pub controls: crate::memory_controls::workload::Controls,
    /// Which cases to execute.
    pub selection: CaseSelection,
    /// Repetitions for every workspace-memory calibration shape.
    pub calibration_repeats: u32,
    /// Milliseconds each calibration query remains paused at its live peak.
    pub calibration_hold_ms: u64,
    /// Restrict logical-byte calibration to one workspace family.
    pub calibration_family: Option<WorkspaceFamily>,
}

/// The processing family's report: the invariant cases, the configured
/// workload's rounds and the calibration, in one document.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub name: String,
    pub started_at: String,
    pub finished_at: String,
    pub controls: crate::memory_controls::workload::Controls,
    pub cases: Vec<CaseReport>,
    pub workloads: Vec<crate::memory_controls::workload::WorkloadReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_memory_calibration:
        Option<crate::memory_controls::calibration::PeakCalibrationReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cgroup_memory_peak_bytes: Option<u64>,
}

/// The Given / When / Then text stored on a case.
#[derive(Debug, Clone, Serialize)]
pub struct ScenarioText {
    pub given: String,
    pub when: String,
    pub then: String,
    pub outcome: String,
}

impl ScenarioText {
    pub fn empty() -> Self {
        Self {
            given: String::new(),
            when: String::new(),
            then: String::new(),
            outcome: String::new(),
        }
    }
}

/// Whether a case report is a control verification or a calibration display
/// sample, owning the calibration metrics only when `Calibration`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum CaseKind {
    Control,
    Calibration {
        peak_logical_bytes_held: u64,
        retained_rss_bytes: u64,
        rss_bytes_per_logical_byte: u64,
    },
}

impl CaseKind {
    pub(crate) fn outcome_summary(&self, fallback: &str) -> String {
        match *self {
            Self::Calibration {
                peak_logical_bytes_held,
                retained_rss_bytes,
                rss_bytes_per_logical_byte,
            } => format!(
                "the displayed observation held {} and retained {} ({} RSS bytes per logical byte).",
                crate::memory_controls::format_mem(peak_logical_bytes_held),
                crate::memory_controls::format_mem(retained_rss_bytes),
                rss_bytes_per_logical_byte,
            ),
            Self::Control => fallback.to_string(),
        }
    }
}

/// One case's measured decomposition.
#[derive(Debug, Clone, Serialize)]
pub struct CaseReport {
    #[serde(flatten)]
    pub kind: CaseKind,
    pub name: String,
    pub scenario: ScenarioText,
    pub baseline_rss_bytes: u64,
    pub cold_rss_bytes: u64,
    pub cold_hwm_bytes: u64,
    pub floor_rss_bytes: u64,
    pub graph_logical_bytes: u64,
    pub processing_rss_min_bytes: u64,
    pub processing_rss_max_bytes: u64,
    pub peak_hwm_bytes: u64,
    pub session_cost_bytes: u64,
    pub max_connections: u64,
    pub idle_rss_bytes: Vec<u64>,
    #[serde(rename = "failure")]
    pub outcome: String,
}

/// The default run directory: a fresh `/tmp` root per run, so a re-run never
/// measures a store an earlier one left.
pub fn default_store() -> PathBuf {
    let run = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    PathBuf::from(format!("/tmp/memory-controls-{run}"))
}

/// Run the cases this configuration selects and write the report, handing
/// each case to `on_case` and each workload round to `on_workload` as it
/// completes — the family's one run.
pub fn run(
    cfg: &Config,
    mut on_case: impl FnMut(&CaseReport),
    mut on_workload: impl FnMut(&crate::memory_controls::workload::WorkloadReport),
) -> Result<Report, String> {
    crate::memory::require_loadtest_preflight("memory-controls", "relate", &cfg.serve_bin)?;
    cfg.controls.validate()?;
    let started = stamp();
    let mut cases = Vec::new();
    let mut finish_case = |name: ControlCase, mut case: CaseReport| {
        super::scenario::fill_case(cfg, name, &mut case);
        on_case(&case);
        cases.push(case);
    };
    let mut workspace_memory_calibration = None;
    let mut workloads = Vec::new();
    for &case in CaseName::ALL {
        if !cfg.selection.includes(case) {
            continue;
        }
        match case {
            CaseName::Case(report_case) => match report_case {
                ControlCase::ConnectionCap => {
                    finish_case(
                        report_case,
                        crate::memory_controls::controls::case_connections(cfg)?,
                    );
                }
                ControlCase::UnlimitedConnections => {
                    finish_case(
                        report_case,
                        crate::memory_controls::controls::case_unlimited(cfg)?,
                    );
                }
                ControlCase::ConcurrentLogicalWorkspaceLimit => {
                    finish_case(
                        report_case,
                        crate::memory_controls::controls::case_active_queries(cfg)?,
                    );
                }
                ControlCase::WorkspaceMemoryCalibration => {
                    let (report, calibration) =
                        crate::memory_controls::calibration::case_workspace_memory(cfg)?;
                    finish_case(report_case, report);
                    workspace_memory_calibration = Some(calibration);
                }
            },
            CaseName::Workload => {
                workloads = crate::memory_controls::workload::run(cfg, &mut on_workload)?;
            }
        }
    }
    let report = Report {
        schema_version: 4,
        name: "memory-controls".into(),
        started_at: started,
        finished_at: stamp(),
        controls: cfg.controls.clone(),
        cases,
        workloads,
        workspace_memory_calibration,
        cgroup_memory_peak_bytes: cgroup_memory_peak(),
    };
    crate::report::write_report(&cfg.out, &report)?;
    Ok(report)
}

/// One RSS and high-water sample of the serve child.
#[derive(Clone, Copy)]
pub(crate) struct Sample {
    pub(crate) rss: u64,
    pub(crate) hwm: u64,
}

/// The serve child a case measures, under the limits the case asks for.
pub(crate) struct Server {
    child: ServeChild,
    /// The `--http` address the child serves, when the case bound one.
    pub(crate) http: Option<String>,
}

/// Complete peak-hold configuration for workspace calibration.
#[derive(Clone, Copy)]
pub(crate) struct PeakHold {
    pub(crate) hold_ms: u64,
    pub(crate) logical_bytes: u64,
    pub(crate) family: WorkspaceFamily,
}

/// The serve flags a case starts its child with.
#[derive(Clone, Copy, Default)]
pub(crate) struct ServeLimits {
    /// `None` omits `--max-connections`, which is the server default of 128
    /// (ADR-0451). `Some(0)` is the explicit unlimited spelling.
    pub(crate) max_connections: Option<u64>,
    pub(crate) concurrent_logical_workspace_limit: Option<u64>,
    /// Also bind the HTTP Query API. The connection cap is shared with Bolt.
    pub(crate) http: bool,
    pub(crate) hold_ms: Option<u64>,
    /// Pause a workspace family at its live peak reservation.
    pub(crate) peak_hold: Option<PeakHold>,
}

fn apply_serve_limits(cmd: &mut Command, limits: ServeLimits, http_port: Option<u16>) {
    cmd.env("RELATE_ENGINE_PAIR", ENGINE_PAIR);
    if let Some(port) = http_port {
        cmd.arg("--http").arg(port.to_string());
    }
    if let Some(value) = limits.max_connections {
        cmd.arg("--max-connections").arg(value.to_string());
    }
    if let Some(value) = limits.concurrent_logical_workspace_limit {
        cmd.arg("--concurrent-logical-workspace-limit")
            .arg(value.to_string());
    }
    cmd.env("RELATE_LOG_LOGICAL_BYTES", "1");
    if let Some(ms) = limits.hold_ms {
        cmd.env("RELATE_QUERY_ADMIT_HOLD_MS", ms.to_string());
    }
    if let Some(peak_hold) = limits.peak_hold {
        cmd.env("RELATE_PEAK_HOLD_MS", peak_hold.hold_ms.to_string());
        cmd.env(
            "RELATE_PEAK_HOLD_LOGICAL_BYTES",
            peak_hold.logical_bytes.to_string(),
        );
        cmd.env("RELATE_PEAK_HOLD_FAMILY", peak_hold.family.as_str());
    }
}

/// The one engine pair the memory-controls child runs.
const ENGINE_PAIR: &str = "in-memory,local";

impl Server {
    /// Reset `store` and start a child on it.
    pub(crate) fn start(bin: &Path, store: &Path, limits: ServeLimits) -> Result<Self, String> {
        reset_dir(store)?;
        Self::launch(bin, store, limits)
    }

    /// Open a store a previous process already committed. Does not delete it.
    pub(crate) fn open_existing(
        bin: &Path,
        store: &Path,
        limits: ServeLimits,
    ) -> Result<Self, String> {
        Self::launch(bin, store, limits)
    }

    fn launch(bin: &Path, store: &Path, limits: ServeLimits) -> Result<Self, String> {
        let ports = free_ports(if limits.http { 2 } else { 1 })?;
        let bolt_port = ports[0];
        let http_port = ports.get(1).copied();
        let mut cmd = serve_command(bin, store, bolt_port);
        apply_serve_limits(&mut cmd, limits, http_port);
        let child = ServeChild::spawn(&mut cmd, bolt_port, READY_DEADLINE)?;
        let http = http_port.map(|port| format!("127.0.0.1:{port}"));
        if let Some(addr) = &http {
            child.wait_for(addr)?;
        }
        // The readiness probe drops its socket before the spawn's wait
        // returns. The server still holds that connection's slot until the
        // handler reads EOF. There is no log line for a normal close, so this
        // waits out that handler before a case that fills `--max-connections`.
        thread::sleep(Duration::from_millis(200));
        Ok(Self { child, http })
    }

    /// The bolt address the child serves.
    pub(crate) fn bolt(&self) -> &str {
        &self.child.addr
    }

    pub(crate) fn sample(&self) -> Result<Sample, String> {
        let pid = self.child.pid();
        let status =
            process_status(pid).ok_or_else(|| format!("failed to read /proc/{pid}/status"))?;
        self.child.alive()?;
        Ok(Sample {
            rss: status.rss_bytes,
            hwm: status.peak_rss_bytes,
        })
    }

    pub(crate) fn session_cost(&self, cold_rss: u64) -> Result<u64, String> {
        let session =
            connect_addr(self.bolt()).map_err(|err| format!("{err}\n{}", self.log_text()))?;
        let rss = self.sample()?.rss;
        drop(session);
        Ok(rss.saturating_sub(cold_rss))
    }

    pub(crate) fn log_text(&self) -> String {
        self.child.log_text()
    }

    pub(crate) fn expect_log(&self, needle: &str) -> Result<(), String> {
        self.expect_log_count(needle, 1)
    }

    pub(crate) fn expect_log_count(&self, needle: &str, count: usize) -> Result<(), String> {
        self.expect_log_count_within(needle, count, Duration::from_secs(2))
    }
    pub(crate) fn expect_log_count_within(
        &self,
        needle: &str,
        count: usize,
        timeout: Duration,
    ) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            let seen = self.log_text().matches(needle).count();
            if seen >= count {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "log contained {needle:?} {seen} times, wanted {count}\n{}",
                    self.log_text()
                ));
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

pub(crate) struct CaseMeasures {
    pub(crate) baseline: Sample,
    pub(crate) cold: Sample,
    pub(crate) graph_logical_bytes: u64,
    pub(crate) session_cost: u64,
    pub(crate) max_connections: u64,
    pub(crate) idle_rss_bytes: Vec<u64>,
}

pub(crate) fn finish(
    name: &str,
    kind: CaseKind,
    server: &Server,
    measures: CaseMeasures,
    outcome: &str,
) -> Result<CaseReport, String> {
    server.child.alive()?;
    let log = server.log_text();
    for needle in [
        "panicked",
        "stack overflow",
        "fatal runtime error",
        "aborted",
    ] {
        if log.to_ascii_lowercase().contains(needle) {
            return Err(format!("{name}: stderr contains {needle:?}\n{log}"));
        }
    }
    let peak = server.sample()?;
    if let Some(first) = measures.idle_rss_bytes.first().copied() {
        for (index, idle) in measures.idle_rss_bytes.iter().enumerate().skip(1) {
            let growth = idle.saturating_sub(first);
            if growth > IDLE_RESIDUE_BYTES {
                return Err(format!(
                    "{name}: idle RSS grew by {growth} bytes on repeat {index} (residue {IDLE_RESIDUE_BYTES})"
                ));
            }
        }
    }
    let levels = decompose(
        measures.baseline.rss,
        measures.cold.rss,
        peak.hwm,
        &measures.idle_rss_bytes,
    );
    Ok(CaseReport {
        kind,
        name: name.into(),
        scenario: ScenarioText::empty(),
        baseline_rss_bytes: measures.baseline.rss,
        cold_rss_bytes: measures.cold.rss,
        cold_hwm_bytes: measures.cold.hwm,
        floor_rss_bytes: levels.floor,
        graph_logical_bytes: measures.graph_logical_bytes,
        processing_rss_min_bytes: levels.processing_min,
        processing_rss_max_bytes: levels.processing_max,
        peak_hwm_bytes: peak.hwm,
        session_cost_bytes: measures.session_cost,
        max_connections: measures.max_connections,
        idle_rss_bytes: measures.idle_rss_bytes,
        outcome: outcome.to_string(),
    })
}

struct Decomposition {
    floor: u64,
    processing_min: u64,
    processing_max: u64,
}

/// Split a case's samples into the memory model. Floor is cold Graph RSS
/// above the empty process. Processing min is the least idle RSS still
/// above that cold graph. Processing max is the high-water mark above it.
fn decompose(baseline: u64, cold: u64, peak: u64, idles: &[u64]) -> Decomposition {
    let processing_max = peak.saturating_sub(cold);
    let processing_min = idles
        .iter()
        .map(|idle| idle.saturating_sub(cold))
        .min()
        .unwrap_or(0)
        .min(processing_max);
    Decomposition {
        floor: cold.saturating_sub(baseline),
        processing_min,
        processing_max,
    }
}

/// The crate's canonical retry connect: a fresh serve child accepts its
/// listeners slightly before its Bolt handshake is ready, so a connection
/// refused or cut at the handshake is retried inside a short window, while
/// every other failure is returned at once.
pub(crate) fn connect_addr(addr: &str) -> Result<Session, String> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match Session::connect(addr) {
            Ok(session) => return Ok(session),
            Err(err) if err.contains("handshake") || err.starts_with("connect ") => {
                if Instant::now() >= deadline {
                    return Err(err);
                }
            }
            Err(err) => return Err(err),
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn reset_dir(path: &Path) -> Result<(), String> {
    if path.exists() {
        fs::remove_dir_all(path).map_err(|err| format!("reset {}: {err}", path.display()))?;
    }
    fs::create_dir_all(path).map_err(|err| format!("create {}: {err}", path.display()))
}

fn cgroup_memory_peak() -> Option<u64> {
    for path in [
        "/sys/fs/cgroup/memory.peak",
        "/sys/fs/cgroup/memory/memory.max_usage_in_bytes",
    ] {
        let Ok(text) = fs::read_to_string(path) else {
            continue;
        };
        if let Ok(bytes) = text.trim().parse::<u64>() {
            if bytes < 1 << 60 {
                return Some(bytes);
            }
        }
    }
    None
}

fn stamp() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::process::Command;

    use super::{
        apply_serve_limits, decompose, CaseKind, CaseName, CaseReport, CaseSelection, PeakHold,
        ScenarioText, ServeLimits, WorkspaceFamily,
    };

    #[test]
    fn decompose_splits_baseline_floor_and_processing_range() {
        let levels = decompose(10, 12, 20, &[15, 16, 18]);
        assert_eq!(levels.floor, 2);
        assert_eq!(levels.processing_min, 3);
        assert_eq!(levels.processing_max, 8);
    }

    #[test]
    fn decompose_keeps_processing_min_inside_the_high_water_mark() {
        let levels = decompose(10, 12, 14, &[20]);
        assert_eq!(levels.processing_min, 2);
        assert_eq!(levels.processing_max, 2);
    }

    #[test]
    fn case_selection_parses_flags_and_rejects_conflicts_and_unknown_cases() {
        assert_eq!(
            CaseSelection::from_flags(false, None).unwrap(),
            CaseSelection::All
        );
        assert_eq!(
            CaseSelection::from_flags(true, None).unwrap(),
            CaseSelection::WorkloadOnly
        );
        for &case in CaseName::ALL {
            let parsed = CaseSelection::from_flags(false, Some(case.as_str())).unwrap();
            assert_eq!(parsed, CaseSelection::Single(case));
            for &other in CaseName::ALL {
                assert_eq!(parsed.includes(other), other == case);
            }
        }
        assert!(CaseSelection::from_flags(true, Some("workload")).is_err());
        assert!(CaseSelection::from_flags(false, Some("not-a-case")).is_err());

        for &case in CaseName::ALL {
            assert!(CaseSelection::All.includes(case));
            assert_eq!(
                CaseSelection::WorkloadOnly.includes(case),
                case == CaseName::Workload
            );
        }
    }

    #[test]
    fn case_report_serializes_kind_tag_and_calibration_fields_flat() {
        let base = |kind| CaseReport {
            kind,
            name: "sample".into(),
            scenario: ScenarioText::empty(),
            baseline_rss_bytes: 1,
            cold_rss_bytes: 2,
            cold_hwm_bytes: 3,
            floor_rss_bytes: 4,
            graph_logical_bytes: 5,
            processing_rss_min_bytes: 6,
            processing_rss_max_bytes: 7,
            peak_hwm_bytes: 8,
            session_cost_bytes: 9,
            max_connections: 10,
            idle_rss_bytes: vec![11],
            outcome: "accept-then-close".into(),
        };

        let control = serde_json::to_value(base(CaseKind::Control)).unwrap();
        assert_eq!(control["kind"], "control");
        assert_eq!(control["failure"], "accept-then-close");
        assert!(control.get("peak_logical_bytes_held").is_none());
        assert!(control.get("retained_rss_bytes").is_none());
        assert!(control.get("rss_bytes_per_logical_byte").is_none());

        let calibration = serde_json::to_value(base(CaseKind::Calibration {
            peak_logical_bytes_held: 1024,
            retained_rss_bytes: 4096,
            rss_bytes_per_logical_byte: 4,
        }))
        .unwrap();
        assert_eq!(calibration["kind"], "calibration");
        assert_eq!(calibration["peak_logical_bytes_held"], 1024);
        assert_eq!(calibration["retained_rss_bytes"], 4096);
        assert_eq!(calibration["rss_bytes_per_logical_byte"], 4);
    }

    #[test]
    fn serve_limits_applies_peak_hold_env_vars_atomically() {
        let envs_of = |limits| {
            let mut cmd = Command::new("relate");
            apply_serve_limits(&mut cmd, limits, None);
            cmd.get_envs()
                .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v?.to_str()?.to_string())))
                .collect::<BTreeMap<_, _>>()
        };

        let plain = envs_of(ServeLimits::default());
        assert!(!plain.contains_key("RELATE_PEAK_HOLD_MS"));
        assert!(!plain.contains_key("RELATE_PEAK_HOLD_LOGICAL_BYTES"));
        assert!(!plain.contains_key("RELATE_PEAK_HOLD_FAMILY"));

        let family = WorkspaceFamily::parse("expand").unwrap();
        assert!(WorkspaceFamily::parse("bogus").is_err());
        let held = envs_of(ServeLimits {
            peak_hold: Some(PeakHold {
                hold_ms: 2500,
                logical_bytes: 1_048_576,
                family,
            }),
            ..ServeLimits::default()
        });
        assert_eq!(
            held.get("RELATE_PEAK_HOLD_MS").map(String::as_str),
            Some("2500")
        );
        assert_eq!(
            held.get("RELATE_PEAK_HOLD_LOGICAL_BYTES")
                .map(String::as_str),
            Some("1048576")
        );
        assert_eq!(
            held.get("RELATE_PEAK_HOLD_FAMILY").map(String::as_str),
            Some("expand")
        );
    }
}
