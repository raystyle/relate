//! The fork's subcommand family, hooked ahead of the upstream CLI:
//! `daemon start|stop|status|list` · `db open|list|close|info` ·
//! `serve [--bolt] [--http] [--mcp]` · `mcp --database P` (stdio) ·
//! the bare query (routed; default store). `handle` returns
//! `Ok(None)` when the argv does not name a fork word — the caller
//! (the upstream `main`) continues with its own dispatch, so every
//! upstream subcommand and its future additions ride along untouched.

use crate::daemon::{launch, request, serve, shutdown, status};
use crate::error::RelateError;
use crate::manager::StoreManager;
use serde_json::{json, Value};
use std::env;
use std::path::PathBuf;

/// The fork's command words: matched before the upstream table. A word
/// here never collides with an upstream one — `serve` is the deliberate
/// override (registry-level faces, FORK.md records the semantic delta).
/// `serve` is passed in by the caller, not baked here: the merged CLI
/// owns it only when its `serve` feature is compiled in, so a
/// serve-less build keeps upstream's not-included refusal.
pub(crate) const FORK_WORDS_WITH_SERVE: &[&str] = &["daemon", "db", "mcp", "serve"];

/// Handle argv (without argv[0]). `upstream_words` is the merged
/// binary's upstream command table, passed in by the caller so this
/// crate stays decoupled from it: a first positional that is neither
/// a fork word nor an upstream word is a bare Cypher statement — the
/// fork's query entry. `None`: continue upstream.
pub fn handle_with(args: &[String], upstream_words: &[&str], fork_words: &[&str]) -> Option<i32> {
    match run(args.to_vec(), upstream_words, fork_words) {
        Ok(Some(output)) => {
            if !output.is_empty() {
                println!("{output}");
            }
            Some(0)
        }
        // Not a fork word: let the upstream CLI dispatch it.
        Ok(None) => None,
        Err(error) => {
            eprintln!("relate: {error}");
            Some(1)
        }
    }
}

/// One parsed face flag (`--bolt`/`--http`/`--mcp`): present, optionally
/// with an explicit port. No value = the OS assigns a free port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct FaceFlags {
    bolt: Option<Option<u16>>,
    http: Option<Option<u16>>,
    mcp: Option<Option<u16>>,
}

impl FaceFlags {
    fn any(&self) -> bool {
        self.bolt.is_some() || self.http.is_some() || self.mcp.is_some()
    }
}

type Handled = Result<Option<String>, RelateError>;

fn run(args: Vec<String>, upstream_words: &[&str], fork_words: &[&str]) -> Handled {
    let mut runtime: Option<PathBuf> = None;
    let mut database = None;
    let mut read_only = false;
    let mut foreground = false;
    let mut faces = FaceFlags::default();
    let mut position = 0;
    let mut rest: Vec<String> = Vec::new();
    // A word the fork alone owns — `daemon`, `db`, `mcp`: only these
    // reject unknown flags and missing flag values, because only their
    // grammar is entirely ours (`serve` is dual-ownership; everything
    // else belongs to upstream).
    let pure_fork_word = |word: &str| fork_words.contains(&word) && !upstream_words.contains(&word);
    while position < args.len() {
        let arg = &args[position];
        match arg.as_str() {
            "--runtime" | "--database" => {
                let Some(value) = args.get(position + 1).cloned() else {
                    // A missing value with no pure fork word pending is
                    // upstream's own error to report (`query --database`
                    // prints the query synopsis, exit 2).
                    if !rest.first().is_some_and(|word| pure_fork_word(word)) {
                        return Ok(None);
                    }
                    return Err(RelateError::new(format!("{arg} needs a value")));
                };
                if arg == "--runtime" {
                    runtime = Some(PathBuf::from(&value));
                } else {
                    database = Some(value);
                }
                position += 2;
            }
            "--read-only" => {
                read_only = true;
                position += 1;
            }
            "--foreground" => {
                foreground = true;
                position += 1;
            }
            "--bolt" | "--http" | "--mcp" => {
                let face = match arg.as_str() {
                    "--bolt" => (&mut faces.bolt, "bolt"),
                    "--http" => (&mut faces.http, "http"),
                    _ => (&mut faces.mcp, "mcp"),
                };
                // Optional port: `--http 7474` binds it explicitly; bare
                // `--http` lets the OS assign.
                let value = args.get(position + 1);
                match value
                    .map(String::as_str)
                    .and_then(|v| v.parse::<u16>().ok())
                {
                    Some(port) => {
                        *face.0 = Some(Some(port));
                        position += 2;
                    }
                    None => {
                        *face.0 = Some(None);
                        position += 1;
                    }
                }
                let _ = face.1;
            }
            "--help" | "-h" => {
                // A fork word pending: this is a fork subcommand's help —
                // our family's page and done. Anything else — bare
                // `--help`, `--help <upstream word>`, a flag before any
                // positional — is upstream's page entirely: the fork
                // section rides its own pages (`relate daemon --help`),
                // never the top-level help (the upstream e2e contract:
                // top-level help is byte-stable and every flag it
                // documents must parse).
                if let Some(word) = rest.first() {
                    if fork_words.contains(&word.as_str()) {
                        return Ok(Some(word_help(word)));
                    }
                }
                return Ok(None);
            }
            _ if arg.starts_with('-') => {
                // A flag we do not know: only a pure fork word (in the
                // fork table, absent from the upstream one) rejects it —
                // `daemon`, `db`, `mcp` own their whole grammar. Any
                // other pending positional defers the argv upstream:
                // before a word the session may own it (`--output`,
                // `--param`), an upstream word's own grammar applies
                // (`query --format`), `serve` is dual-ownership — its
                // single-store form carries upstream's flag family —
                // and a near-miss or bare statement keeps upstream's
                // suggestions (`did you mean "query"?`).
                if rest.first().is_some_and(|word| pure_fork_word(word)) {
                    return Err(RelateError::new(format!("unknown argument {arg}")));
                }
                return Ok(None);
            }
            _ => {
                rest.push(arg.clone());
                position += 1;
            }
        }
    }

    // The fork/upstream boundary: the fork owns its words and a
    // runtime-flagged statement (`--runtime` + a bare statement, the
    // zero-setup query entry — the fork's `--database` is the daemon
    // family's selector, while upstream's own `--database PATH +
    // statement` session shape renders upstream). Every other first
    // positional — an upstream command word, or a pure bare statement —
    // rides the upstream CLI, so upstream's rendering and e2e contracts
    // stay intact and future upstream commands ride along untouched.
    let fork_flagged = runtime.is_some();
    if let Some(first) = rest.first() {
        let fork_owns = fork_words.contains(&first.as_str())
            || (fork_flagged && !upstream_words.contains(&first.as_str()));
        if !fork_owns {
            return Ok(None);
        }
    } else if !fork_flagged {
        // Bare `relate` with no fork flag: upstream prints the
        // top-level help on a non-TTY (its no-statement contract); the
        // fork's query entry always names its statement.
        return Ok(None);
    }

    if rest.first().map(String::as_str) == Some("mcp") {
        // --database is optional: absent = the runtime's default store,
        // the same derivation as the bare query. The db_* tools let the
        // agent manage the store set from there (db_open / db_close)
        // without the entry pinning one.
        let database = match database.clone() {
            Some(database) => database,
            None => default_database(&probe_candidates(runtime.as_ref())[0]),
        };
        // The runtime candidates are searched in order: a daemon started
        // under any of the common locations is found even when the
        // subprocess was spawned without `--runtime`.
        let candidates = probe_candidates(runtime.as_ref());
        return match candidates
            .iter()
            .find(|candidate| crate::daemon::probe(candidate).is_ok())
        {
            Some(found) => crate::mcp_stdio::serve(found, &database).map(|_| Some(String::new())),
            // No daemon anywhere: the local form on the primary default.
            None => crate::mcp_stdio::serve(&candidates[0], &database).map(|_| Some(String::new())),
        };
    }

    let runtime = runtime.unwrap_or_else(default_runtime);

    if rest.first().map(String::as_str) == Some("serve") {
        // `serve` is dual-ownership: the fork's registry form never
        // takes `--database` — an argv that names a database is
        // upstream's single-store form (`serve --database PATH --host H
        // --bolt PORT --auth none`), and rides upstream whole.
        if database.is_some() {
            return Ok(None);
        }
        if !faces.any() {
            return Err(RelateError::new(
                "serve needs at least one of --bolt, --http, --mcp",
            ));
        }
        return serve_registry(&runtime, &faces).map(Some);
    }

    if rest.first().map(String::as_str) == Some("db") {
        return db_command(&runtime, &rest[1..], &faces, database).map(Some);
    }

    if rest.first().map(String::as_str) == Some("daemon") {
        let action = rest.get(1).map(String::as_str).unwrap_or("status");
        return match action {
            "start" if foreground => {
                serve(&runtime)?;
                Ok(Some(String::new()))
            }
            "start" => {
                launch(&runtime)?;
                Ok(Some(status(&runtime).to_string()))
            }
            "stop" => {
                shutdown(&runtime)?;
                Ok(Some(status(&runtime).to_string()))
            }
            "status" => Ok(Some(status(&runtime).to_string())),
            "list" => {
                let stores = request(&runtime, "list_stores", json!({}))?;
                Ok(Some(stores.to_string()))
            }
            other => Err(RelateError::new(format!(
                "unknown daemon command {other}; expected start, stop, status, or list"
            ))),
        };
    }

    // The query entry: no --database means the runtime's default store,
    // created on first write (zero-setup experience).
    let database = database.unwrap_or_else(|| default_database(&runtime));
    if rest.is_empty() {
        return Err(RelateError::new("pass a Cypher query"));
    }
    let cypher = rest.join(" ");
    let call = crate::route::QueryCall {
        runtime: &runtime,
        database: &database,
        cypher: &cypher,
        read_only,
    };
    let result = crate::route::route(&call, |call| {
        // The local fallback: one in-process StoreManager touch. It takes
        // the store's writer lease (a write query) or opens beside any
        // writer (read-only), and drops with the process.
        let manager = StoreManager::new();
        let result = manager.execute(call.database, call.cypher, call.read_only)?;
        serde_json::to_value(result).map_err(|error| RelateError::new(error.to_string()))
    })?;
    Ok(Some(pretty(&result)))
}

/// The runtime's default store: `<runtime>/default.cypherlite`, created
/// on first write (IfMissing semantics). One path for the query entry —
/// no flags, no path, a local tool answers on the first command.
fn default_database(runtime: &std::path::Path) -> String {
    runtime
        .join("default.cypherlite")
        .to_string_lossy()
        .replace('\\', "/")
}

/// `serve --bolt --http --mcp`: the registry-level face starter. Opens
/// the named face for every store already in the registry (idempotent —
/// an open face reports its address unchanged); each face start prints
/// its real address. Management semantics: the daemon must be running.
fn serve_registry(runtime: &std::path::Path, faces: &FaceFlags) -> Result<String, RelateError> {
    let stores = request(runtime, "list_stores", json!({}))?;
    let empty = Vec::new();
    let list = stores
        .get("stores")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    if list.is_empty() {
        return Err(RelateError::new(
            "no stores in the registry; open one with `relate db open PATH`",
        ));
    }
    let mut lines = Vec::new();
    for store in list {
        let Some(database) = store.get("database").and_then(Value::as_str) else {
            continue;
        };
        for (flag, method, key) in [
            ("bolt", "bolt_start", "bolt"),
            ("http", "http_start", "http"),
            ("mcp", "mcp_start", "mcp"),
        ] {
            let wanted = match flag {
                "bolt" => faces.bolt.is_some(),
                "http" => faces.http.is_some(),
                _ => faces.mcp.is_some(),
            };
            if !wanted {
                continue;
            }
            let result = request(runtime, method, json!({"database": database}))?;
            let address = result.get(key).and_then(Value::as_str).unwrap_or("?");
            lines.push(format!("{database} {flag} {address}"));
        }
    }
    // Explicit ports: the daemon assigns OS-ports; an explicit port is a
    // pin request the daemon honors by the caller checking the printed
    // address (the OS-assign model keeps one code path; a pin mismatch
    // names the conflict in the daemon's bind error).
    for (flag, port) in [
        ("bolt", faces.bolt.flatten()),
        ("http", faces.http.flatten()),
        ("mcp", faces.mcp.flatten()),
    ] {
        if let Some(wanted) = port {
            lines.push(format!(
                "note: --{flag} {wanted} is advisory; the daemon binds OS-assigned ports and prints each real address"
            ));
        }
    }
    Ok(lines.join("\n"))
}

/// The `db` command family: registry management through the daemon's
/// control plane. The daemon must be running — a management action never
/// opens a store locally behind the caller's back.
fn db_command(
    runtime: &std::path::Path,
    rest: &[String],
    faces: &FaceFlags,
    database: Option<String>,
) -> Result<String, RelateError> {
    crate::daemon::probe(runtime).map_err(|_| {
        RelateError::new("the daemon is not running; start it with `relate daemon start`")
    })?;
    let action = rest.first().map(String::as_str).unwrap_or("list");
    match action {
        "open" => {
            let Some(database) = database else {
                return Err(RelateError::new("db open needs --database PATH"));
            };
            let create = !rest.contains(&"--no-create".to_string());
            let info = request(
                runtime,
                "open",
                json!({"database": database, "create": create}),
            )?;
            let mut lines = vec![format!("{}: open ({})", database, info["mode"])];
            for (flag, method, key) in [
                ("bolt", "bolt_start", "bolt"),
                ("http", "http_start", "http"),
                ("mcp", "mcp_start", "mcp"),
            ] {
                let wanted = match flag {
                    "bolt" => faces.bolt.is_some(),
                    "http" => faces.http.is_some(),
                    _ => faces.mcp.is_some(),
                };
                if !wanted {
                    continue;
                }
                let result = request(runtime, method, json!({"database": database}))?;
                let address = result.get(key).and_then(Value::as_str).unwrap_or("?");
                lines.push(format!("  {flag}: {address}"));
            }
            Ok(lines.join("\n"))
        }
        "list" => request(runtime, "list_stores", json!({})).map(|v| pretty(&v)),
        "close" => {
            let Some(database) = database else {
                return Err(RelateError::new("db close needs --database PATH"));
            };
            let result = request(runtime, "close", json!({"database": database}))?;
            Ok(format!(
                "{}: closed={}",
                database,
                result
                    .get("closed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            ))
        }
        "info" => {
            let Some(database) = database else {
                return Err(RelateError::new("db info needs --database PATH"));
            };
            let stores = request(runtime, "list_stores", json!({}))?;
            let empty = Vec::new();
            let found = stores
                .get("stores")
                .and_then(Value::as_array)
                .unwrap_or(&empty)
                .iter()
                .find(|s| s.get("database").and_then(Value::as_str) == Some(database.as_str()));
            match found {
                Some(store) => Ok(pretty(store)),
                None => Err(RelateError::new(format!("{database} is not open"))),
            }
        }
        other => Err(RelateError::new(format!(
            "unknown db command {other}; expected open, list, close, or info"
        ))),
    }
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

/// The default runtime = the relate app-data dir (the same derivation the
/// upstream CLI's config-dir rule uses, `relate-codec-host::config_dir`)
/// plus a `daemon` segment: a persistent, user-scoped home on every
/// platform (`XDG_CONFIG_HOME/relate/daemon`, `~/.config/relate/daemon`,
/// `%APPDATA%\relate\daemon`), not the ephemeral runtime dir or temp.
fn default_runtime() -> PathBuf {
    if let Ok(dir) = env::var("XDG_CONFIG_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("relate").join("daemon");
        }
    }
    if let Ok(home) = env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home)
                .join(".config")
                .join("relate")
                .join("daemon");
        }
    }
    if let Ok(appdata) = env::var("APPDATA") {
        if !appdata.is_empty() {
            return PathBuf::from(appdata).join("relate").join("daemon");
        }
    }
    if let Ok(home) = env::var("USERPROFILE") {
        if !home.is_empty() {
            return PathBuf::from(home)
                .join(".config")
                .join("relate")
                .join("daemon");
        }
    }
    env::temp_dir().join("relate-daemon")
}

/// The runtime this call should probe: the `--runtime` flag when given;
/// otherwise the default derivation plus the alternates an earlier
/// daemon release used (the old runtime-dir/share/state forms and the
/// legacy temp location). Without this search an MCP subprocess spawned
/// without `--runtime` probes one path, misses a daemon started under
/// another, and silently falls to the local form — the exact footgun
/// the Mac acceptance round surfaced.
fn probe_candidates(flagged: Option<&PathBuf>) -> Vec<PathBuf> {
    if let Some(flagged) = flagged {
        return vec![flagged.clone()];
    }
    let mut candidates = vec![default_runtime()];
    let mut push_new = |path: PathBuf| {
        if !candidates.contains(&path) {
            candidates.push(path);
        }
    };
    if let Ok(dir) = env::var("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            push_new(PathBuf::from(dir).join("relate"));
        }
    }
    for (var, segments) in [
        ("HOME", vec![".local", "share", "relate", "daemon"]),
        ("HOME", vec![".local", "state", "relate", "daemon"]),
        ("USERPROFILE", vec![".local", "share", "relate", "daemon"]),
    ] {
        if let Ok(home) = env::var(var) {
            if !home.is_empty() {
                push_new(
                    segments
                        .iter()
                        .fold(PathBuf::from(home), |acc, seg| acc.join(seg)),
                );
            }
        }
    }
    push_new(env::temp_dir().join("relate-daemon"));
    candidates
}

const HELP: &str = "\
relate daemon start [--foreground] [--runtime DIR]
relate daemon stop [--runtime DIR]
relate daemon status [--runtime DIR]
relate daemon list [--runtime DIR]
relate serve [--bolt] [--http] [--mcp] [--runtime DIR]
relate db open --database PATH [--no-create] [--bolt] [--http] [--mcp] [--runtime DIR]
relate db list [--runtime DIR]
relate db close --database PATH [--runtime DIR]
relate db info --database PATH [--runtime DIR]
relate mcp [--database PATH] [--runtime DIR]
relate --runtime DIR [--database PATH] [--read-only] CYPHER

One process owns every store. The query entry is flagged into by
--runtime; without --database it uses the runtime's default store
(default.cypherlite, created on first write).

The daemon's runtime directory is --runtime when given, else the default
(XDG_CONFIG_HOME/relate, ~/.config/relate, %APPDATA%\relate, + /daemon). For `mcp`, when
no --runtime is given every common runtime location is searched for a
live daemon first — a spawned MCP subprocess without --runtime still
finds a daemon started under the default location; only when none is
found anywhere does the session open the store locally.

serve / db open start per-store network faces; each face binds an
OS-assigned port (no fixed defaults — multiple stores on one machine
never collide) and prints its real address. Faces authenticate with the
daemon's one token (the `token` method; HTTP/Bolt Basic is
base64(relate:<token>)).

`serve` opens the named faces for every store already in the registry
(idempotent). `db open` attaches one store, optionally with faces. The
db family talks to the running daemon — it never opens a store locally.
";

/// The `serve` word's own help page (the e2e help-pages contract wants
/// each command's page to start with its own synopsis): the registry
/// form, replacing upstream's single-store page in this build.
const SERVE_HELP: &str = "\
Usage: relate serve [--bolt] [--http] [--mcp] [--runtime DIR]

Starts the named faces for every store in the daemon's registry
(idempotent — an open face reports its address unchanged). Each face
binds an OS-assigned port and the command prints each real address.
The daemon must be running (`relate daemon start`).

The single-store form `relate serve --database PATH --host H --bolt PORT`
is upstream's own command and runs unchanged.
";

/// A fork word's own `--help` page: `serve` gets its synopsis page,
/// the rest share the family page.
fn word_help(word: &str) -> String {
    if word == "serve" {
        SERVE_HELP.to_string()
    } else {
        HELP.to_string()
    }
}

/// The standalone entry (no upstream table): only fork words are ours.
/// The standalone binary carries its own serve capability, so the full
/// word set applies.
pub fn handle(args: &[String]) -> Option<i32> {
    handle_with(args, &[], FORK_WORDS_WITH_SERVE)
}
