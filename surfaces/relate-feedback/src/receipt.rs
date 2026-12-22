//! The local feedback receipt log (ADR-0588 §1): one JSON object per line
//! under the caller's config directory, so a person can see what was sent.
//!
//! A receipt exists for a locally rejected report and for every send
//! attempt; an authorization skip returns before this module is
//! reached. A rejected report's receipt records `payload: null` — rejected
//! text is never written — while a send attempt records the full payload it
//! transmitted. The caller maps a write failure to `receipt_path: null` and
//! carries on: a receipt never fails the command.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;

use crate::outcome::{Outcome, Reason, ReceiptStatus, ReceiptedDetail};
use crate::report::Payload;

/// The receipt log's filename inside the config directory.
pub const RECEIPTS_FILE: &str = "feedback-receipts.jsonl";

/// One receipt to append to the local receipt log.
pub struct ReceiptEntry<'a> {
    pub time: DateTime<Utc>,
    pub request_id: &'a str,
    pub destination: &'a str,
    pub elapsed_ms: u64,
    pub detail: &'a ReceiptedDetail,
}

/// One serialized JSONL line written to the receipt log.
#[derive(Serialize)]
struct ReceiptLine<'a> {
    time: String,
    outcome: Outcome,
    reason: Reason,
    request_id: &'a str,
    report_id: Option<&'a str>,
    destination: &'a str,
    elapsed_ms: u64,
    payload: Option<&'a Payload>,
}

/// Path of the receipt log inside a config directory.
pub fn receipts_path(dir: &Path) -> PathBuf {
    dir.join(RECEIPTS_FILE)
}

/// Append one receipt and return its [`ReceiptStatus`]. A permission or write
/// failure returns [`ReceiptStatus::WriteFailed`]: the log holds report text,
/// so a directory or file that cannot be made owner-only fails the append
/// instead of weakening the guarantee.
pub fn append(dir: &Path, entry: &ReceiptEntry<'_>) -> ReceiptStatus {
    match write_line(dir, entry) {
        Ok(path) => ReceiptStatus::Recorded(path),
        Err(err) => ReceiptStatus::WriteFailed(err.to_string()),
    }
}

fn write_line(dir: &Path, entry: &ReceiptEntry<'_>) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    let path = receipts_path(dir);
    let reason = entry.detail.reason();
    let line = ReceiptLine {
        time: entry.time.to_rfc3339_opts(SecondsFormat::Secs, true),
        outcome: reason.outcome(),
        reason,
        request_id: entry.request_id,
        report_id: entry.detail.report_id(),
        destination: entry.destination,
        elapsed_ms: entry.elapsed_ms,
        payload: entry.detail.transmitted(),
    };
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    let mut bytes = serde_json::to_vec(&line).expect("a receipt line serializes");
    bytes.push(b'\n');
    file.write_all(&bytes)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outcome::{AttemptFailure, LocalRejectionReason};
    use crate::test_support::{payload, receipt_lines};

    fn fixed_time() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-12T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn append_recorded(
        dir: &Path,
        request_id: &str,
        destination: &str,
        elapsed_ms: u64,
        detail: &ReceiptedDetail,
    ) {
        assert_eq!(
            append(
                dir,
                &ReceiptEntry {
                    time: fixed_time(),
                    request_id,
                    destination,
                    elapsed_ms,
                    detail,
                },
            ),
            ReceiptStatus::Recorded(receipts_path(dir))
        );
    }

    #[cfg(unix)]
    fn append_sent_and_assert_owner_only(dir: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let detail = ReceiptedDetail::Sent {
            payload: Box::new(payload()),
        };
        append_recorded(dir, "id", "http://127.0.0.1:9/track", 0, &detail);
        let file_mode = fs::metadata(receipts_path(dir))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let dir_mode = fs::metadata(dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);
        assert_eq!(dir_mode, 0o700);
    }

    #[test]
    fn a_rejection_receipt_never_stores_report_text() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let detail = ReceiptedDetail::Rejected {
            reason: LocalRejectionReason::PolicyViolation,
            violations: Vec::new(),
        };
        append_recorded(dir, "id-1", "https://api.mixpanel.com/track", 3, &detail);
        let lines = receipt_lines(dir);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["outcome"], "rejected");
        assert_eq!(lines[0]["reason"], "policy_violation");
        assert!(lines[0]["report_id"].is_null());
        assert!(lines[0]["payload"].is_null());
        assert_eq!(lines[0]["time"], "2026-11-12T12:00:00Z");
    }

    #[test]
    fn a_send_receipt_records_the_payload_and_appends() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let payload = payload();
        let detail = ReceiptedDetail::Sent {
            payload: Box::new(payload.clone()),
        };
        for _ in 0..2 {
            append_recorded(
                dir,
                &payload.request_id,
                "http://127.0.0.1:9/track",
                7,
                &detail,
            );
        }
        let lines = receipt_lines(dir);
        assert_eq!(lines.len(), 2, "one JSON object per line");
        assert_eq!(lines[0]["payload"]["expected"], payload.expected);
        assert_eq!(lines[1]["report_id"], payload.request_id);
    }

    #[test]
    fn not_configured_receipt_records_null_payload() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        append_recorded(
            dir,
            "id-nc",
            "https://sink.example/track",
            1,
            &ReceiptedDetail::NotConfigured,
        );
        let lines = receipt_lines(dir);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["outcome"], "failed");
        assert_eq!(lines[0]["reason"], "not_configured");
        assert!(lines[0]["report_id"].is_null());
        assert!(lines[0]["payload"].is_null());
    }

    #[test]
    fn attempt_failed_receipt_records_transmitted_payload() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let payload = payload();
        let detail = ReceiptedDetail::AttemptFailed {
            reason: AttemptFailure::Timeout,
            payload: Box::new(payload.clone()),
        };
        append_recorded(
            dir,
            &payload.request_id,
            "http://127.0.0.1:9/track",
            9,
            &detail,
        );
        let lines = receipt_lines(dir);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["outcome"], "unknown");
        assert_eq!(lines[0]["reason"], "timeout");
        assert!(lines[0]["report_id"].is_null());
        assert_eq!(lines[0]["payload"]["expected"], payload.expected);
    }

    #[cfg(unix)]
    #[test]
    fn receipts_are_owner_only() {
        let tmp = tempfile::tempdir().unwrap();
        append_sent_and_assert_owner_only(&tmp.path().join("relate"));
    }

    #[cfg(unix)]
    #[test]
    fn a_pre_existing_loose_log_and_directory_are_tightened() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("relate");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(receipts_path(&dir), "").unwrap();
        fs::set_permissions(receipts_path(&dir), fs::Permissions::from_mode(0o644)).unwrap();
        append_sent_and_assert_owner_only(&dir);
    }
}
