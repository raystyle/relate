//! 遥测:OTLP 语义的两级出口,**默认关闭,显式开启**(owner 裁定:
//! 本地工具不默认写任何东西)。
//!
//! 开启 = `RELATE_TELEMETRY=file|otlp|both`(file 是 L1 本地
//! JSONL,otlp 是 L2 OTLP 直发,both 双开);unset/其他值 = 全关,
//! 零文件零外发零开销。
//!
//! - **L1 文件**:结构化 JSONL 事件写默认 runtime 的
//!   `telemetry.log`(`RELATE_TELEMETRY_LOG` 可改路径)——span
//!   名/属性对齐 OTLP 语义,用户侧采集器可拉取;零外发。
//! - **L2 OTLP 直发**:`OTEL_EXPORTER_OTLP_ENDPOINT` +
//!   `OTEL_EXPORTER_OTLP_HEADERS`,OTLP/HTTP+JSON 协议(自拼薄
//!   exporter:ureq + serde,零 tokio/tonic 树)。
//!
//! 埋点面(fork 的核心问题面):每语句耗时与错误分类、daemon
//! 生命周期、库开合、面启停、同库写排队。遥测失败永不影响业务
//! 路径(采集器丢就丢了)。

use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// The one process-wide sink: L1 file, L2 OTLP, both, or none (unset
/// or a failure to initialize disables it for the run, never the run).
static SINK: Mutex<Option<Sink>> = Mutex::new(None);

enum Sink {
    File(std::fs::File),
    Otlp {
        endpoint: String,
        headers: Vec<(String, String)>,
    },
    Both(Box<std::fs::File>, String, Vec<(String, String)>),
}

/// Which lanes `RELATE_TELEMETRY` asked for: absent (or unrecognized)
/// means fully off — the local tool writes nothing by default.
enum Lanes {
    File,
    Otlp,
    Both,
}

fn lanes() -> Option<Lanes> {
    match std::env::var("RELATE_TELEMETRY").as_deref() {
        Ok("file") => Some(Lanes::File),
        Ok("otlp") => Some(Lanes::Otlp),
        Ok("both") => Some(Lanes::Both),
        _ => None,
    }
}

/// Initialize from the environment. Opt-in: nothing runs unless
/// `RELATE_TELEMETRY` names a lane; errors disable the failing lane,
/// never the process.
pub fn init(default_runtime: &std::path::Path) {
    let mut guard = SINK.lock().unwrap_or_else(|e| e.into_inner());
    // Re-configuration, not augmentation: a later init with no lane
    // named clears any sink the earlier init built.
    let Some(lane) = lanes() else {
        *guard = None;
        return;
    };
    // The file opens only when a lane actually wants it — a closed
    // default must leave no telemetry.log behind, not even 0 bytes.
    let needs_file = matches!(lane, Lanes::File | Lanes::Both);
    let file = needs_file.then(|| open_log_file(default_runtime)).flatten();
    let otlp = (matches!(lane, Lanes::Otlp | Lanes::Both))
        .then(read_otlp_config)
        .flatten();
    *guard = match (file, otlp) {
        (Some(file), Some((endpoint, headers))) => {
            Some(Sink::Both(Box::new(file), endpoint, headers))
        }
        (Some(file), None) => Some(Sink::File(file)),
        (None, Some((endpoint, headers))) => Some(Sink::Otlp { endpoint, headers }),
        // `otlp` without an endpoint, or `file` without a writable
        // path: the lane cannot run, and no other lane was asked for.
        (None, None) => None,
    };
}

/// Re-initialize for a fresh log path (tests): the same init with a
/// guaranteed-clean sink.
pub fn init_for_tests(default_runtime: &std::path::Path) {
    init(default_runtime)
}

/// One event, OTLP span-shaped: name + attributes + duration. The
/// emitter never blocks the caller longer than one write/POST.
pub fn event(name: &str, attributes: Value, elapsed_ns: u128) {
    let mut guard = SINK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(sink) = guard.as_mut() else {
        return;
    };
    let span = span_json(name, attributes, elapsed_ns);
    match sink {
        Sink::File(file) => write_line(file, &span),
        Sink::Otlp { endpoint, headers } => post_otlp(endpoint, headers, &span),
        Sink::Both(file, endpoint, headers) => {
            write_line(file, &span);
            post_otlp(endpoint, headers, &span);
        }
    }
}

fn span_json(name: &str, attributes: Value, elapsed_ns: u128) -> Value {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    json!({
        "name": name,
        "traceId": trace_id(now),
        "spanId": span_id(now),
        "kind": 1, // INTERNAL
        "startTimeUnixNano": now.as_nanos().saturating_sub(elapsed_ns).to_string(),
        "endTimeUnixNano": now.as_nanos().to_string(),
        "attributes": attributes,
    })
}

/// One trace per process run, one span per event: the local tool's
/// shape — correlated, not distributed.
fn trace_id(now: std::time::Duration) -> String {
    format!(
        "{:032x}",
        (now.as_nanos() as u64 as u128) ^ (std::process::id() as u128) << 64
    )
}

fn span_id(now: std::time::Duration) -> String {
    format!(
        "{:016x}",
        (now.subsec_nanos() as u64) ^ (std::process::id() as u64) << 32
    )
}

fn write_line(file: &mut std::fs::File, span: &Value) {
    let mut line = span.to_string();
    line.push('\n');
    let _ = file.write_all(line.as_bytes());
    let _ = file.flush();
}

fn post_otlp(endpoint: &str, headers: &[(String, String)], span: &Value) {
    // OTLP/HTTP+JSON: one resourceSpans per POST, best effort — a
    // dropped event is telemetry loss, never a business failure.
    // O2/OTLP: span attributes must be [{"key","value":{typed}}] — a flat
    // map is a 400 the best-effort lane swallows whole (verified A/B).
    // L1 keeps the reader-friendly flat map; only the wire converts.
    let mut wire_span = span.clone();
    if let Some(map) = span.get("attributes").and_then(|a| a.as_object()) {
        let attrs: Vec<Value> = map
            .iter()
            .filter_map(|(k, v)| {
                let value = match v {
                    Value::String(s) => json!({"stringValue": s}),
                    Value::Bool(b) => json!({"boolValue": b}),
                    Value::Number(n) => json!({"intValue": n.to_string()}),
                    Value::Null => return None,
                    other => json!({"stringValue": other.to_string()}),
                };
                Some(json!({"key": k, "value": value}))
            })
            .collect();
        wire_span["attributes"] = Value::Array(attrs);
    }
    let body = json!({
        "resourceSpans": [{
            "resource": {
                "attributes": [
                    {"key": "service.name", "value": {"stringValue": "relate-daemon"}},
                ]
            },
            "scopeSpans": [{
                "scope": {"name": "relate-daemon"},
                "spans": [wire_span],
            }]
        }]
    });
    let Ok(bytes) = serde_json::to_vec(&body) else {
        return;
    };
    // platform-verifier must be BOTH the feature flag and the agent's
    // root_certs — the bare `ureq::post` default stays webpki-roots and
    // silently drops every POST against a private CA.
    let agent = ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .new_agent();
    let mut request = agent.post(&format!("{endpoint}/v1/traces"));
    for (key, value) in headers {
        request = request.header(key, value);
    }
    let _ = request
        .header("Content-Type", "application/json")
        .send(bytes.as_slice());
}

fn open_log_file(default_runtime: &std::path::Path) -> Option<std::fs::File> {
    let path: PathBuf = match std::env::var("RELATE_TELEMETRY_LOG") {
        Ok(flagged) => PathBuf::from(flagged),
        Err(_) => default_runtime.join("telemetry.log"),
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()
}

/// `OTEL_EXPORTER_OTLP_HEADERS` = `key1=value1,key2=value2`, the OTel
/// standard spelling; also accepts the OpenObserve pairing
/// (`Authorization=Basic …,stream-name=…`).
fn read_otlp_config() -> Option<(String, Vec<(String, String)>)> {
    let endpoint = std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").ok()?;
    let headers = std::env::var("OTEL_EXPORTER_OTLP_HEADERS")
        .unwrap_or_default()
        .split(',')
        .filter_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            Some((key.trim().to_string(), value.trim().to_string()))
        })
        .collect();
    Some((endpoint, headers))
}
