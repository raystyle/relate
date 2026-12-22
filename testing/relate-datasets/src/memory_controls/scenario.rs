//! Given / When / Then text for each memory-controls case. The report stores
//! it so the comparator and the pull-request comment can quote the same words
//! the run printed.

use super::controls::{
    ACTIVE_QUERY_CAP, MIXED_CAP, REPEATS, UNLIMITED_REPEATS, UNLIMITED_SESSIONS,
};
use super::format_mem;
use super::harness::{CaseReport, Config, ControlCase, ScenarioText, IDLE_RESIDUE_BYTES};
use super::workload::{IndexMode, ReadQuery, WorkloadReport};

pub fn fill_case(cfg: &Config, name: ControlCase, case: &mut CaseReport) {
    case.scenario = for_case(cfg, name, case);
}

pub fn fill_workload(cfg: &Config, report: &mut WorkloadReport) {
    report.scenario = for_workload(cfg, report);
}

fn calibration_shapes_when() -> String {
    let single: Vec<String> = super::calibration::SHAPES
        .iter()
        .filter(|&&(_, holders)| holders == 1)
        .map(|&(target, _)| format_mem(target))
        .collect();
    let multi: Vec<(u64, usize)> = super::calibration::SHAPES
        .iter()
        .copied()
        .filter(|&(_, holders)| holders > 1)
        .collect();
    let (&(first_target, first_holders), rest) = multi
        .split_first()
        .expect("calibration::SHAPES includes multi-holder shapes");
    let total = first_target * first_holders as u64;
    assert!(
        rest.iter()
            .all(|&(target, holders)| target * holders as u64 == total),
        "calibration::SHAPES multi-holder shapes must share one total"
    );
    let holder_counts: Vec<String> = multi
        .iter()
        .map(|&(_, holders)| holders.to_string())
        .collect();
    format!(
        "each observation parks its sessions on RETURN 1, then holds one workspace family at the target reservation. The shapes are one holder at {}, then the same {} across {} holders.",
        single.join(", "),
        format_mem(total),
        holder_counts.join(" and "),
    )
}

fn for_case(cfg: &Config, name: ControlCase, case: &CaseReport) -> ScenarioText {
    let scale = cfg.controls.graph_scale;
    let residue = format_mem(IDLE_RESIDUE_BYTES);
    match name {
        ControlCase::ConnectionCap => ScenarioText {
            given: format!(
                "a ledger at graph scale {scale}. The verification starts relate serve with --max-connections {MIXED_CAP}, shared by Bolt and HTTP."
            ),
            when: format!(
                "a Bolt session writes a review while an HTTP query reads one account. A third connection opens. One session closes, and another connection opens. This repeats {REPEATS} times."
            ),
            then: format!(
                "the third connection is closed and the log names bolt: --max-connections {MIXED_CAP} reached. A later connection is accepted. The child stays alive, and idle RSS stays within {residue} of the first sample."
            ),
            outcome: "the third connection was closed and the log named the cap. A later connection was accepted.".into(),
        },
        ControlCase::UnlimitedConnections => ScenarioText {
            given: format!(
                "a ledger at graph scale {scale}. The verification starts relate serve with --max-connections 0."
            ),
            when: format!(
                "{UNLIMITED_SESSIONS} Bolt sessions open. The first reads one account and writes a review. This repeats {UNLIMITED_REPEATS} times."
            ),
            then: format!(
                "connection {UNLIMITED_SESSIONS} is accepted. The child stays alive, and idle RSS stays within {residue} of the first sample."
            ),
            outcome: format!(
                "connection {UNLIMITED_SESSIONS} was accepted, and the first session read an account and wrote a review."
            ),
        },
        ControlCase::ConcurrentLogicalWorkspaceLimit => ScenarioText {
            given: format!(
                "a ledger at graph scale {scale}, loaded with admission off. The verification reopens it with --max-connections {ACTIVE_QUERY_CAP} and a pool sized for one statement, its cached plan, and one later statement."
            ),
            when: format!(
                "one session holds RETURN 1 and a second session writes a review. After the holder finishes, that session writes the review and reads the account. This repeats {REPEATS} times."
            ),
            then: format!(
                "the overlapping write returns concurrent-logical-workspace-limit. The running query stays in place. The later write and read succeed. The child stays alive, and idle RSS stays within {residue} of the first sample."
            ),
            outcome: format!(
                "the overlapping write was refused ({}). The same session then wrote the review and read the account.",
                failure_summary(&case.outcome)
            ),
        },
        ControlCase::WorkspaceMemoryCalibration => {
            let families = super::calibration::families_for(cfg)
                .into_iter()
                .map(|spec| spec.family.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            ScenarioText {
                given: format!(
                    "a fresh server per observation, admission on, a hold of {} ms, and {} repeats. Families: {families}.",
                    cfg.calibration_hold_ms, cfg.calibration_repeats
                ),
                when: calibration_shapes_when(),
                then: "each observation records VmRSS and cgroup deltas against the live held logical bytes. The child stays alive.".into(),
                outcome: case.kind.outcome_summary(&case.outcome),
            }
        }
    }
}

fn for_workload(cfg: &Config, report: &WorkloadReport) -> ScenarioText {
    let controls = &cfg.controls;
    let connections = if controls.max_connections == 0 {
        "--max-connections 0".to_string()
    } else {
        format!("--max-connections {}", controls.max_connections)
    };
    let workspace = if controls.concurrent_logical_workspace_limit == 0 {
        "admission off".to_string()
    } else {
        format!(
            "--concurrent-logical-workspace-limit {}",
            format_mem(controls.concurrent_logical_workspace_limit)
        )
    };
    let index = match report.index_mode {
        IndexMode::Indexed => "indexed",
        IndexMode::Scan => "scan",
        IndexMode::Both => "both",
    };
    let reads = match controls.read_query {
        ReadQuery::Mix => "mix",
        ReadQuery::DeepPaths => "deep-paths",
        ReadQuery::SizeSort => "size-sort",
    };
    let then = match (
        controls.max_connections == 0,
        controls.concurrent_logical_workspace_limit == 0,
    ) {
        (true, true) => "every connection is accepted and no query is limited by the workspace pool. A write-write conflict counts as failed. Any other error fails the run.".into(),
        (true, false) => "every connection is accepted. A query that does not fit the workspace pool counts as limited. A write-write conflict counts as failed. Any other error fails the run.".into(),
        (false, true) => format!(
            "connections past {} are refused and counted. No query is limited by the workspace pool. A write-write conflict counts as failed. Any other error fails the run.",
            controls.max_connections
        ),
        (false, false) => format!(
            "connections past {} are refused and counted. A query that does not fit the workspace pool counts as limited. A write-write conflict counts as failed. Any other error fails the run.",
            controls.max_connections
        ),
    };
    ScenarioText {
        given: format!(
            "a ledger at graph scale {} loaded with the limits off, then reopened with {connections} and {workspace}.",
            controls.graph_scale
        ),
        when: format!(
            "{} warmup operations run uncounted. Then {} Bolt clients share {} operations at {}, reads {reads}, indexes {index}. The run repeats on {} fresh servers, and the report is the repeat with the least Processing Min.",
            controls.warmup_ops, controls.workers, controls.ops, controls.read_write_ratio(),
            super::workload::WORKLOAD_REPEATS
        ),
        then,
        outcome: format!(
            "reads succeeded {}, limited {}, failed {}; writes succeeded {}, limited {}, failed {}; connection refusals {}; workspace refusals {}.",
            report.reads_succeeded,
            report.reads_limited,
            report.reads_failed,
            report.writes_succeeded,
            report.writes_limited,
            report.writes_failed,
            report.connections_refused,
            report.active_query_refusals,
        ),
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or(text).trim()
}

fn failure_summary(text: &str) -> String {
    if let Some(start) = text.find("resource limit exceeded:") {
        let rest = &text[start..];
        let end = rest.find('"').unwrap_or(rest.len());
        return rest[..end].trim().to_string();
    }
    let error = first_line(text).split(" — ").next().unwrap_or_default();
    let error = error.strip_prefix("RUN failed: ").unwrap_or(error);
    error.trim().to_string()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::memory_controls::harness::{CaseKind, CaseSelection};
    use crate::memory_controls::workload::Controls;

    #[test]
    fn fill_case_reads_calibration_metrics_from_case_kind() {
        let cfg = Config {
            serve_bin: PathBuf::from("relate"),
            store: PathBuf::from("/tmp/store"),
            out: PathBuf::from("/tmp/out.json"),
            controls: Controls::default(),
            selection: CaseSelection::All,
            calibration_repeats: 1,
            calibration_hold_ms: 100,
            calibration_family: None,
        };
        let mut case = CaseReport {
            kind: CaseKind::Calibration {
                peak_logical_bytes_held: 1_048_576,
                retained_rss_bytes: 2_097_152,
                rss_bytes_per_logical_byte: 2,
            },
            name: "workspace-memory-calibration".into(),
            scenario: ScenarioText::empty(),
            baseline_rss_bytes: 0,
            cold_rss_bytes: 0,
            cold_hwm_bytes: 0,
            floor_rss_bytes: 0,
            graph_logical_bytes: 0,
            processing_rss_min_bytes: 0,
            processing_rss_max_bytes: 0,
            peak_hwm_bytes: 0,
            session_cost_bytes: 0,
            max_connections: 0,
            idle_rss_bytes: Vec::new(),
            outcome: "fallback".into(),
        };
        fill_case(&cfg, ControlCase::WorkspaceMemoryCalibration, &mut case);
        assert!(matches!(case.kind, CaseKind::Calibration { .. }));
        assert!(case.scenario.outcome.contains("1.00 MB"));
        assert!(case.scenario.outcome.contains("2.00 MB"));
        assert!(case
            .scenario
            .outcome
            .contains("2 RSS bytes per logical byte"));
    }
}
