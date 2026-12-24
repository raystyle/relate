//! One user-level process, modeled on `hc server start|stop|status`.
//!
//! The parent starts a detached foreground child and waits until `ping`
//! succeeds. It does not bind a database. Every later call names one.

use crate::endpoint::{self, socket_path};
use crate::error::RelateError;
use crate::manager::StoreManager;
use crate::protocol;
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub fn serve(runtime: &Path) -> Result<(), RelateError> {
    serve_inner(runtime, None)
}

fn serve_inner(
    runtime: &Path,
    ready: Option<mpsc::Sender<Result<(), String>>>,
) -> Result<(), RelateError> {
    fs::create_dir_all(runtime)?;
    crate::telemetry::init(runtime);
    crate::telemetry::event("daemon.start", serde_json::json!({}), 0);
    let path = socket_path(runtime);
    let listener = match endpoint::bind_listener(&path) {
        Ok(listener) => listener,
        Err(error) => {
            notify(&ready, Err(error.to_string()));
            return Err(error.into());
        }
    };
    let identity = endpoint::socket_file_identity(&path)?;
    endpoint::write_pid_file(runtime)?;
    listener.set_nonblocking(true)?;
    notify(&ready, Ok(()));

    let manager = StoreManager::new();
    let stop = Arc::new(AtomicBool::new(false));
    let inflight = Arc::new(AtomicUsize::new(0));
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok(stream) => spawn_client(stream, &manager, &stop, &inflight),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => {
                cleanup(runtime, &path, &identity);
                return Err(error.into());
            }
        }
    }
    while inflight.load(Ordering::SeqCst) > 0 {
        thread::sleep(Duration::from_millis(5));
    }
    cleanup(runtime, &path, &identity);
    Ok(())
}

fn notify(ready: &Option<mpsc::Sender<Result<(), String>>>, message: Result<(), String>) {
    if let Some(ready) = ready {
        let _ = ready.send(message);
    }
}

fn cleanup(runtime: &Path, path: &Path, identity: &endpoint::SocketIdentity) {
    let _ = endpoint::remove_socket_file_if_owned(path, identity);
    endpoint::remove_pid_file_if_ours(runtime);
}

fn spawn_client(
    stream: endpoint::Accepted,
    manager: &StoreManager,
    stop: &Arc<AtomicBool>,
    inflight: &Arc<AtomicUsize>,
) {
    inflight.fetch_add(1, Ordering::SeqCst);
    let manager = manager.clone();
    let stop = Arc::clone(stop);
    let inflight = Arc::clone(inflight);
    thread::spawn(move || {
        let _ = handle_client(stream, &manager, &stop);
        inflight.fetch_sub(1, Ordering::SeqCst);
    });
}

const MAX_REQUEST_BYTES: usize = 1_000_000;

fn handle_client(
    mut stream: endpoint::Accepted,
    manager: &StoreManager,
    stop: &AtomicBool,
) -> Result<(), RelateError> {
    stream.set_timeouts()?;
    let line = match read_frame(&mut stream) {
        Ok(line) => line,
        Err(error) => {
            let response = json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": {"code": -32600, "message": error.message()}
            });
            stream.write_all(format!("{response}\n").as_bytes())?;
            stream.flush()?;
            return Ok(());
        }
    };
    let (response, shutting_down) = protocol::dispatch(manager, &line);
    stream.write_all(format!("{response}\n").as_bytes())?;
    stream.flush()?;
    if shutting_down {
        stop.store(true, Ordering::SeqCst);
    }
    Ok(())
}

fn read_frame(stream: &mut impl std::io::Read) -> Result<String, RelateError> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..read]);
        if let Some(end) = buf.iter().position(|byte| *byte == b'\n') {
            buf.truncate(end);
            break;
        }
        if buf.len() > MAX_REQUEST_BYTES {
            return Err(RelateError::new("request is too large"));
        }
    }
    String::from_utf8(buf).map_err(|_| RelateError::new("request is not utf-8"))
}

pub struct Running {
    runtime: std::path::PathBuf,
    join: Option<JoinHandle<Result<(), RelateError>>>,
}

impl Running {
    pub fn spawn(runtime: &Path) -> Result<Self, RelateError> {
        fs::create_dir_all(runtime)?;
        let dir = runtime.to_path_buf();
        let (tx, rx) = mpsc::channel();
        let join = thread::spawn(move || serve_inner(&dir, Some(tx)));
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => Ok(Self {
                runtime: runtime.to_path_buf(),
                join: Some(join),
            }),
            Ok(Err(message)) => Err(RelateError::new(message)),
            Err(_) => Err(RelateError::new("daemon did not open its endpoint")),
        }
    }

    pub fn runtime(&self) -> &Path {
        &self.runtime
    }

    pub fn stop(mut self) -> Result<(), RelateError> {
        let _ = request(&self.runtime, "shutdown", json!({}));
        match self.join.take() {
            Some(join) => match join.join() {
                Ok(result) => result,
                Err(_) => Err(RelateError::new("daemon thread panicked")),
            },
            None => Ok(()),
        }
    }
}

pub fn launch(runtime: &Path) -> Result<(), RelateError> {
    if probe(runtime).is_ok() {
        return Ok(());
    }
    fs::create_dir_all(runtime)?;
    let exe = std::env::current_exe()?;
    let log_path = runtime.join("daemon.log");
    let log = File::create(&log_path)?;
    let mut command = Command::new(exe);
    command
        .args(["daemon", "start", "--foreground", "--runtime"])
        .arg(runtime)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        // On Windows the daemon would inherit every inheritable handle
        // this CLI holds — including the stdout/stderr pipes a native
        // parent (Rust `Command::output()`, Python `subprocess` with
        // PIPE) holds open for EOF. The daemon outlives the CLI, so that
        // read hangs until the daemon exits. Stable std has no
        // handle-list API, so this clears the inherit flag on the CLI's
        // own stdio handles right before the spawn: the daemon then
        // inherits nothing pipe-shaped.
        crate::endpoint::clear_stdio_inherit()?;
    }
    command.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if probe(runtime).is_ok() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(20));
    }
    let log_text = fs::read_to_string(log_path).unwrap_or_default();
    Err(RelateError::new(format!(
        "daemon did not become ready\n{log_text}"
    )))
}

pub fn shutdown(runtime: &Path) -> Result<(), RelateError> {
    match request(runtime, "shutdown", json!({})) {
        Ok(_) => Ok(()),
        Err(error) if error.message().contains("not running") => Ok(()),
        Err(error) => Err(error),
    }
}

pub fn status(runtime: &Path) -> Value {
    let endpoint = socket_path(runtime).display().to_string();
    match probe(runtime) {
        Ok(_) => json!({
            "running": true,
            "pid": endpoint::read_pid_file(runtime),
            "endpoint": endpoint,
            "transport": endpoint::transport_name(),
        }),
        Err(_) => json!({
            "running": false,
            "endpoint": endpoint,
            "transport": endpoint::transport_name(),
        }),
    }
}

pub fn request(runtime: &Path, method: &str, params: Value) -> Result<Value, RelateError> {
    let mut stream = endpoint::connect(&socket_path(runtime)).map_err(|_| {
        RelateError::new("relate daemon is not running; start it with `relate daemon start`")
    })?;
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    });
    stream.write_all(format!("{payload}\n").as_bytes())?;
    stream.flush()?;
    let line = read_frame(&mut stream)?;
    let value: Value = serde_json::from_str(line.trim())?;
    if let Some(error) = value.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("daemon error");
        return Err(RelateError::new(message));
    }
    Ok(value.get("result").cloned().unwrap_or(Value::Null))
}

/// A liveness probe the caller can bound in time: a fresh nonce per call,
/// sent with the ping, and the answer is only accepted when it names the
/// same nonce. The transport itself carries no timeout on Windows named
/// pipes, so the deadline runs on the caller's side: the request rides a
/// helper thread and the caller waits with `recv_timeout`. A delayed or
/// foreign reply (a previous daemon instance, a response arriving after
/// the caller moved on) is discarded by nonce identity, and a daemon that
/// never answers surfaces as a deadline error, not a hang. The abandoned
/// helper thread stays blocked on its read until the reply arrives or the
/// process exits — the one-shape cost of timeout-free pipes.
pub fn probe(runtime: &Path) -> Result<(), RelateError> {
    probe_within(runtime, PROBE_TIMEOUT)
}

pub const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

pub fn probe_within(runtime: &Path, deadline: Duration) -> Result<(), RelateError> {
    let nonce = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0),
    )
    .unwrap_or(0);
    let runtime = runtime.to_path_buf();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let outcome = request(&runtime, "ping", json!({ "nonce": nonce })).and_then(|result| {
            match result.get("nonce").and_then(Value::as_u64) {
                Some(seen) if seen == nonce => Ok(()),
                _ => Err(RelateError::new("probe reply did not name our nonce")),
            }
        });
        let _ = tx.send(outcome);
    });
    match rx.recv_timeout(deadline) {
        Ok(outcome) => outcome,
        Err(_) => Err(RelateError::new(format!(
            "daemon did not answer the probe within {} ms",
            deadline.as_millis()
        ))),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch() -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("relate-daemon-{nanos}"));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn clients_share_one_process_and_stop_removes_only_our_socket() {
        let dir = scratch();
        let running = Running::spawn(&dir).unwrap();
        let first = request(
            &dir,
            "execute",
            json!({"database": dir.join("project-a.rl"), "cypher": "CREATE (n:Person {name: 'Ada'})"}),
        )
        .unwrap();
        // The execute result is the canonical envelope stream
        // (ScriptWire): one ADR-0224/0491 envelope per statement.
        assert_eq!(first["envelopes"][0]["stats"]["nodes_created"], 1);
        // A read of a store that was never created is refused
        // (MustExist): seed a node first, then read it back.
        request(
            &dir,
            "execute",
            json!({"database": dir.join("project-b.rl"), "cypher": "CREATE (n:Person {name: 'Bo'})"}),
        )
        .unwrap();
        let second = request(
            &dir,
            "execute",
            json!({
                "database": dir.join("project-b.rl"),
                "cypher": "MATCH (n) RETURN count(n) AS n",
                "read_only": true
            }),
        )
        .unwrap();
        assert_eq!(second["envelopes"][0]["rows"][0]["n"], 1);
        let listed = request(&dir, "list_stores", json!({})).unwrap();
        assert_eq!(listed["stores"].as_array().unwrap().len(), 2);
        let state = status(&dir);
        assert_eq!(state["running"], true);
        assert_eq!(state["transport"], "unix-socket");
        running.stop().unwrap();
        assert_eq!(status(&dir)["running"], false);
        assert!(!endpoint::socket_path(&dir).exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn read_only_create_does_not_open_and_a_huge_frame_is_refused() {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixStream;

        let dir = scratch();
        let running = Running::spawn(&dir).unwrap();
        let error = request(
            &dir,
            "execute",
            json!({
                "database": dir.join("new.rl"),
                "cypher": "CREATE (n:Person {name: 'Ada'})",
                "read_only": true
            }),
        )
        .unwrap_err();
        assert!(error.message().contains("read-only"));
        let listed = request(&dir, "list_stores", json!({})).unwrap();
        assert_eq!(listed["stores"].as_array().unwrap().len(), 0);

        let mut client = UnixStream::connect(endpoint::socket_path(&dir)).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut writer = client.try_clone().unwrap();
        let sender = thread::spawn(move || {
            let payload = vec![b'x'; MAX_REQUEST_BYTES + 1];
            let _ = writer.write_all(&payload);
        });
        let mut response = String::new();
        client.read_to_string(&mut response).unwrap();
        assert!(response.contains("too large"), "{response}");
        sender.join().unwrap();
        running.stop().unwrap();
        let _ = fs::remove_dir_all(dir);
    }
}
