//! `relate serve` on a folder codec store (ADR-0834, ADR-0837), through the
//! test-only `lines` codec child and the `structured` codec over its
//! `docker-compose` example: the serve open resolves the folder codec
//! exactly as the query session does — named by `--snapshot-format`, by
//! the store's `relate.yaml`, or auto-detected from its sidecar — so the served store reads and
//! writes the folder's files through the one codec child it keeps for its
//! life. Concurrent writes from the HTTP and MCP surfaces pass the folder
//! commit gate one at a time, a write the codec cannot express is refused
//! to its client while the server keeps serving, and the shutdown
//! checkpoint writes back only the file that changed.

#![cfg(all(feature = "extensions", feature = "http", feature = "mcp"))]

use crate::support;
use support::codecs::installed_xdg;
use support::extensions::run_in_xdg;
use support::serve::graph_db;
use support::tempdir;

/// The served store's graceful shutdown checkpoints its files, and
/// that needs SIGINT, which a Windows console child does not get.
#[cfg(unix)]
mod shutdown {
    use std::path::Path;

    use relate_test_support::loopback::{exchange, post};
    use serde_json::{json, Value};

    use super::*;
    use support::codecs::{changed_lines, example, example_text, read, write};
    use support::serve::{
        auth_header, free_port, spawn_serve_with_env, wait_for_ports, ServeChild, AUTH,
    };

    struct Served {
        child: ServeChild,
        http: u16,
        mcp: u16,
    }

    fn serve(xdg: &str, db: &Path, extra: &[&str]) -> Served {
        let (http, mcp) = (free_port(), free_port());
        let child = spawn_serve_with_env(
            relate_test_support::uri(db),
            http,
            mcp,
            Some(AUTH),
            extra,
            &[("XDG_CONFIG_HOME", xdg)],
        );
        wait_for_ports(&[http, mcp]);
        Served { child, http, mcp }
    }

    /// One Query API statement: the status and the decoded body.
    fn query(port: u16, statement: &str) -> (u16, Value) {
        let body = json!({ "statement": statement }).to_string();
        let (status, text) = exchange(
            port,
            post("/db/neo4j/query/v2", &body, Some(&auth_header())).as_bytes(),
        );
        (status, support::json_of(&text))
    }

    fn values(port: u16, statement: &str) -> Value {
        let (status, body) = query(port, statement);
        assert_eq!(status, 200, "{statement}: {body}");
        body["data"]["values"].clone()
    }

    fn write_ok(port: u16, statement: &str) {
        let (status, body) = query(port, statement);
        assert_eq!(status, 200, "{statement}: {body}");
    }

    /// One MCP `write_cypher` call; the tool result's error flag.
    fn mcp_write(port: u16, statement: &str) -> bool {
        let call = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": "write_cypher", "arguments": {"statement": statement}}
        })
        .to_string();
        let (status, text) = exchange(port, post("/", &call, Some(&auth_header())).as_bytes());
        assert_eq!(status, 200, "{text}");
        let json = support::json_of(&text);
        // A JSON-RPC error reply carries no tool result at all: the call failed
        // before any tool ran, which no caller of this helper expects — it is
        // named as that, never read as a tool's success or failure.
        assert!(
            json.get("error").is_none(),
            "a JSON-RPC error reply, not a tool result: {text}"
        );
        json["result"]["isError"]
            .as_bool()
            .unwrap_or_else(|| panic!("a tools/call result carrying isError: {text}"))
    }

    fn stop(served: Served) {
        let Served { mut child, .. } = served;
        let (status, stderr) = child.sigint_and_drain_stderr();
        assert!(status.success(), "serve must exit cleanly: {stderr}");
    }

    /// A line created at `order` in `a.txt`.
    fn add_line(order: u32) -> String {
        format!(
            "MATCH (f:File {{path: 'a.txt'}}) \
             CREATE (f)-[:HAS_LINE {{order: {order}}}]->(:Line {{text: 'line {order}'}})"
        )
    }

    #[test]
    fn serve_opens_a_folder_store_by_format_and_by_its_sidecar() {
        let xdg = installed_xdg();
        let dir = tempdir();
        let db = dir.path();
        write(db, "a.txt", "alpha\nbeta\n");
        // Bytes the codec would not render: an untouched file stays as found.
        let untouched = "one\n\n\ntwo";
        write(db, "b.txt", untouched);

        let served = serve(xdg, db, &["--snapshot-format", "lines"]);
        assert_eq!(
            values(
                served.http,
                "MATCH (:File {path: 'a.txt'})-[r:HAS_LINE]->(l:Line) \
                 RETURN r.order, l.text ORDER BY r.order"
            ),
            json!([[1, "alpha"], [2, "beta"]])
        );
        write_ok(
            served.http,
            "MATCH (l:Line {text: 'beta'}) SET l.text = 'BETA'",
        );

        // A write the codec cannot express is refused to its client, nothing
        // lands, and the server keeps serving reads and writes.
        let (status, body) = query(
            served.http,
            "MATCH (l:Line {text: 'BETA'}) SET l.owner = 'ops'",
        );
        assert_ne!(status, 200, "{body}");
        let message = body["errors"][0]["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("folder codec 'lines': unsupported")
                && message.contains("a :Line carries only 'text', not 'owner'"),
            "{body}"
        );
        assert_eq!(
            values(
                served.http,
                "MATCH (l:Line {text: 'BETA'}) RETURN l.owner, l.text"
            ),
            json!([[null, "BETA"]])
        );

        // Concurrent writers on two surfaces, each through the commit gate.
        std::thread::scope(|scope| {
            for order in 3..=6 {
                let http = served.http;
                scope.spawn(move || write_ok(http, &add_line(order)));
            }
            let mcp = served.mcp;
            scope.spawn(move || assert!(!mcp_write(mcp, &add_line(7))));
        });
        assert_eq!(
            values(
                served.http,
                "MATCH (:File {path: 'a.txt'})-[:HAS_LINE]->(l:Line) RETURN count(l)"
            ),
            json!([[7]])
        );
        stop(served);

        let written = "alpha\nBETA\nline 3\nline 4\nline 5\nline 6\nline 7\n";
        assert_eq!(read(db, "a.txt"), written);
        assert_eq!(
            read(db, "b.txt"),
            untouched,
            "an unchanged file is never rewritten"
        );

        // Reopened with no flag, the sidecar's recorded codec serves it.
        let served = serve(xdg, db, &[]);
        assert_eq!(
            values(
                served.http,
                "MATCH (:File {path: 'a.txt'})-[:HAS_LINE]->(l:Line) RETURN count(l)"
            ),
            json!([[7]])
        );
        write_ok(
            served.http,
            "MATCH (l:Line {text: 'alpha'}) SET l.text = 'ALPHA'",
        );
        stop(served);
        assert_eq!(read(db, "a.txt"), written.replace("alpha", "ALPHA"));
        assert_eq!(read(db, "b.txt"), untouched);
    }

    /// The same served path over the `structured` codec's `docker-compose`
    /// example, its codec named by the folder's `relate.yaml`: concurrent port rows land as new YAML list items, a write the
    /// mapping cannot express is refused, and every edit stays minimal.
    #[test]
    fn serve_writes_a_structured_example_folder_minimally() {
        let xdg = installed_xdg();
        let dir = example("docker-compose");
        let db = dir.path();
        let committed = example_text("docker-compose", "docker-compose.yml");

        let served = serve(xdg, db, &[]);
        assert_eq!(
            values(
                served.http,
                "MATCH (s:Service) RETURN s.name, s.image ORDER BY s.name"
            ),
            json!([
                ["api", "ghcr.io/acme/api:1.4.0"],
                ["db", "postgres:16"],
                ["web", "nginx:1.27"]
            ])
        );
        write_ok(
            served.http,
            "MATCH (s:Service {name: 'web'}) SET s.image = 'nginx:1.28'",
        );

        let (status, body) = query(
            served.http,
            "MATCH (s:Service {name: 'web'}) SET s.owner = 'ops'",
        );
        assert_ne!(status, 200, "{body}");
        let message = body["errors"][0]["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("folder codec 'structured': unsupported")
                && message.contains("property 'owner' is not mapped"),
            "{body}"
        );

        let port = |n: u32| {
            format!(
                "MATCH (s:Service {{name: 'db'}}) \
                 CREATE (s)-[:EXPOSES]->(:Port {{mapping: '{n}:{n}'}})"
            )
        };
        std::thread::scope(|scope| {
            for n in 6001..=6004 {
                let http = served.http;
                scope.spawn(move || write_ok(http, &port(n)));
            }
            let mcp = served.mcp;
            scope.spawn(move || assert!(!mcp_write(mcp, &port(6005))));
        });
        assert_eq!(
            values(
                served.http,
                "MATCH (:Service {name: 'db'})-[:EXPOSES]->(p:Port) RETURN count(p)"
            ),
            json!([[6]])
        );
        stop(served);

        let compose = read(db, "docker-compose.yml");
        let (added, kept): (Vec<&str>, Vec<&str>) = compose
            .lines()
            .partition(|line| line.starts_with("      - 600"));
        assert_eq!(
            kept.iter()
                .map(|line| format!("{line}\n"))
                .collect::<String>(),
            committed.replace("\"nginx:1.27\"", "\"nginx:1.28\""),
            "{compose}"
        );
        let mut ports: Vec<&str> = added
            .iter()
            .map(|line| line.trim_start_matches("      - "))
            .collect();
        ports.sort_unstable();
        assert_eq!(
            ports,
            [
                "6001:6001",
                "6002:6002",
                "6003:6003",
                "6004:6004",
                "6005:6005"
            ]
        );
        assert!(
            compose.contains("      - \"5432:5432\"\n      - 600"),
            "{compose}"
        );

        let served = serve(xdg, db, &[]);
        write_ok(
            served.http,
            "MATCH (s:Service {name: 'db'}) SET s.image = 'postgres:17'",
        );
        stop(served);
        assert_eq!(
            changed_lines(&compose, &read(db, "docker-compose.yml")),
            (
                vec!["    image: postgres:16"],
                vec!["    image: postgres:17"]
            )
        );
    }
}

#[test]
fn serve_refuses_an_uninstalled_codec_format_and_a_codec_format_beside_load() {
    let xdg = installed_xdg();
    let dir = tempdir();
    let db = graph_db(&dir);
    for (extra, needle) in [
        (
            &["--snapshot-format", "toml"][..],
            "unknown snapshot format 'toml'",
        ),
        (
            &["--snapshot-format", "lines", "--load", "src.rl"][..],
            "--load cannot create a folder store",
        ),
    ] {
        let mut args = vec!["serve", "--database", db.as_str(), "--http", "0"];
        args.extend_from_slice(extra);
        let (status, _, stderr) = run_in_xdg(&args, xdg);
        assert_eq!(status.code(), Some(2), "{extra:?}: {stderr}");
        assert!(stderr.contains(needle), "{extra:?}: {stderr}");
    }
}

/// The open plan's order on the served path: the `--database` target's
/// refusal comes first — a remote target is the exit-2 usage refusal
/// whatever `--snapshot-format` names, before any registry read — and the
/// codec resolves only after the admission limits and the binds, so a
/// taken port refuses (exit 1) before an unknown format is even looked up
/// and before any codec child could start.
#[test]
fn serve_refuses_a_remote_target_first_and_resolves_the_codec_after_the_binds() {
    let xdg = installed_xdg();
    let args = [
        "serve",
        "--database",
        "https://example.test/s.rl",
        "--http",
        "0",
        "--snapshot-format",
        "lines",
    ];
    let (status, _, stderr) = run_in_xdg(&args, xdg);
    assert_eq!(status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("a remote store is a --load source"),
        "{stderr}"
    );

    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    let dir = tempdir();
    let db = graph_db(&dir);
    let args = [
        "serve",
        "--database",
        db.as_str(),
        "--http",
        &port,
        "--snapshot-format",
        "toml",
    ];
    let (status, _, stderr) = run_in_xdg(&args, xdg);
    assert_eq!(status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("cannot bind"), "{stderr}");
    assert!(!stderr.contains("unknown snapshot format"), "{stderr}");
}
