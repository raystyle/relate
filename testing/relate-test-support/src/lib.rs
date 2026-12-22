//! Shared test-support helpers for the Relate workspace.
//!
//! Test tooling only: crates pull this in as a dev-dependency, and the
//! workspace's own test harnesses (the TCK, query-latency,
//! graph-examples) consume it as a regular dependency because they are
//! themselves test tooling. Nothing here ships in a released artifact.

/// The A/B property-store attach hook (ADR-0665): a caller-supplied
/// function that attaches an experimental property store to a freshly
/// opened, quiescent database — run once before anything connects to it.
/// `None` at a call site runs the default store. One definition for every
/// harness that injects a store (the graph-examples sandbox suite and its
/// A/B driver, the datasets loadtest runner), so the seam's signature
/// cannot drift between them.
#[cfg(feature = "attach")]
pub type AttachHook = fn(&relate::Database) -> Result<(), String>;

#[cfg(feature = "bolt")]
pub mod bolt;
pub mod cap_table;
pub mod counting_alloc;
#[cfg(feature = "crash_vfs")]
pub mod crash_vfs;
pub mod deep_plan;
#[cfg(feature = "durability")]
pub mod durability;
#[cfg(feature = "envelope")]
pub mod envelope;
/// The committed stores of the unbounded-`EXISTS` regression matrix
/// (REL8-2951) as one edge-list definition both seeded sides render —
/// the executor's `Graph` fixtures and the integration tests' Cypher
/// seeders.
pub mod exists_matrix;
#[cfg(feature = "fetch")]
pub mod fetch;
#[cfg(feature = "fold_shapes")]
pub mod fold_shapes;
pub mod fs_snapshot;
pub mod fused_seek;
pub mod git;
#[cfg(feature = "graph")]
pub mod graph;
pub mod hostile_names;
pub mod input_caps;
#[cfg(any(feature = "wire", feature = "loopback"))]
pub mod loopback;
pub mod markdown_vault;
#[cfg(feature = "nested_eval")]
pub mod nested_eval;
pub mod peak_pool;
pub mod plan_rung;
pub mod planning_cancel;
#[cfg(feature = "pokec")]
pub mod pokec;
pub mod preview;
pub mod profiler;
pub mod range_index;
#[cfg(feature = "read_log")]
pub mod read_log;
pub mod recording_engine;
pub mod rng;
#[cfg(feature = "safe_invariance")]
pub mod safe_invariance;
pub mod stacks;
#[cfg(feature = "store_names")]
pub mod store_names;
/// The merged-test-binary guard (`assert_every_file_is_declared`).
pub mod test_binaries;

/// Authored CE error texts more than one crate's tests pin, held once.
pub mod ce_text;
/// Deterministic synthetic vector corpora shared by the engine's vector
/// tests, the companion measurement sweep and the client integration tests.
pub mod corpus;
pub mod sampling;
pub mod temporal;
/// Shared [`Value`] fixtures: the one constructor per value kind the
/// engine's test suites repeat.
pub mod values;
#[cfg(feature = "vfs_walk")]
pub mod vfs_walk;

/// The stack size of the big-stack test worker: 64 MiB, mirroring the
/// per-query worker stack the engine provisions (ADR-0259). The ADR-0257
/// depth tests recurse ~500 levels of parsing/lowering/validation, which
/// overflows the default 2 MiB test-thread stack in debug builds.
pub const BIG_STACK_BYTES: usize = 64 * 1024 * 1024;

/// The wall-clock budget every budgeted test leg answers within: the
/// REL8-2951 legs answer in milliseconds on their committed stores, so
/// this holds the fixed path with headroom on loaded CI runners while a
/// regressed leg still fails in seconds, never a hang.
pub const LEG_BUDGET: std::time::Duration = std::time::Duration::from_secs(10);

/// The budgeted big-stack leg runner: `body` on a fresh worker with the
/// engine's per-query stack shape ([`BIG_STACK_BYTES`]), bounded by
/// `budget` on the caller's thread. The three named failures — the
/// leg's timeout (the non-terminating walk a regression declines to),
/// the leg's error, and a leg that panicked — live here once; every
/// test leg supplies only its body and its post-receive asserts.
///
/// # Panics
///
/// Panics through the three named failures above, on the calling
/// thread, naming `leg` in each message.
pub fn budgeted_leg<T: Send + 'static>(
    budget: std::time::Duration,
    leg: &str,
    body: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> T {
    let (done, answer) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .stack_size(BIG_STACK_BYTES)
        .spawn(move || {
            let _ = done.send(
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
                    Ok(Ok(facts)) => Ok(facts),
                    Ok(Err(error)) => Err(error),
                    Err(panic) => Err(format!("the leg panicked: {panic:?}")),
                },
            );
        })
        .expect("the leg worker spawns");
    match answer.recv_timeout(budget) {
        Ok(Ok(facts)) => facts,
        Ok(Err(error)) => panic!("REL8-2951 leg `{leg}` errored: {error}"),
        Err(_) => panic!(
            "REL8-2951 leg `{leg}` did not answer within {budget:?} — \
             the trail enumeration is back"
        ),
    }
}

/// The nearest-rank percentile index over `len` samples (an ascending
/// slice): `ceil(p * len) - 1`, clamped into range. The one definition of
/// the nearest-rank policy for the workspace's timing suites —
/// query-latency's percentile set and the graph-examples differential's
/// per-dataset stats both index through it, so the rank rule cannot drift
/// between suites.
///
/// # Panics
///
/// Panics if `len` is 0 — there is no rank over an empty sample set; the
/// callers guarantee non-empty (sorted sample vectors), and the assert
/// names the invariant instead of std's cryptic `min > max` clamp panic.
pub fn nearest_rank(len: usize, p: f64) -> usize {
    debug_assert!(len > 0, "nearest_rank needs at least one sample");
    (((p * len as f64).ceil() as usize).clamp(1, len)) - 1
}

/// Run `f` on a freshly spawned thread with a `stack_bytes` stack and return
/// its result.
///
/// Panics if the thread cannot be spawned; a panic inside `f` is observed
/// across the join and re-raised on the calling thread, so a failing test
/// body fails the test instead of being swallowed.
pub fn run_with_stack<T: Send + 'static>(
    stack_bytes: usize,
    f: impl FnOnce() -> T + Send + 'static,
) -> T {
    std::thread::Builder::new()
        .stack_size(stack_bytes)
        .spawn(f)
        .expect("failed to spawn test thread")
        .join()
        .expect("test thread panicked")
}

/// Run `f` on a thread with a [`BIG_STACK_BYTES`] stack and return its
/// result: the harness the parser/front-end/engine depth tests and the TCK
/// runner share for recursion deeper than the default 2 MiB test-thread
/// stack survives in debug builds.
pub fn run_with_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    run_with_stack(BIG_STACK_BYTES, f)
}

/// Write `bytes` to `path`, creating any missing parent directories first.
///
/// Fixture helper shared by tests that declare a filesystem tree by its file
/// paths; panics on any I/O error so a broken fixture fails the test at the
/// point of setup.
pub fn write_file(path: &std::path::Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
}

/// The engine URI for a filesystem path in tests; test tempdir paths are
/// valid UTF-8, so a non-UTF-8 path is a broken fixture and panics.
pub fn uri(path: &std::path::Path) -> &str {
    path.to_str().unwrap()
}

/// Lowercase hex of `bytes`, two digits per byte, no separators — the one
/// rendering the testing crates compare sha256 digests and byte-array wire
/// values with.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The store-relative path join: an empty prefix yields the bare name,
/// otherwise `/`-joined. The same policy as `relate-storage`'s
/// crate-internal `vfs::virt_join` — test-support cannot link a
/// `pub(crate)` item, so the policy's one spelling in this crate lives
/// here and every consumer of the join (the VFS walk, the filesystem tree
/// walks, and the storage integration fixtures' tree copier) consults it.
/// When storage exports `virt_join` publicly, this helper deletes in favor
/// of the engine's own.
pub fn virt_join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else if name.is_empty() {
        prefix.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

/// Every committed golden set under `testdata/stores/`, oldest first — one
/// per generating release, never regenerated in place. The one spelling of
/// the list: the engine, CLI and C ABI suites that open the sets consult it,
/// so a release that adds a set (see `testdata/stores/README.md`) edits one
/// place.
pub const GOLDEN_STORE_SETS: &[&str] = &["v0.8.0", "v0.16.0"];

/// Every golden set described by a `GOLDEN.toml`-style record, as `(set
/// directory, record path relative to `testdata/stores/`)`, oldest last. These
/// sets hold many stores each (no single `graph.cl`), so the `graph.cl`
/// suites that walk [`GOLDEN_STORE_SETS`] do not open them; the release-store
/// gate (`golden_release_stores`) does, and a release that adds a recorded
/// set edits this list.
pub const GOLDEN_RECORDED_SETS: &[(&str, &str)] = &[
    ("v1.7.0", "v1.7.0/GOLDEN.toml"),
    ("v1.7.0-json-markers", "v1.7.0-json-markers/GOLDEN.toml"),
    (
        "v1.5.0-checkpoint-only",
        "GOLDEN-v1.5.0-checkpoint-only.toml",
    ),
];

/// A committed fixture store: `subpath` below the versioned set `set` of
/// `testdata/stores/` (a [`GOLDEN_STORE_SETS`] member, or another committed
/// set directory such as `v1.5.0-checkpoint-only`). The one spelling of the
/// fixture root, resolved from this crate's own manifest directory, so the
/// engine, CLI and C ABI suites compose fixture paths through it instead of
/// each re-deriving `CARGO_MANIFEST_DIR/../../testdata/stores`. A fixture
/// is never opened in place: copy it first ([`copy_dir_all`] or
/// `std::fs::copy`).
pub fn golden_store(set: &str, subpath: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/stores")
        .join(set)
        .join(subpath)
}

/// Walk `root` recursively in sorted entry order, collecting `leaf(path,
/// rel)` for every regular file or symlink: `rel` is the `/`-joined path
/// relative to `root`. A missing `root` yields an empty vector, so a store
/// that was never created compares equal to another absent store. Panics on
/// any I/O error, non-UTF-8 entry name, or unsupported special entry.
pub fn walk_tree<T>(
    root: &std::path::Path,
    mut leaf: impl FnMut(&std::path::Path, &str) -> T,
) -> Vec<T> {
    let mut out = Vec::new();
    if root.exists() {
        fs_snapshot::visit_tree_entries(root, |path, rel, kind| match kind {
            fs_snapshot::TreeEntryKind::File | fs_snapshot::TreeEntryKind::Symlink => {
                out.push(leaf(path, rel))
            }
            fs_snapshot::TreeEntryKind::Dir => {}
        });
    }
    out
}

/// Total bytes of every file under `root`; a missing `root` is 0. A symlink
/// counts as its own entry (its link length), never its target, matching
/// `walk_tree`, which does not follow links: a link to a large file or back
/// into the tree neither inflates the sum nor loops.
pub fn tree_bytes(root: &std::path::Path) -> u64 {
    walk_tree(root, |file, _| {
        std::fs::symlink_metadata(file).unwrap().len()
    })
    .into_iter()
    .sum()
}

/// Copy the directory tree at `from` to `to` (created, with its parents):
/// every regular file byte for byte, subdirectories included, in the one
/// tree walk ([`fs_snapshot::visit_tree_entries`]) every tree reader here
/// shares — so a symlink, which a fixture store never holds, fails loudly
/// instead of being followed. The one fixture copier for suites that open
/// a committed store *copy*. Panics on any I/O error.
pub fn copy_dir_all(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    fs_snapshot::visit_tree_entries(from, |path, rel, kind| {
        let target = to.join(rel);
        match kind {
            fs_snapshot::TreeEntryKind::Dir => std::fs::create_dir_all(&target).unwrap(),
            fs_snapshot::TreeEntryKind::File => {
                std::fs::copy(path, &target).unwrap();
            }
            fs_snapshot::TreeEntryKind::Symlink => panic!(
                "copy_dir_all: a fixture tree holds no symlinks: {}",
                path.display()
            ),
        }
    });
}

/// Remove `path` with `remove`, reporting a failure on stderr under `what`'s
/// prefix instead of letting a drop-time cleanup fail silently: a removal that
/// fails says so rather than leaving the disk quietly fuller than the run
/// reports. The one residue policy the harnesses' drop-time cleanups share — a
/// download's uncommitted part file and a bench round's store copy.
pub fn remove_or_report(
    what: &str,
    path: &std::path::Path,
    remove: impl FnOnce() -> std::io::Result<()>,
) {
    if let Err(error) = remove() {
        eprintln!("{what}: removing {}: {error}", path.display());
    }
}

/// Runs `f` on drop: a test hook is cleared even when the test body panics,
/// so a failing test cannot leak its hook into the next test on the thread.
pub struct ClearOnDrop<F: FnMut()>(F);

impl<F: FnMut()> ClearOnDrop<F> {
    pub fn new(f: F) -> Self {
        Self(f)
    }
}

impl<F: FnMut()> Drop for ClearOnDrop<F> {
    fn drop(&mut self) {
        (self.0)()
    }
}

/// Restores an environment variable on drop: [`EnvRestore::new`] captures
/// the variable's current value (`var_os`), and every mutation the test
/// makes while the guard lives — panic path included, a failing assert
/// must not leak the mutation to later tests — is undone when it drops.
/// The one env guard for tests that read the process environment, which
/// parallel tests share.
pub struct EnvRestore {
    var: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl EnvRestore {
    /// Captures `var`'s current value for [`Drop`] to restore.
    pub fn new(var: &'static str) -> Self {
        Self {
            var,
            previous: std::env::var_os(var),
        }
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var(self.var, value),
            None => std::env::remove_var(self.var),
        }
    }
}

/// Raw HTTP WebSocket upgrade request bytes; `extra_headers` is inserted
/// before the terminating blank line. The one spelling of the request a
/// WebSocket-serving test drives by hand (relate-bolt's unit tests via
/// its testutil, its e2e roots via tests/common).
pub fn ws_upgrade_request(key: &str, extra_headers: &str) -> String {
    format!(
        "GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n{extra_headers}\r\n"
    )
}

/// A `RELATE_`-prefixed process knob: the prefix is the membership
/// rule, so every product knob named later is covered without a list to
/// keep in sync. Private to this module — the rule is an implementation
/// detail of [`harness_child_env`].
fn is_relate_knob(key: &std::ffi::OsStr) -> bool {
    key.as_encoded_bytes().starts_with(b"RELATE_")
}

/// The harness child env policy for every spawn of a product binary from
/// test tooling — the `relate` CLI the graph-examples pulls spawn and
/// the serve children the datasets loadtests spawn: scrub every ambient
/// `RELATE_*` knob by rule, so the child is configured only by its
/// argv and the explicit env a caller sets after this call, and opt the
/// child out of telemetry (ADR-0079 §6: a harness spawn is not product
/// usage, so a CI or loadtest run never emits events).
pub fn harness_child_env(cmd: &mut std::process::Command) {
    for (key, _) in std::env::vars_os() {
        if is_relate_knob(&key) {
            cmd.env_remove(&key);
        }
    }
    cmd.env("DO_NOT_TRACK", "1");
}

/// Path to the built `relate` binary, from `RELATE_BIN` — the
/// one knob every test harness that spawns the real binary uses, since
/// a `testing/` crate cannot reach `CARGO_BIN_EXE_relate` (only
/// `relate-cli`'s own tests see it). `None` when the variable is
/// unset or does not point at a file (the same file-ness contract the
/// CLI e2e harness's `binary_path` enforces for the same knob); the
/// caller decides fail-loud (the agent A/B harness) or
/// self-skip (graph-examples) with [`relate_bin_missing_message`].
pub fn relate_bin() -> Option<std::path::PathBuf> {
    let raw = std::env::var_os("RELATE_BIN").map(std::path::PathBuf::from)?;
    if raw.is_file() {
        return Some(raw);
    }
    // The documented value is workspace-relative (target/release/relate);
    // a test binary's cwd is its crate root, so resolve against the
    // workspace root — a testing/<crate>/ manifest dir is two levels
    // below it.
    let manifest_relative = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(&raw);
    manifest_relative.is_file().then_some(manifest_relative)
}

/// The `relate` binary for harnesses that spawn `relate serve` and may run
/// without `RELATE_BIN` (the memory-shape and processing-memory cases):
/// [`relate_bin`] first, else the binary beside the harness's own
/// executable, else the workspace's release build. The one resolution rule,
/// so the knob and its fallback cannot disagree.
pub fn relate_bin_or_default() -> std::path::PathBuf {
    relate_bin()
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|dir| dir.join("relate")))
                .filter(|sibling| sibling.is_file())
        })
        .unwrap_or_else(|| std::path::PathBuf::from("target/release/relate"))
}

/// How to provide the binary when [`relate_bin`] comes back empty.
pub fn relate_bin_missing_message() -> String {
    "RELATE_BIN is unset or does not point at a built relate binary; \
     run `cargo build --release -p relate-cli` and set \
     RELATE_BIN=target/release/relate (workspace-relative or absolute)"
        .to_string()
}

/// One percentile over any ordered metric, through the canonical
/// [`nearest_rank`] rule (`p` is a fraction: 0.25, 0.50, 0.75) — the
/// one rank policy every timing suite in the workspace indexes through
/// (query-latency's p50s, graph-examples' per-dataset stats, the
/// agent A/B harness's p25/median/p75 distributions), so the
/// even-count choice cannot drift between suites.
///
/// # Panics
///
/// Panics when `values` is empty, when the values are not mutually
/// comparable (a NaN among them), or when `p` is not a fraction
/// (a percentile spelled 50 instead of 0.50 — the trap that once made
/// a "median" report maxima, so this helper makes it loud).
pub fn percentile<T: PartialOrd + Clone>(values: &[T], p: f64) -> T {
    assert!(
        (0.0..=1.0).contains(&p),
        "percentile takes a fraction (0.50), not a percentage (50)"
    );
    assert!(!values.is_empty(), "percentile of a non-empty slice");
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).expect("percentile values are ordered"));
    sorted[nearest_rank(sorted.len(), p)].clone()
}

#[cfg(test)]
mod percentile_tests {
    use super::*;

    /// The fraction contract: the median of a small odd slice is its
    /// middle, and a percentile spelled 50 (not 0.50) fails the
    /// fraction assert loudly — the exact trap that once made a
    /// "median" report maxima, pinned so it cannot return silently.
    #[test]
    fn percentiles_are_fractions_not_percentages() {
        let values = [1, 2, 100];
        assert_eq!(percentile(&values, 0.50), 2);
        assert_eq!(percentile(&values, 0.25), 1);
        assert_eq!(percentile(&values, 0.75), 100);
        let trap = std::panic::catch_unwind(|| percentile(&values, 50.0));
        assert!(
            trap.is_err(),
            "a percentage must fail the fraction assert, not clamp to the max"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_with_big_stack_returns_the_body_result() {
        assert_eq!(run_with_big_stack(|| 41 + 1), 42);
    }

    #[test]
    fn run_with_stack_propagates_a_body_panic() {
        let result = std::panic::catch_unwind(|| {
            run_with_stack(2 * 1024 * 1024, || panic!("body boom"));
        });
        let payload = result.unwrap_err();
        let msg = payload.downcast_ref::<String>();
        assert!(
            msg.is_some_and(|m| m.contains("test thread panicked")),
            "join error must be re-raised, got: {msg:?}"
        );
    }

    #[test]
    fn write_file_creates_missing_parent_directories() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b/c.txt");
        write_file(&path, b"hi");
        assert_eq!(std::fs::read(&path).unwrap(), b"hi");
    }

    #[test]
    fn uri_returns_the_path_str() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(uri(dir.path()), dir.path().to_str().unwrap());
    }

    #[test]
    fn hex_is_lowercase_two_digits_per_byte() {
        assert_eq!(hex(&[]), "");
        assert_eq!(hex(&[0x00, 0x0f, 0xa5, 0xff]), "000fa5ff");
    }

    #[test]
    fn virt_join_spells_the_store_relative_join_policy() {
        // The engine's `vfs::virt_join` policy, spelled once for this
        // crate: empty prefix yields the bare name (the store root has
        // no leading `/`), and an empty name never truncates the
        // prefix.
        assert_eq!(virt_join("", "top.md"), "top.md");
        assert_eq!(virt_join("wal", "segment.log"), "wal/segment.log");
        assert_eq!(virt_join("wal", ""), "wal");
    }

    /// The env policy opts every harness child out of telemetry
    /// (ADR-0079 §6), whatever the ambient opt-out state.
    #[test]
    fn harness_child_env_opts_out_of_telemetry() {
        let mut cmd = std::process::Command::new("relate");
        harness_child_env(&mut cmd);
        let opt_out = cmd
            .get_envs()
            .find(|(k, _)| *k == std::ffi::OsStr::new("DO_NOT_TRACK"))
            .and_then(|(_, v)| v);
        assert_eq!(opt_out, Some(std::ffi::OsStr::new("1")));
    }

    /// The scrub membership rule is the `RELATE_` prefix — a product
    /// knob is covered the day it is named, and nothing else is touched.
    #[test]
    fn the_knob_rule_is_the_relate_prefix() {
        assert!(is_relate_knob(std::ffi::OsStr::new(
            "RELATE_SNAPSHOT_FORMAT"
        )));
        assert!(is_relate_knob(std::ffi::OsStr::new("RELATE_IDENTITY")));
        assert!(!is_relate_knob(std::ffi::OsStr::new("DO_NOT_TRACK")));
        assert!(!is_relate_knob(std::ffi::OsStr::new("RUST_BACKTRACE")));
    }

    #[test]
    fn walk_tree_is_sorted_recursive_and_tolerates_a_missing_root() {
        let dir = tempfile::tempdir().unwrap();
        write_file(&dir.path().join("b/one.txt"), b"1");
        write_file(&dir.path().join("a/two.txt"), b"22");
        write_file(&dir.path().join("top.txt"), b"");
        let tree = walk_tree(dir.path(), |path, rel| {
            (rel.to_owned(), std::fs::read(path).unwrap())
        });
        assert_eq!(
            tree,
            vec![
                ("a/two.txt".to_owned(), b"22".to_vec()),
                ("b/one.txt".to_owned(), b"1".to_vec()),
                ("top.txt".to_owned(), Vec::new()),
            ]
        );
        assert!(walk_tree(&dir.path().join("missing"), |_, rel| rel.to_owned()).is_empty());
    }

    #[test]
    fn clear_on_drop_runs_the_reset_even_on_panic() {
        let cleared = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&cleared);
        let result = std::panic::catch_unwind(|| {
            let _guard = ClearOnDrop::new(|| flag.store(true, std::sync::atomic::Ordering::SeqCst));
            panic!("body boom");
        });
        assert!(result.is_err());
        assert!(cleared.load(std::sync::atomic::Ordering::SeqCst));
    }

    /// A drop-time removal reports a failure instead of swallowing it, and
    /// the success path still removes what it names — a file and a directory
    /// tree, the two kinds the workspace's drops clean up.
    #[test]
    fn remove_or_report_removes_files_and_trees() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("part");
        write_file(&file, b"x");
        remove_or_report("probe", &file, || std::fs::remove_file(&file));
        assert!(!file.exists());

        let tree = dir.path().join("run-1");
        write_file(&tree.join("nested/store.bin"), b"x");
        remove_or_report("probe", &tree, || std::fs::remove_dir_all(&tree));
        assert!(!tree.exists());
        // A path that is already gone is reported, not a panic: the helper
        // runs from `Drop`, where no caller can act on a result.
        remove_or_report("probe", &tree, || std::fs::remove_dir_all(&tree));
    }

    #[test]
    fn env_restore_puts_the_captured_value_back_on_drop() {
        // A test-only name no other test in this binary touches: the
        // process environment is shared across the parallel tests.
        const VAR: &str = "RELATE_TEST_SUPPORT_ENV_RESTORE_PROBE";
        std::env::remove_var(VAR);
        {
            let _guard = EnvRestore::new(VAR);
            std::env::set_var(VAR, "set");
            assert_eq!(
                std::env::var_os(VAR).as_deref(),
                Some(std::ffi::OsStr::new("set"))
            );
        }
        assert!(
            std::env::var_os(VAR).is_none(),
            "a captured absence is restored"
        );
        std::env::set_var(VAR, "prior");
        {
            let _guard = EnvRestore::new(VAR);
            std::env::set_var(VAR, "changed");
        }
        assert_eq!(
            std::env::var_os(VAR).as_deref(),
            Some(std::ffi::OsStr::new("prior")),
            "a captured value is restored"
        );
        // The panic path restores too — a failing assert must not leak
        // the mutation to later tests.
        let result = std::panic::catch_unwind(|| {
            let _guard = EnvRestore::new(VAR);
            std::env::set_var(VAR, "panic-set");
            panic!("body boom");
        });
        assert!(result.is_err());
        assert!(
            std::env::var_os(VAR).as_deref() == Some(std::ffi::OsStr::new("prior")),
            "the panic path restores too"
        );
        std::env::remove_var(VAR);
    }
}

#[cfg(all(test, unix))]
mod tree_bytes_tests {
    use super::*;

    #[test]
    fn a_symlink_counts_as_itself_not_its_target() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("big"), vec![0u8; 100_000]).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(dir.path().join("big"), &link).unwrap();
        let link_len = std::fs::symlink_metadata(&link).unwrap().len();
        assert!(link_len < 4096);
        assert_eq!(tree_bytes(dir.path()), 100_000 + link_len);
        assert_eq!(tree_bytes(&dir.path().join("missing")), 0);
    }
}
