//! Load the fraud graph, checkpoint, and report logical / RSS / snapshot sizes.
//!
//! After the measurements, the run audits the checkpoint (ADR-1010): the
//! counts and one aggregate taken before the checkpoint must be what the live
//! store answers after it and, for a persistent store, what a store reopened
//! from the checkpoint answers. A difference fails the run; the report and
//! the frozen envelope carry only the measurements, as before.

use std::path::PathBuf;
use std::time::Duration;

use relate::{Database, OpenOptions, Result};
use relate_test_support::sampling::process_rss_bytes;
use serde::{Deserialize, Serialize};

use crate::fraud::{generate, FraudConfig};
use crate::harness::scalar;
use crate::load::load_fraud;

#[derive(Debug, Clone)]
pub struct CheckpointConfig {
    pub uri: String,
    pub scale: f64,
    pub graph_seed: u64,
    pub fanout_k: usize,
    pub cycle_len: usize,
    pub wal_dir: Option<PathBuf>,
    pub reset: bool,
    pub logical_graph_size_limit: Option<u64>,
    pub out: Option<PathBuf>,
}

impl Default for CheckpointConfig {
    fn default() -> Self {
        Self {
            uri: "./target/fraud-checkpoint".into(),
            scale: 0.05,
            graph_seed: 42,
            fanout_k: 12,
            cycle_len: 4,
            wal_dir: None,
            reset: false,
            logical_graph_size_limit: None,
            out: None,
        }
    }
}

impl CheckpointConfig {
    pub fn ci() -> Self {
        Self {
            scale: 0.05,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointReport {
    pub name: String,
    pub uri: String,
    pub scale: f64,
    pub nodes: i64,
    pub relationships: i64,
    pub accounts: i64,
    pub transfers: i64,
    pub logical_used_bytes: u64,
    pub rss_bytes: u64,
    pub data_file_bytes: u64,
}

/// What a fraud store answers about itself: the four counts the report
/// carries and the total transfer volume in cents. The volume sums
/// per-row integers, so it is exact whatever order the store scans in.
#[derive(Debug, Clone)]
pub(crate) struct StoreCounts {
    nodes: i64,
    relationships: i64,
    accounts: i64,
    transfers: i64,
    volume_cents: i64,
}

impl StoreCounts {
    pub(crate) fn read(conn: &mut relate::Connection) -> Result<Self> {
        Ok(Self {
            nodes: scalar(conn, "MATCH (n) RETURN count(n) AS n")?,
            relationships: scalar(conn, "MATCH ()-[r]->() RETURN count(r) AS n")?,
            accounts: scalar(conn, "MATCH (a:Account) RETURN count(a) AS n")?,
            transfers: scalar(conn, "MATCH ()-[t:TRANSFER]->() RETURN count(t) AS n")?,
            volume_cents: scalar(
                conn,
                "MATCH ()-[t:TRANSFER]->() RETURN sum(toInteger(round(t.amount * 100))) AS n",
            )?,
        })
    }

    /// The audit: `self` is the answer before the checkpoint, `after` what
    /// `stage` answers now. Every differing field is named with both values.
    pub(crate) fn expect_same(&self, after: &Self, stage: &str) -> Result<()> {
        let fields = [
            ("nodes", self.nodes, after.nodes),
            ("relationships", self.relationships, after.relationships),
            ("accounts", self.accounts, after.accounts),
            ("transfers", self.transfers, after.transfers),
            (
                "transfer volume (cents)",
                self.volume_cents,
                after.volume_cents,
            ),
        ];
        let diffs: Vec<String> = fields
            .iter()
            .filter(|(_, before, now)| before != now)
            .map(|(name, before, now)| {
                format!("{name} {before} before the checkpoint, {now} {stage}")
            })
            .collect();
        if diffs.is_empty() {
            return Ok(());
        }
        Err(relate::Error::semantic(format!(
            "fraud checkpoint audit: {}",
            diffs.join("; ")
        )))
    }
}

fn open_options(cfg: &CheckpointConfig) -> OpenOptions {
    OpenOptions {
        wal_dir: cfg.wal_dir.clone(),
        checkpoint_interval: Some(Duration::ZERO),
        logical_graph_size_limit: cfg.logical_graph_size_limit,
        ..OpenOptions::default()
    }
}

pub fn run(cfg: &CheckpointConfig) -> Result<CheckpointReport> {
    crate::memory::require_sampling_available()?;
    let graph = generate(&FraudConfig {
        seed: cfg.graph_seed,
        scale: cfg.scale,
        fanout_k: cfg.fanout_k,
        cycle_len: cfg.cycle_len,
    });
    if cfg.reset {
        relate_storage::reset_uri(&cfg.uri, cfg.wal_dir.as_deref())?;
    }
    let db = Database::open_with(&cfg.uri, open_options(cfg))?;
    let mut conn = db.connect()?;
    load_fraud(&mut conn, &graph)?;
    let before = StoreCounts::read(&mut conn)?;
    db.checkpoint()?;

    let (logical_used_bytes, _) = db.memory_usage()?;
    let rss_bytes = process_rss_bytes().expect("RSS sampling availability is checked at run start");
    let data_file_bytes = db.snapshot_data_bytes()?;

    let live = StoreCounts::read(&mut conn)?;

    // The audit sits after every measurement above, so the report's sizes
    // are those of the loaded store, not of a second open.
    before.expect_same(&live, "after it, live")?;
    if !relate_storage::is_memory_uri(&cfg.uri) {
        drop(conn);
        drop(db);
        let reopened = Database::open_with(&cfg.uri, open_options(cfg))?;
        before.expect_same(
            &StoreCounts::read(&mut reopened.connect()?)?,
            "in the reopened store",
        )?;
    }

    let report = CheckpointReport {
        name: "fraud-checkpoint".into(),
        uri: cfg.uri.clone(),
        scale: cfg.scale,
        nodes: live.nodes,
        relationships: live.relationships,
        accounts: live.accounts,
        transfers: live.transfers,
        logical_used_bytes,
        rss_bytes,
        data_file_bytes,
    };
    if let Some(path) = &cfg.out {
        crate::report::write_report(path, &report).map_err(relate::Error::storage)?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts() -> StoreCounts {
        StoreCounts {
            nodes: 10,
            relationships: 20,
            accounts: 8,
            transfers: 18,
            volume_cents: 123_456,
        }
    }

    #[test]
    fn identical_counts_pass() {
        counts().expect_same(&counts(), "after it").unwrap();
    }

    #[test]
    fn each_dropped_record_is_named_with_both_values() {
        let lost_transfer = StoreCounts {
            relationships: 19,
            transfers: 17,
            volume_cents: 123_000,
            ..counts()
        };
        let err = counts()
            .expect_same(&lost_transfer, "in the reopened store")
            .unwrap_err()
            .to_string();
        for named in [
            "relationships 20 before the checkpoint, 19 in the reopened store",
            "transfers 18 before the checkpoint, 17 in the reopened store",
            "transfer volume (cents) 123456 before the checkpoint, 123000 in the reopened store",
        ] {
            assert!(err.contains(named), "{err}");
        }
        assert!(!err.contains("accounts"), "{err}");
    }

    /// The seeded proof against a real store: load a small fraud graph,
    /// checkpoint, reopen, drop one transfer from the reopened store, and the
    /// audit must go red on exactly the counts a lost record moves.
    #[test]
    fn a_record_dropped_from_the_reopened_store_fails_the_audit() {
        let dir = tempfile::tempdir().unwrap();
        let uri = dir.path().join("db").to_str().unwrap().to_string();
        let cfg = CheckpointConfig {
            uri: uri.clone(),
            scale: 0.01,
            reset: true,
            ..CheckpointConfig::default()
        };
        let before = {
            let db = Database::open_with(&uri, open_options(&cfg)).unwrap();
            let mut conn = db.connect().unwrap();
            let graph = generate(&FraudConfig {
                seed: cfg.graph_seed,
                scale: cfg.scale,
                fanout_k: cfg.fanout_k,
                cycle_len: cfg.cycle_len,
            });
            load_fraud(&mut conn, &graph).unwrap();
            let before = StoreCounts::read(&mut conn).unwrap();
            db.checkpoint().unwrap();
            before
        };
        let db = Database::open_with(&uri, open_options(&cfg)).unwrap();
        let mut conn = db.connect().unwrap();
        let reopened = StoreCounts::read(&mut conn).unwrap();
        before
            .expect_same(&reopened, "in the reopened store")
            .expect("the reopened store matches before a record is dropped");
        conn.query("MATCH ()-[t:TRANSFER]->() WITH t LIMIT 1 DELETE t")
            .unwrap();
        let err = before
            .expect_same(
                &StoreCounts::read(&mut conn).unwrap(),
                "in the reopened store",
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains("fraud checkpoint audit:"), "{err}");
        assert!(err.contains("transfers"), "{err}");
        assert!(err.contains("relationships"), "{err}");
    }
}
