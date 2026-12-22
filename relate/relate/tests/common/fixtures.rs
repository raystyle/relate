//! The connection/store/env fixture family: the fresh-connection and
//! capped-store constructors every suite starts from (all through the
//! one [`super::env_seam`] open path), the seeded stores, the reopen
//! fixtures, the env knobs a fixture pins, and the shared statement
//! constants the counts-route and column-contract suites read.

use super::env_seam;
use super::rows::run;

/// The ADR-0209 bulk-batch env seam for tests: forces (or disables)
/// batching on small graphs by setting `RELATE_BULK_BATCH_THRESHOLD` /
/// `RELATE_BULK_BATCH_BUDGET`, which the store reads once at open — hold
/// the guard across the open (labs263_bulk_writes, rel8_2023_correctness).
/// The limits are process-global env vars, so every BatchEnv user holds
/// the env-seam window for its span, and the window's own drop restores
/// the prior values, not a hard removal, while the seam is still held.
pub struct BatchEnv {
    _window: env_seam::EnvSeamWindow,
}

impl BatchEnv {
    /// Force batching: threshold 50 estimated touched entities, budget
    /// 100 per batch.
    pub fn forced() -> Self {
        Self::pinned("50", "100")
    }

    /// Effectively disable batching: both knobs pinned far past any
    /// fixture's size.
    pub fn disabled() -> Self {
        Self::pinned("100000000", "100000000")
    }

    /// The one constructor — the seam window pinning both knobs; the
    /// public pair differs only in its literals.
    fn pinned(threshold: &str, budget: &str) -> Self {
        Self {
            _window: env_seam::EnvSeamWindow::pin(&[
                ("RELATE_BULK_BATCH_THRESHOLD", threshold),
                ("RELATE_BULK_BATCH_BUDGET", budget),
            ]),
        }
    }
}

/// The statement-side expression for a string of `n` ASCII characters —
/// the big-string idiom the index-key-size tests build their repros from
/// (ADR-0764). One home for every relate-crate test that needs it; the
/// executor crate's own tests keep a local spelling (a cross-crate
/// helper for one `format!` line is more machinery than duplication).
pub fn chars(n: usize) -> String {
    format!("reduce(s = '', i IN range(1, {n}) | s + 'x')")
}

/// A fresh connection on a fresh in-memory store, its session namespace set
/// to `namespace` — the shared starting point of the fixed-namespace
/// integration tests. The open goes through [`super::env_seam::open`], the one
/// seam-held open path.
pub fn connection_in(namespace: relate::Namespace) -> relate::Connection {
    env_seam::open(":memory:", relate::OpenOptions::default())
        .connect_namespace(namespace.as_str())
        .unwrap()
}

/// [`connection_in`] on the default namespace — the shared starting point of
/// every other integration test.
pub fn connection() -> relate::Connection {
    connection_in(relate::Namespace::Neo4j)
}

/// The two-label graph the unit-body and COUNT-union suites run on:
/// `CREATE (:A), (:B)` — two nodes, so `db.labels()` yields two rows and
/// a two-arm driving-row count is 4.
pub fn ab_store() -> relate::Connection {
    let mut c = connection();
    run(&mut c, "CREATE (:A), (:B)");
    c
}

/// Five-person social-network fixture (Countries, States, Cities, Interests,
/// Persons with `LIVES_IN` / `HAS_INTEREST` edges) shared by the SNW Q5/Q6/Q7
/// plan-shape and rewrite tests.
pub fn social_graph() -> relate::Connection {
    let mut c = connection();
    run(
        &mut c,
        "CREATE
            (uk:Country {country: 'United Kingdom'}),
            (us:Country {country: 'United States'}),
            (ldn_s:State {state: 'England', country: 'United Kingdom'}),
            (ca:State {state: 'California', country: 'United States'}),
            (tx:State {state: 'Texas', country: 'United States'}),
            (london:City {city: 'London', country: 'United Kingdom'}),
            (sf:City {city: 'San Francisco', country: 'United States'}),
            (austin:City {city: 'Austin', country: 'United States'}),
            (london)-[:CITY_IN]->(ldn_s)-[:STATE_IN]->(uk),
            (sf)-[:CITY_IN]->(ca)-[:STATE_IN]->(us),
            (austin)-[:CITY_IN]->(tx)-[:STATE_IN]->(us),
            (dining:Interest {interest: 'Fine Dining'}),
            (tennis:Interest {interest: 'Tennis'}),
            (photo:Interest {interest: 'Photography'}),
            (p1:Person {name: 'Alice', gender: 'Female', age: 25}),
            (p2:Person {name: 'Bob', gender: 'Male', age: 28}),
            (p3:Person {name: 'Charlie', gender: 'MALE', age: 24}),
            (p4:Person {name: 'Dana', gender: 'female', age: 29}),
            (p5:Person {name: 'Eve', gender: 'Female', age: 40}),
            (p1)-[:LIVES_IN]->(sf),
            (p2)-[:LIVES_IN]->(london),
            (p3)-[:LIVES_IN]->(london),
            (p4)-[:LIVES_IN]->(austin),
            (p5)-[:LIVES_IN]->(sf),
            (p1)-[:HAS_INTEREST]->(tennis),
            (p1)-[:HAS_INTEREST]->(photo),
            (p2)-[:HAS_INTEREST]->(dining),
            (p3)-[:HAS_INTEREST]->(dining),
            (p4)-[:HAS_INTEREST]->(tennis),
            (p4)-[:HAS_INTEREST]->(photo),
            (p5)-[:HAS_INTEREST]->(photo)",
    );
    c
}

/// Shared parameter map for the SNW Q5 shape against [`social_graph`].
pub fn snw_q5_params() -> std::collections::BTreeMap<String, relate::Value> {
    super::values::params(&[
        ("interest", relate::Value::String("fine dining".into())),
        ("gender", relate::Value::String("male".into())),
        ("city", relate::Value::String("London".into())),
        ("country", relate::Value::String("United Kingdom".into())),
    ])
}

/// Shared parameter map for the SNW Q7 shape against [`social_graph`].
pub fn snw_q7_params() -> std::collections::BTreeMap<String, relate::Value> {
    super::values::params(&[
        ("country", relate::Value::String("United States".into())),
        ("age_lower", relate::Value::Int(23)),
        ("age_upper", relate::Value::Int(30)),
        ("interest", relate::Value::String("photography".into())),
    ])
}

/// A fresh connection on a fresh in-memory store opened with `options`,
/// through [`super::env_seam::open`] like every other connection constructor here,
/// so the one documented test-store open path stays the only one.
pub fn connection_with(options: relate::OpenOptions) -> relate::Connection {
    env_seam::open(":memory:", options).connect().unwrap()
}

/// The gated suites' typed opt-in (ADR-0756): `OpenOptions` carrying
/// `features`, built from the registry's own fixture constructor — the
/// one construction every gated fixture shares, so a suite opts in by
/// naming only its feature list. A hidden scope's enabled path is opted
/// in the same way as a listed one's: through the typed option, never a
/// name-resolved source.
pub fn preview_options(features: &[relate::PreviewFeature]) -> relate::OpenOptions {
    let preview = features
        .iter()
        .fold(relate::PreviewFeatures::none(), |set, feature| {
            set.with_feature(*feature)
        });
    relate::OpenOptions {
        preview,
        ..Default::default()
    }
}

/// [`connection_with`] on [`preview_options`] — the gated suite's
/// connection in one call.
pub fn gated_connection(features: &[relate::PreviewFeature]) -> relate::Connection {
    connection_with(preview_options(features))
}

/// A fresh `Database` handle on a fresh in-memory store, for the tests
/// that need the handle itself (procedure registration, ADR-0116 §10) —
/// opened through [`super::env_seam::open`] like every connection constructor
/// here, so the one documented test-store open path stays the only one
/// and no test bypasses the seam for want of a fixture.
pub fn database() -> relate::Database {
    env_seam::open(":memory:", relate::OpenOptions::default())
}

/// A fresh connection on a workspace-capped in-memory store — the one
/// construction the pool-pin test files share, each filling only its own
/// limit.
pub fn workspace_capped(limit: u64) -> relate::Connection {
    connection_with(relate::OpenOptions {
        concurrent_logical_workspace_limit: Some(limit),
        ..Default::default()
    })
}

/// The per-allocation cap the streaming suites share: generous for a small
/// answer, impossible for the two-million-row input they generate.
pub const EXPRESSION_CAP: u64 = 1 << 20;

/// The catalog listing projections the counts-route and column-contract
/// suites share — one spelling of each statement (the shared facts' home),
/// so a change to a projection cannot leave one suite asserting the old
/// one.
pub const LABELS_QUERY: &str = "CALL db.labels() YIELD label RETURN label";
pub const TYPES_QUERY: &str =
    "CALL db.relationshipTypes() YIELD relationshipType RETURN relationshipType";
pub const KEYS_QUERY: &str = "CALL db.propertyKeys() YIELD propertyKey RETURN propertyKey";

/// The large generated input those suites answer under the same cap — an
/// order of magnitude past the cap's answer.
pub const LARGE_INPUT: i64 = 2_000_000;

/// The cap the unwind-hoist suite shares with the cap suites above —
/// named once (REL8-3263's was a second literal).
pub const UNWIND_CAP: u64 = 16 << 20;

/// A fresh connection on an expression-budget-capped in-memory store —
/// the expression-cap twin of [`workspace_capped`], the one construction
/// the per-allocation memory-shape tests share, each filling only its own
/// limit.
pub fn expression_capped(limit: u64) -> relate::Connection {
    connection_with(relate::OpenOptions {
        expression_memory_limit: Some(limit),
        ..Default::default()
    })
}

/// Build `statements` into a fresh store unlimited, then reopen it under
/// `pool` bytes of concurrent logical workspace. The memory-shape tests' one
/// fixture: the write batch holds its rows too, and that hold is not their
/// subject. The options-general form is [`reopened_with`].
pub fn reopened_under(pool: u64, statements: &[&str]) -> (tempfile::TempDir, relate::Connection) {
    reopened_with(
        relate::OpenOptions {
            concurrent_logical_workspace_limit: Some(pool),
            ..Default::default()
        },
        statements,
    )
}

/// Build `statements` into a fresh store unlimited, then reopen it under
/// `limit` bytes of per-allocation expression budget —
/// [`expression_capped`]'s reopen sibling, the one fixture for the
/// memory-shape tests whose capped meter is the expression budget on a
/// store the fixture itself builds.
pub fn reopened_expression_capped(
    limit: u64,
    statements: &[&str],
) -> (tempfile::TempDir, relate::Connection) {
    reopened_with(
        relate::OpenOptions {
            expression_memory_limit: Some(limit),
            ..Default::default()
        },
        statements,
    )
}

/// Build `statements` into a fresh store unlimited, then reopen it with
/// `options` — [`reopened_under`]'s general form, for the memory-shape
/// tests whose capped meter is not the workspace pool (the per-allocation
/// expression budget).
pub fn reopened_with(
    options: relate::OpenOptions,
    statements: &[&str],
) -> (tempfile::TempDir, relate::Connection) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let uri = relate_test_support::uri(&path);
    {
        let build = env_seam::open(uri, relate::OpenOptions::default());
        let mut connection = build.connect().unwrap();
        for statement in statements {
            run(&mut connection, statement);
        }
    }
    let db = env_seam::open(uri, options);
    (dir, db.connect().unwrap())
}

/// Opens a fresh in-memory store with `RELATE_PATTERN_ENGINE` forced to
/// `engine` (ADR-0519). The switch is read once at open and the variable
/// is process-global, so the pin window keeps the set_var + open pair
/// atomic against sibling tests: a sibling's open must never read this
/// leg's value, and the open (through [`super::env_seam::open`], nested under
/// the pin) never reads a sibling's half-set pin.
pub fn open_with_engine(engine: &str) -> relate::Connection {
    open_with_engine_gated(engine, &[])
}

/// [`open_with_engine`] with the typed preview opt-in for `features`
/// ([`preview_options`]).
pub fn open_with_engine_gated(
    engine: &str,
    features: &[relate::PreviewFeature],
) -> relate::Connection {
    let _env = env_seam::EnvSeamWindow::pin(&[("RELATE_PATTERN_ENGINE", engine)]);
    gated_connection(features)
}

/// Runs `body` once per forced pattern engine (the walker and the frontier
/// NFA), each on its own fresh store from [`open_with_engine`].
pub fn for_each_engine(mut body: impl FnMut(&str, &mut relate::Connection)) {
    for engine in ["walk", "nfa"] {
        let mut conn = open_with_engine(engine);
        body(engine, &mut conn);
    }
}

/// A fresh connection whose store carries one `IS UNIQUE` constraint:
/// `CREATE CONSTRAINT <constraint> FOR (n:<label>) REQUIRE n.<prop> IS UNIQUE`
/// — the shared scaffold `temporal_identity_split.rs` and
/// `constraint_numeric_equivalence.rs` each hand-rolled (F-4-18).
pub fn unique_constrained(constraint: &str, label: &str, prop: &str) -> relate::Connection {
    let mut c = connection();
    c.query(&format!(
        "CREATE CONSTRAINT {constraint} FOR (n:{label}) REQUIRE n.{prop} IS UNIQUE"
    ))
    .unwrap();
    c
}

/// One `:Person` and one `:City` — the two-label store the notification
/// tests' disjoint multi-pattern cartesian statements name.
pub fn two_label_store() -> relate::Connection {
    let mut conn = connection();
    conn.query("CREATE (:Person)").unwrap();
    conn.query("CREATE (:City)").unwrap();
    conn
}

/// The A/B/C `p1`-valued store the comprehension pipe suites share —
/// one node per label, so label filters and disjunctions have distinct
/// rows to answer with.
pub fn abc_store() -> relate::Connection {
    let mut c = connection();
    c.query("CREATE (:A {p1: 'a'}), (:B {p1: 'b'}), (:C {p1: 'c'})")
        .unwrap();
    c
}

/// The `file://` URL of a local path, as the `LOAD CSV` local-file policy
/// expects it. `tempfile` gives an absolute path (`/tmp/...` or `C:\...`):
/// the URL is `file:///tmp/...` or `file:///C:/...`, with no authority and
/// no backslashes — the policy rejects a drive path that keeps one.
pub fn local_file_url(path: &std::path::Path) -> String {
    let path = path.to_str().unwrap().replace('\\', "/");
    format!("file:///{}", path.trim_start_matches('/'))
}

/// A fresh in-memory database opened with safe mode on (ADR-0477).
pub fn safe_db() -> relate::Database {
    relate::Database::open_with(
        ":memory:",
        relate::OpenOptions {
            safe_mode: true,
            ..Default::default()
        },
    )
    .expect("safe-mode memory open")
}
