//! Memory-after-load probe (REL8-2067): N concurrent HTTP clients hammer a
//! served store with a mixed read/write load, then stop; the server's memory
//! is sampled at baseline (store loaded, idle), at the load peak, and after
//! an idle window.
//!
//! Why not a `testing/relate-datasets` memory case: those cases spawn the
//! *host* binary through `ServeChild`, so they run the host allocator. The
//! container ships static musl binaries (musl malloc), and only a probe aimed
//! at the built image measures that.
//!
//! The probe therefore targets an already running `relate serve`
//! (`--auth none`) over HTTP. It is `#[ignore]`d: it needs a server and
//! minutes of wall clock.
//!
//! ```text
//! docker run -d --name relate-load -m 2g -p 7474:7474 relate-bolt:<tag> \
//!     --host 0.0.0.0 --database /data/graph --bolt 7687 --auth none
//! RELATE_LOAD_HTTP=http://127.0.0.1:7474 RELATE_LOAD_CONTAINER=relate-load \
//!     cargo test -p relate-http --test memory_after_load -- --ignored --nocapture
//! ```
//!
//! | Env var | Default | Meaning |
//! | --- | --- | --- |
//! | `RELATE_LOAD_HTTP` | required | server base URL, no trailing slash |
//! | `RELATE_LOAD_CONTAINER` | required | docker container whose memory is sampled |
//! | `RELATE_LOAD_CLIENTS` | 8 | concurrent client threads |
//! | `RELATE_LOAD_SECS` | 120 | load duration |
//! | `RELATE_LOAD_IDLE_SECS` | 60 | idle window before the final sample |
//! | `RELATE_LOAD_NODES` | 120000 | synthetic title nodes |
//! | `RELATE_LOAD_RELS` | 400000 | synthetic relationships |
//! | `RELATE_LOAD_ROWS` | 50000 | row cap of the large-result statement (400000 = every relationship) |
//! | `RELATE_LOAD_MAX_ERROR_RATIO` | 0.1 | fail if more than this share of statements failed (the load measured nothing) |
//! | `RELATE_LOAD_MAX_IDLE_RATIO` | 0.5 | fail if idle-after / peak exceeds it (a healthy server measures about 0.33) |
//! | `RELATE_LOAD_SKIP_SEED` | false | `true` reuses the seeded store of a previous run |

#![forbid(unsafe_code)]

use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

/// The one env reader: unset is `None`, an unparsable value panics naming it.
fn env<T: std::str::FromStr>(name: &str) -> Option<T> {
    let v = std::env::var(name).ok()?;
    Some(
        v.parse()
            .unwrap_or_else(|_| panic!("{name} has an unparsable value {v:?}")),
    )
}

fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    env(name).unwrap_or(default)
}

/// Longest a single statement may take; a slower one counts as a failure.
const STATEMENT_TIMEOUT: Duration = Duration::from_secs(600);

/// The one client config: a 4xx/5xx is an `Err` (counted as a failure, never
/// a success) and a statement is bounded by [`STATEMENT_TIMEOUT`].
fn http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(true)
        .timeout_global(Some(STATEMENT_TIMEOUT))
        .build()
        .into()
}

/// Run one statement; any non-2xx status or transport failure is the `Err`.
fn run(agent: &ureq::Agent, base: &str, statement: &str) -> Result<(), String> {
    let body = serde_json::json!({ "statement": statement }).to_string();
    let mut response = agent
        .post(&format!("{base}/db/neo4j/query/v2"))
        .header("Content-Type", "application/json")
        .send(body.as_str())
        .map_err(|e| e.to_string())?;
    // Drain the body: the server streams it, and the load is the transfer.
    response
        .body_mut()
        .read_to_string()
        .map(drop)
        .map_err(|e| e.to_string())
}

/// The container's memory in bytes, from `docker stats` ("123.4MiB / 2GiB").
fn container_bytes(container: &str) -> u64 {
    let out = Command::new("docker")
        .args([
            "stats",
            "--no-stream",
            "--format",
            "{{.MemUsage}}",
            container,
        ])
        .output()
        .expect("docker stats runs");
    assert!(out.status.success(), "docker stats failed: {out:?}");
    let text = String::from_utf8(out.stdout).expect("utf8");
    let (used, _limit) = text
        .split_once('/')
        .unwrap_or_else(|| panic!("docker stats MemUsage is `used / limit`, got {text:?}"));
    let used = used.trim();
    let split = used
        .find(|c: char| c.is_alphabetic())
        .unwrap_or_else(|| panic!("no unit in {used:?}"));
    let (num, unit) = used.split_at(split);
    let num: f64 = num.parse().unwrap_or_else(|_| panic!("number in {used:?}"));
    let scale = match unit {
        "B" => 1.0,
        "KiB" => 1024.0,
        "kB" => 1000.0,
        "MiB" => 1024.0 * 1024.0,
        "MB" => 1e6,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "GB" => 1e9,
        other => panic!("unknown memory unit {other:?}"),
    };
    (num * scale) as u64
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn seed(agent: &ureq::Agent, base: &str, nodes: u64, rels: u64) {
    run(
        agent,
        base,
        "CREATE INDEX title_id IF NOT EXISTS FOR (t:Title) ON (t.id)",
    )
    .expect("index");
    batched(agent, base, nodes, "seed nodes", |from, to| {
        format!("UNWIND range({from}, {to}) AS x CREATE (:Title {{id: x, name: 'title-' + toString(x), year: 1900 + x % 120}})")
    });
    batched(agent, base, rels, "seed rels", |from, to| {
        format!("UNWIND range({from}, {to}) AS x MATCH (a:Title {{id: x % {nodes}}}), (b:Title {{id: (x * 7 + 1) % {nodes}}}) CREATE (a)-[:LINKS {{w: x % 10}}]->(b)")
    });
}

/// Run `stmt(first, last)` over `0..total` in fixed batches (inclusive bounds).
fn batched(
    agent: &ureq::Agent,
    base: &str,
    total: u64,
    label: &str,
    stmt: impl Fn(u64, u64) -> String,
) {
    const BATCH: u64 = 10_000;
    let mut from = 0;
    while from < total {
        let to = (from + BATCH).min(total);
        run(agent, base, &stmt(from, to - 1)).unwrap_or_else(|e| panic!("{label}: {e}"));
        from = to;
    }
}

/// Statement shapes [`one_statement`] rotates through.
const SHAPES: u64 = 6;

/// One client iteration's statement: point read, 2-hop expand, grouped
/// aggregate, large result (`rows` rows), write, prefix scan.
fn one_statement(i: u64, client: u64, store: &Store, rows: u64) -> String {
    let id = (i.wrapping_mul(2654435761).wrapping_add(client * 97)) % store.nodes;
    match i % SHAPES {
        0 => format!("MATCH (t:Title {{id: {id}}})-[:LINKS]->(o) RETURN o.id, o.name"),
        1 => format!(
            "MATCH (t:Title {{id: {id}}})-[:LINKS]->()-[:LINKS]->(o) RETURN count(DISTINCT o)"
        ),
        2 => "MATCH (t:Title) RETURN t.year, count(*) AS n ORDER BY n DESC".to_string(),
        3 => format!("MATCH (a:Title)-[r:LINKS]->(b:Title) RETURN a.id, b.id, r.w LIMIT {rows}"),
        4 => format!("MATCH (t:Title {{id: {id}}}) SET t.touched = {i}"),
        _ => format!(
            "MATCH (t:Title) WHERE t.name STARTS WITH 'title-{}' RETURN t.id LIMIT 1000",
            id % 100
        ),
    }
}

/// The store's cardinalities, so a node count and a row cap cannot be swapped.
struct Store {
    nodes: u64,
    rels: u64,
}

/// What the client threads share: the stop flag and the running tallies.
struct Load {
    stop: AtomicBool,
    ok: AtomicU64,
    failed: AtomicU64,
    first_error: OnceLock<String>,
}

impl Load {
    fn record(&self, outcome: Result<(), String>) {
        match outcome {
            Ok(()) => self.ok.fetch_add(1, Ordering::Relaxed),
            Err(e) => {
                // Write-once: the first failure is the diagnostic.
                let _ = self.first_error.set(e);
                self.failed.fetch_add(1, Ordering::Relaxed)
            }
        };
    }

    fn counts(&self) -> Counts {
        Counts {
            ok: self.ok.load(Ordering::Relaxed),
            failed: self.failed.load(Ordering::Relaxed),
        }
    }
}

struct Counts {
    ok: u64,
    failed: u64,
}

/// Stops the workers when dropped, so a panic in the sampling loop (a failed
/// `docker stats`) cannot leave them running and the thread scope hanging.
struct StopOnDrop<'a>(&'a Load);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Relaxed);
    }
}

fn load_worker(load: &Load, base: &str, client: u64, store: &Store, rows: u64) {
    let agent = http_agent();
    let mut i = client;
    while !load.stop.load(Ordering::Relaxed) {
        load.record(run(&agent, base, &one_statement(i, client, store, rows)));
        i += 1;
    }
}

/// The four memory samples of one probe, in bytes.
struct Samples {
    baseline: u64,
    peak: u64,
    end_of_load: u64,
    after: u64,
}

#[test]
#[ignore = "needs a running `relate serve --auth none` and a docker container; see the module docs"]
fn memory_is_released_after_concurrent_load() {
    let base = env::<String>("RELATE_LOAD_HTTP").expect("RELATE_LOAD_HTTP is required");
    let container =
        env::<String>("RELATE_LOAD_CONTAINER").expect("RELATE_LOAD_CONTAINER is required");
    let clients = env_or("RELATE_LOAD_CLIENTS", 8);
    let duration = Duration::from_secs(env_or("RELATE_LOAD_SECS", 120));
    let idle = Duration::from_secs(env_or("RELATE_LOAD_IDLE_SECS", 60));
    let store = Store {
        nodes: env_or("RELATE_LOAD_NODES", 120_000),
        rels: env_or("RELATE_LOAD_RELS", 400_000),
    };
    let rows = env_or("RELATE_LOAD_ROWS", 50_000);
    let max_error_ratio: f64 = env_or("RELATE_LOAD_MAX_ERROR_RATIO", 0.1);
    let max_idle_ratio: f64 = env_or("RELATE_LOAD_MAX_IDLE_RATIO", 0.5);

    if !env_or("RELATE_LOAD_SKIP_SEED", false) {
        let started = Instant::now();
        seed(&http_agent(), &base, store.nodes, store.rels);
        eprintln!(
            "seeded {} nodes / {} rels in {:?}",
            store.nodes,
            store.rels,
            started.elapsed()
        );
    }
    thread::sleep(Duration::from_secs(5));

    let load = Load {
        stop: AtomicBool::new(false),
        ok: AtomicU64::new(0),
        failed: AtomicU64::new(0),
        first_error: OnceLock::new(),
    };
    let samples = thread::scope(|scope| {
        let _stop = StopOnDrop(&load);
        let baseline = container_bytes(&container);
        for client in 0..clients {
            let (load, base, store) = (&load, &base, &store);
            scope.spawn(move || load_worker(load, base, client, store, rows));
        }
        let started = Instant::now();
        let mut peak = baseline;
        while started.elapsed() < duration {
            thread::sleep(Duration::from_secs(5));
            let now = container_bytes(&container);
            peak = peak.max(now);
            let Counts { ok, failed } = load.counts();
            eprintln!(
                "t={:>4}s  {:>8.1} MiB  ok={ok} err={failed}",
                started.elapsed().as_secs(),
                mib(now)
            );
        }
        (baseline, peak)
    });
    // The scope has joined every worker: the load has stopped.
    let (baseline, peak) = samples;
    let end_of_load = container_bytes(&container);
    thread::sleep(idle);
    let samples = Samples {
        baseline,
        peak: peak.max(end_of_load),
        end_of_load,
        after: container_bytes(&container),
    };

    let Counts { ok, failed } = load.counts();
    eprintln!(
        "baseline {:.1} MiB | peak {:.1} MiB | end-of-load {:.1} MiB | idle-after {:.1} MiB | ok {ok} err {failed}",
        mib(samples.baseline),
        mib(samples.peak),
        mib(samples.end_of_load),
        mib(samples.after)
    );
    let first_error = load.first_error.get();
    assert!(
        ok > 0,
        "no statement succeeded: the load measured nothing; first error: {first_error:?}"
    );
    assert!(
        failed as f64 <= (ok + failed) as f64 * max_error_ratio,
        "{failed} of {} statements failed, above the {max_error_ratio} ratio; first error: {first_error:?}",
        ok + failed
    );
    assert!(
        samples.after as f64 <= samples.peak as f64 * max_idle_ratio,
        "memory was not released after the load: idle-after {:.1} MiB exceeds {max_idle_ratio} x peak {:.1} MiB \
         (baseline {:.1} MiB, end-of-load {:.1} MiB). The server retains memory the load no longer needs: \
         rerun once to rule out a noisy host, then compare the baseline and idle-after samples against a \
         previous release's image and file the three samples if the retention reproduces",
        mib(samples.after),
        mib(samples.peak),
        mib(samples.baseline),
        mib(samples.end_of_load)
    );
}
