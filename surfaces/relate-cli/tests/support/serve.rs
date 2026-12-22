//! The shared `serve` e2e harness (ADR-0232, ADR-0306): the credential
//! every serve suite pins — its Basic header derived from it, never
//! pinned beside it — plus spawn `serve` on ephemeral loopback ports
//! with piped stderr (so tests assert on the banner lines), wait for the
//! ports, and stop the child on SIGINT — or wait for a child that exits by
//! itself (a startup failure) and drain its stderr — one copy of the
//! spawn/port/SIGINT/wait policy, shared by `e2e_serve.rs`,
//! `e2e_serve_bolt.rs`, `e2e_serve_read_only.rs`,
//! `e2e_serve_durability.rs`, and `e2e_serve_folder_codec.rs`.
//!
//! Compiled only when both served surfaces are in the build — the same
//! gate as the suites that use it (a lean bundle's `serve` has no
//! `--http`/`--mcp` to spawn with).

#[cfg(all(unix, any(feature = "bolt", feature = "http")))]
use std::ffi::OsStr;
use std::io::Read;
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use base64::Engine;

use super::{cli_command, tempdir};
use tempfile::TempDir;

/// The pinned credential every serve suite uses (`neo4j:s3cret`, the
/// same credential the `relate-http` surface tests pin).
pub const AUTH: &str = "neo4j:s3cret";

/// The RFC 7617 Basic header for [`AUTH`]: derived from the credential,
/// never pinned beside it, so the credential stays one fact — rotating it
/// cannot leave a stale blob silently failing every authed request as a
/// confusing 401.
pub fn auth_header() -> String {
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(AUTH)
    )
}

/// Reserve an ephemeral loopback port for the child to bind. The listener
/// drops before the child starts; the tiny race is the accepted test idiom.
pub fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// The serve store path under a tempdir (`<dir>/graph`) — one
/// `.expect` for the store path's UTF-8 (the `binary_path_str` policy
/// in `support/mod.rs`, for the store path instead of the binary
/// path). Every serve suite routes its `<dir>/graph` store path through it.
pub fn graph_db(dir: &TempDir) -> String {
    dir.path()
        .join("graph")
        .to_str()
        .expect("the store path is UTF-8")
        .to_string()
}

const POLL_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_STEP: Duration = Duration::from_millis(50);

fn serve_poll<T>(probe: impl FnMut() -> Option<T>) -> Option<T> {
    super::poll_until(POLL_TIMEOUT, POLL_STEP, probe)
}

/// Wait until both ports accept connections (or fail the test).
pub fn wait_for_ports(ports: &[u16]) {
    for &port in ports {
        serve_poll(|| TcpStream::connect(("127.0.0.1", port)).ok())
            .unwrap_or_else(|| panic!("port {port} never came up"));
    }
}

/// A spawned `relate serve` plus the tempdir that is its `HOME`: the
/// guard owns the child and the directory for the child's lifetime, so
/// nothing is leaked and a failing assert still reaps the server via
/// [`ServeChild::stop`]. The `Child` is private to the guard — every
/// SIGINT/wait/drain goes through the guard's methods, so no consumer can
/// split the child from the tempdir that must outlive it.
pub struct ServeChild {
    child: Child,
    _home: TempDir,
}

/// The one spawn-policy core every serve spawner calls: create the tempdir
/// that is the child's `HOME`, apply it plus the caller's `Stdio` triple,
/// spawn with command context on failure, and return the [`ServeChild`]
/// carrier. Callers prepare args and any extra env on `cmd` first.
fn spawn_child_with_home(
    cmd: &mut Command,
    stdin: Stdio,
    stdout: Stdio,
    stderr: Stdio,
) -> ServeChild {
    let home = tempdir();
    cmd.env("HOME", home.path())
        .stdin(stdin)
        .stdout(stdout)
        .stderr(stderr);
    let child = cmd.spawn().unwrap_or_else(|e| panic!("spawn {cmd:?}: {e}"));
    ServeChild { child, _home: home }
}

/// Spawn through [`spawn_child_with_home`] with null stdout and piped stderr.
fn spawn_with_home(cmd: &mut Command, stdin: Stdio) -> ServeChild {
    spawn_child_with_home(cmd, stdin, Stdio::null(), Stdio::piped())
}

/// Spawn `relate serve` with the auth env scrubbed unless the caller
/// sets it (via `auth`: `Some("user:password")` sets `RELATE_AUTH`,
/// `None` removes it so the generated-token path runs).
pub fn spawn_serve(db: &str, http_port: u16, mcp_port: u16, auth: Option<&str>) -> ServeChild {
    spawn_serve_with(db, http_port, mcp_port, auth, &[])
}

/// The serve command every spawner starts from — the one copy of the
/// `serve [--database DB]` base plus the surface arguments the spawner
/// names, so no spawner re-assembles the base shape.
fn serve_args(db: Option<&str>, surfaces: &[&str]) -> Command {
    let mut cmd = cli_command();
    cmd.arg("serve");
    if let Some(db) = db {
        cmd.args(["--database", db]);
    }
    cmd.args(surfaces);
    cmd
}

/// [`serve_args`] for the both-surface run (`--http`, `--mcp` listeners)
/// plus the caller's trailing `extra` arguments.
fn serve_command(db: &str, http_port: u16, mcp_port: u16, extra: &[&str]) -> Command {
    let mut cmd = serve_args(
        Some(db),
        &[
            "--http",
            &http_port.to_string(),
            "--mcp",
            &mcp_port.to_string(),
        ],
    );
    cmd.args(extra);
    cmd
}

/// The auth env policy every spawner applies — the one copy of the
/// `Some` sets / `None` scrubbed fold.
fn apply_auth(cmd: &mut Command, auth: Option<&str>) {
    match auth {
        Some(cred) => {
            cmd.env("RELATE_AUTH", cred);
        }
        None => {
            cmd.env_remove("RELATE_AUTH");
        }
    }
}

/// [`spawn_serve`] plus extra trailing arguments (e.g. `--bolt PORT`,
/// `--bolt-identity STRING`, `--read-only[=snapshot|live]`,
/// `--durability-mode MODE`).
pub fn spawn_serve_with(
    db: &str,
    http_port: u16,
    mcp_port: u16,
    auth: Option<&str>,
    extra: &[&str],
) -> ServeChild {
    spawn_serve_with_env(db, http_port, mcp_port, auth, extra, &[])
}

/// [`spawn_serve_with`] plus extra child-only environment entries — the
/// serve suites' one way to set a variable the spawn policy does not own
/// (a `RELATE_DURABILITY_MODE` value, ADR-0470) without each test
/// hand-rolling its own spawn.
pub fn spawn_serve_with_env(
    db: &str,
    http_port: u16,
    mcp_port: u16,
    auth: Option<&str>,
    extra: &[&str],
    envs: &[(&str, &str)],
) -> ServeChild {
    let mut cmd = serve_command(db, http_port, mcp_port, extra);
    for (key, value) in envs {
        cmd.env(key, value);
    }
    apply_auth(&mut cmd, auth);
    spawn_with_home(&mut cmd, Stdio::null())
}

/// Spawn the mixed run — the HTTP listener beside the foreground stdio
/// transport (`--mcp stdio`) — with its stdin held OPEN: the stdio
/// transport blocks reading it, so the run stays alive until a signal
/// lands, which is exactly what the mixed-run disposition pin asserts
/// (SIGINT must still terminate it by default disposition; the guard's
/// child owns the open pipe, so the run lives as long as the guard).
#[cfg(all(unix, feature = "mcp"))]
pub fn spawn_mixed_stdio_serve(db: &str, http_port: u16) -> ServeChild {
    let mut cmd = serve_args(
        Some(db),
        &["--http", &http_port.to_string(), "--mcp", "stdio"],
    );
    apply_auth(&mut cmd, None);
    spawn_with_home(&mut cmd, Stdio::piped())
}

/// Spawn `serve` with one surface invocation (`surface`, e.g.
/// `["--bolt", "0"]` or `["--mcp", "stdio"]`) and one
/// deliberately malformed env var: `key` set to `value` on the child's
/// environment only, never the test process, so the pin stays race-free
/// under the parallel harness. The shared core of the startup-ordering
/// regression pins: the malformed read must fail before auth's
/// generated-token path can persist `<store>.auth-token`, so the child
/// exits 1 leaving no token file. `RELATE_AUTH` is removed so the
/// generated-token path is the one auth would take.
#[cfg(all(unix, any(feature = "bolt", feature = "http", feature = "mcp")))]
fn spawn_malformed_env(
    db: &str,
    surface: &[&str],
    key: &str,
    value: impl AsRef<OsStr>,
) -> ServeChild {
    let mut cmd = serve_args(Some(db), surface);
    cmd.env(key, value.as_ref()).env_remove("RELATE_AUTH");
    spawn_with_home(&mut cmd, Stdio::null())
}

/// Spawn `serve --bolt 0` with a deliberately malformed
/// `RELATE_IDENTITY` — a non-UTF-8 value. The startup-ordering
/// regression pin: the identity read must fail before auth's
/// generated-token path can persist `<store>.auth-token`, so the child
/// exits 1 leaving no token file. The spawn policy (tempdir `HOME`,
/// scrubbed `RELATE_AUTH`, the Stdio triple) is
/// [`spawn_malformed_env`]'s.
#[cfg(all(unix, feature = "bolt"))]
pub fn spawn_serve_with_malformed_identity(db: &str) -> ServeChild {
    use std::os::unix::ffi::OsStrExt;

    let value = OsStr::from_bytes(b"\xff");
    spawn_malformed_env(db, &["--bolt", "0"], "RELATE_IDENTITY", value)
}

/// Spawn `serve --bolt 0` with a deliberately malformed
/// `RELATE_MAX_CONNECTIONS` — a non-numeric value. The
/// startup-ordering regression pin, the malformed-identity shape
/// mirrored: the connection-cap resolution must fail before auth's
/// generated-token path can persist `<store>.auth-token`, so the child
/// exits 1 leaving no token file. The spawn policy (tempdir `HOME`,
/// scrubbed `RELATE_AUTH`, the Stdio triple) is
/// [`spawn_malformed_env`]'s.
#[cfg(all(unix, feature = "bolt"))]
pub fn spawn_serve_with_malformed_max_connections(db: &str) -> ServeChild {
    spawn_malformed_env(
        db,
        &["--bolt", "0"],
        "RELATE_MAX_CONNECTIONS",
        "not-a-count",
    )
}

/// Spawn `serve --http 0` with a deliberately malformed
/// `RELATE_TX_IDLE_TIMEOUT_SECS` — a non-numeric value (ADR-0435 §4).
/// The startup-ordering regression pin: the managed-transaction limits
/// resolve before auth's generated-token path, so the child exits 1
/// leaving no token file.
#[cfg(all(unix, feature = "http"))]
pub fn spawn_serve_with_malformed_tx_idle_timeout(db: &str) -> ServeChild {
    spawn_malformed_env(
        db,
        &["--http", "0"],
        "RELATE_TX_IDLE_TIMEOUT_SECS",
        "not-a-timeout",
    )
}

/// Spawn `serve --database :memory: --mcp stdio` with one deliberately
/// malformed env var. The stdio-only startup-ordering pin: the admission
/// knobs resolve before the stdio early return, so a malformed
/// cap/deadline variable still fails startup with exit 1. The spawn policy
/// (tempdir `HOME`, scrubbed `RELATE_AUTH`, the Stdio triple, the
/// child-only environment) is [`spawn_malformed_env`]'s.
#[cfg(unix)]
pub fn spawn_stdio_with_malformed_env(key: &str) -> ServeChild {
    spawn_malformed_env(":memory:", &["--mcp", "stdio"], key, "soon")
}

/// The assert half of the malformed-env setup-ordering pins: the child
/// `spawn` starts fails startup with exit 1, the `needle` names the
/// malformed variable as the reported failure, and — because auth must
/// not have run yet — no token file is left behind. One copy of the
/// wait/exit/needle/token policy beside [`spawn_malformed_env`]'s spawn
/// half, so the per-variable tests (identity, max-connections, tx idle
/// timeout — across the serve suites) state only their spawn helper and
/// needle.
#[cfg(unix)]
pub fn malformed_env_fails_before_auth(db: &str, spawn: fn(&str) -> ServeChild, needle: &str) {
    let mut child = spawn(db);
    let (status, stderr) = child.wait_and_drain_stderr();
    assert_eq!(status.code(), Some(1), "serve must exit 1: {stderr}");
    assert!(
        stderr.contains(needle),
        "the reported failure must be {needle}: {stderr}"
    );
    let token = relate_auth::token_path(db)
        .expect("the temp store path is a local URI")
        .expect("a persistent store has a token path");
    assert!(
        !token.exists(),
        "a malformed env var ({needle}) must fail before auth persists {}",
        token.display()
    );
}

fn reap_child(child: &mut Child) {
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn wait_for_child_exit(child: &mut Child, what: &str) -> std::process::ExitStatus {
    serve_poll(|| child.try_wait().unwrap()).unwrap_or_else(|| {
        reap_child(child);
        panic!("serve {what}");
    })
}

impl ServeChild {
    /// Send the child SIGINT and wait for the exit — the one unsafe kill
    /// plus the bounded wait, shared by [`Self::sigint_and_drain_stderr`]
    /// and [`Self::stop`]'s unix arm. `what` names the wait in the
    /// deadline panic ("did not exit on SIGINT", "did not stop").
    #[cfg(unix)]
    fn sigint_and_wait(&mut self, what: &str) -> std::process::ExitStatus {
        // SAFETY: signaling our own spawned child process by pid.
        unsafe { libc::kill(self.child.id() as i32, libc::SIGINT) };
        wait_for_child_exit(&mut self.child, what)
    }

    /// Drain the piped stderr for assertions. Called once the child has
    /// exited (SIGINT'd or self-exited): the pipe hits EOF when the
    /// process is gone, so the read completes.
    fn drain_stderr(&mut self) -> String {
        let mut stderr = String::new();
        self.child
            .stderr
            .take()
            .expect("serve stderr is piped")
            .read_to_string(&mut stderr)
            .expect("drain serve stderr");
        stderr
    }

    /// Hand the piped stderr to a reader thread and return its lines as
    /// they are printed. The thread keeps draining until the child exits,
    /// so the pipe never fills; after this call the stderr is no longer
    /// available to [`Self::sigint_and_drain_stderr`]. Lets a test wait for
    /// the startup banner (printed once every listener is bound) instead
    /// of probing a port with a connection that would hold a slot.
    pub fn stderr_lines(&mut self) -> std::sync::mpsc::Receiver<String> {
        use std::io::BufRead;
        let stderr = self.child.stderr.take().expect("serve stderr is piped");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // Raw bytes, lossily decoded: a non-UTF-8 byte in a line must
            // not end the drain (the child would block on a full pipe),
            // and a read error is the pipe closing with the child.
            let mut reader = std::io::BufReader::new(stderr);
            let mut line = Vec::new();
            while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                let text = String::from_utf8_lossy(&line).trim_end().to_owned();
                line.clear();
                if tx.send(text).is_err() {
                    break;
                }
            }
        });
        rx
    }

    /// SIGINT the child, wait for the exit, and drain its stderr for
    /// assertions. A hang is a failure with the same kill-and-panic
    /// fallback [`Self::stop`] has — a server that misses SIGINT must not
    /// hang the suite. Returns the exit status for shutdown-path
    /// assertions.
    #[cfg(unix)]
    pub fn sigint_and_drain_stderr(&mut self) -> (std::process::ExitStatus, String) {
        let status = self.sigint_and_wait("did not exit on SIGINT");
        (status, self.drain_stderr())
    }

    /// Wait for a serve child that exits by itself — a startup failure
    /// (open, bind) never binds a port — and drain its stderr for
    /// assertions. The same kill-and-panic deadline: a serve that never
    /// exits must not hang the suite.
    pub fn wait_and_drain_stderr(&mut self) -> (std::process::ExitStatus, String) {
        let status = wait_for_child_exit(&mut self.child, "did not exit");
        (status, self.drain_stderr())
    }

    /// Kill the child if it is somehow still up (a failing assert above
    /// must not leak a server), and reap it. The `HOME` tempdir drops with
    /// the consumed guard, so nothing is leaked per spawned server.
    pub fn stop(mut self) {
        #[cfg(unix)]
        {
            let _ = self.sigint_and_wait("did not stop");
        }
        // Windows has no SIGINT for a console process we did not spawn
        // into a process group; stop() is cleanup for tests that assert
        // nothing about the exit path, so hard-kill and reap instead of
        // polling to a panic.
        #[cfg(not(unix))]
        {
            reap_child(&mut self.child);
        }
    }
}

/// A spawned `relate serve --mcp stdio` client driving newline-delimited
/// JSON-RPC over stdin/stdout with stderr discarded (`Stdio::null()`).
/// [`Self::spawn`] completes the `initialize` / `notifications/initialized`
/// handshake; [`Drop`] closes stdin and reaps the child if still alive.
#[cfg(unix)]
pub struct McpStdio {
    child: Child,
    stdin: Option<std::process::ChildStdin>,
    stdout: std::io::BufReader<std::process::ChildStdout>,
    next_id: u64,
    _home: TempDir,
}

#[cfg(unix)]
impl McpStdio {
    /// Spawn `relate serve [--database db] --mcp stdio [extra...]` in a fresh
    /// tempdir `HOME` with `RELATE_AUTH` scrubbed, complete the MCP initialize
    /// handshake, and return the ready client.
    pub fn spawn(db: Option<&str>, extra: &[&str]) -> Self {
        let mut cmd = serve_args(db, &["--mcp", "stdio"]);
        cmd.args(extra);
        apply_auth(&mut cmd, None);
        let mut spawned =
            spawn_child_with_home(&mut cmd, Stdio::piped(), Stdio::piped(), Stdio::null());
        let stdin = spawned.child.stdin.take().expect("stdin pipe");
        let stdout = std::io::BufReader::new(spawned.child.stdout.take().expect("stdout pipe"));
        let mut client = Self {
            child: spawned.child,
            stdin: Some(stdin),
            stdout,
            next_id: 1,
            _home: spawned._home,
        };
        let init = client.request(
            "initialize",
            serde_json::json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "e2e", "version": "0" }
            }),
        );
        assert_eq!(
            init["result"]["serverInfo"]["name"], "relate-mcp",
            "initialize reply: {init}"
        );
        client.notify("notifications/initialized");
        client
    }

    fn write_line(&mut self, line: &str) {
        use std::io::Write;
        let stdin = self.stdin.as_mut().expect("stdin still open");
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
    }

    fn notify(&mut self, method: &str) {
        let msg = serde_json::json!({ "jsonrpc": "2.0", "method": method }).to_string();
        self.write_line(&msg);
    }

    fn request(&mut self, method: &str, params: serde_json::Value) -> serde_json::Value {
        use std::io::BufRead;
        let id = self.next_id;
        self.next_id += 1;
        let msg = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        })
        .to_string();
        self.write_line(&msg);
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("one response line");
        assert!(!line.is_empty(), "serve closed stdout");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("response {line:?}: {e}"))
    }

    fn decode_tool_text(response: &serde_json::Value) -> serde_json::Value {
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("missing tool text in response: {response}"));
        serde_json::from_str(text)
            .unwrap_or_else(|e| panic!("invalid tool envelope in {response}: {e}"))
    }

    /// Send `tools/list` and return the advertised tool names in order.
    pub fn list_tools(&mut self) -> Vec<String> {
        let list = self.request("tools/list", serde_json::json!({}));
        list["result"]["tools"]
            .as_array()
            .unwrap_or_else(|| panic!("tools/list missing array: {list}"))
            .iter()
            .map(|tool| {
                tool["name"]
                    .as_str()
                    .unwrap_or_else(|| panic!("tool missing name in {list}"))
                    .to_string()
            })
            .collect()
    }

    /// Call `read_cypher` with `statement` and return the decoded JSON envelope.
    pub fn read_cypher(&mut self, statement: &str) -> serde_json::Value {
        let read = self.request(
            "tools/call",
            serde_json::json!({
                "name": "read_cypher",
                "arguments": { "statement": statement }
            }),
        );
        Self::decode_tool_text(&read)
    }

    /// Close stdin to trigger graceful EOF shutdown and wait up to the serve
    /// poll deadline, returning the child's exit status.
    pub fn close_and_wait(mut self) -> std::process::ExitStatus {
        drop(self.stdin.take());
        wait_for_child_exit(&mut self.child, "did not exit at stdin EOF")
    }
}

#[cfg(unix)]
impl Drop for McpStdio {
    fn drop(&mut self) {
        drop(self.stdin.take());
        reap_child(&mut self.child);
    }
}
