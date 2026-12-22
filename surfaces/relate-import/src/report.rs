//! The result of one import run: one JSON object (ADR-0724 item 6), the same
//! shape for a real run and for `--check`.

use std::collections::BTreeMap;

use serde_json::{json, Value};

/// The rejected rows a result lists, and whether the list was cut.
pub struct Listed<'a> {
    pub rows: &'a [Rejected],
    pub truncated: bool,
}

/// Rejected rows listed in the report; the total always counts every one.
pub const MAX_LISTED_REJECTS: usize = 1000;

#[derive(Debug, Clone)]
pub struct Rejected {
    pub file: String,
    pub line: u64,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct GroupSchema {
    pub kind: &'static str,
    pub tag: String,
    pub files: Vec<String>,
    pub columns: Vec<(String, String)>,
}

#[derive(Debug, Default)]
pub struct Report {
    pub check: bool,
    pub store: String,
    pub nodes: u64,
    pub relationships: u64,
    pub nodes_by_label: BTreeMap<String, u64>,
    pub relationships_by_type: BTreeMap<String, u64>,
    pub rejected: Vec<Rejected>,
    pub rejected_total: u64,
    pub indexes: Vec<String>,
    /// The id indexes that are the owned index of a uniqueness constraint.
    pub constraints: Vec<String>,
    pub schema: Vec<GroupSchema>,
    /// The graph type installed (or, under `--check`, that would be), when
    /// `--graph-type` was set (ADR-0751).
    pub graph_type: Option<String>,
    pub elapsed_ms: u64,
    pub peak_rss_bytes: Option<u64>,
}

impl Report {
    pub fn reject(&mut self, file: &str, line: u64, reason: String) {
        self.rejected_total += 1;
        if self.rejected.len() < MAX_LISTED_REJECTS {
            self.rejected.push(Rejected {
                file: file.to_string(),
                line,
                reason,
            });
        }
    }

    /// The rejected rows a result lists: `max_rows` caps them (ADR-0196-style,
    /// for agent runs); `None` lists everything kept, up to
    /// [`MAX_LISTED_REJECTS`]. The one place the listing policy lives.
    pub fn listed(&self, max_rows: Option<usize>) -> Listed<'_> {
        let cap = max_rows
            .unwrap_or(MAX_LISTED_REJECTS)
            .min(MAX_LISTED_REJECTS);
        let rows = &self.rejected[..self.rejected.len().min(cap)];
        Listed {
            rows,
            truncated: (rows.len() as u64) < self.rejected_total,
        }
    }

    pub fn to_json(&self, max_rows: Option<usize>) -> Value {
        let Listed { rows, truncated } = self.listed(max_rows);
        let listed: Vec<Value> = rows
            .iter()
            .map(|r| json!({"file": r.file, "line": r.line, "reason": r.reason}))
            .collect();
        let schema: Vec<Value> = self
            .schema
            .iter()
            .map(|g| {
                let columns: Vec<Value> = g
                    .columns
                    .iter()
                    .map(|(name, ty)| json!({"name": name, "type": ty}))
                    .collect();
                json!({"kind": g.kind, "tag": g.tag, "files": g.files, "columns": columns})
            })
            .collect();
        let mut out = json!({
            "check": self.check,
            "store": self.store,
            "nodes": self.nodes,
            "relationships": self.relationships,
            "nodes_by_label": self.nodes_by_label,
            "relationships_by_type": self.relationships_by_type,
            "indexes": self.indexes,
            "constraints": self.constraints,
            "schema": schema,
            "rejected": {"total": self.rejected_total, "rows": listed, "truncated": truncated},
            "elapsed_ms": self.elapsed_ms,
            "peak_rss_bytes": self.peak_rss_bytes,
        });
        if let Some(spec) = &self.graph_type {
            out["graph_type"] = json!(spec);
        }
        out
    }
}

/// Peak resident set of this process, where the platform reports it.
#[expect(clippy::undocumented_unsafe_blocks, reason = "predates the lint")]
pub fn peak_rss_bytes() -> Option<u64> {
    #[cfg(unix)]
    {
        // SAFETY: `getrusage` fills the zeroed struct it is handed.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
            return None;
        }
        let max = u64::try_from(usage.ru_maxrss).ok()?;
        // macOS reports bytes, Linux kibibytes.
        Some(if cfg!(target_os = "macos") {
            max
        } else {
            max * 1024
        })
    }
    #[cfg(not(unix))]
    {
        None
    }
}
