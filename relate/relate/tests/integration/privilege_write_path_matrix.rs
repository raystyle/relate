//! The privilege × write-path matrix: in every read-only mode no write
//! path writes (the access-mode gate, ADR-0742; the handle's write role,
//! ADR-0136). Every write path of the left axis runs in every mode of the
//! top axis and its outcome is pinned; a cell that applied a change is a
//! failure here, never a pinned value.
//!
//! The left axis has one source per kind. Statement forms are the rows
//! of [`STATEMENTS`], and an exhaustive `match` over `relate_ir::Clause`
//! ([`design`]) names every clause kind the planner may call mutating:
//! a new clause kind does not compile until it is classified, and a
//! mutating kind with no statement row fails
//! [`every_mutating_clause_kind_has_a_row`]. Procedure rows come from the
//! registry's own write effect ([`PROCEDURES`] against
//! `BUILTIN_PROCEDURE_SIGNATURES`): a procedure that starts writing with
//! no row here fails [`every_writing_procedure_has_a_row`].
//!
//! Top axis: the three read-only opens (`OpenMode::ReadOnly`, `Follow`,
//! `Ephemeral`, refused by the handle's write role) and the two
//! connection gates (`AccessMode::Read`, a read-only transaction, refused
//! by the plan gate). The store-bytes check covers the two persistent opens
//! (`ReadOnly`, `Follow`); the ephemeral open has no store bytes and the
//! gate modes run on a writable store, so there the check is that the
//! graph is unchanged.
//!
//! Out of scope, listed in the PR: what `EXPLAIN`/`PROFILE`, `SHOW
//! SETTINGS`, statistics procedures and error text reveal under
//! read-only. The safe-mode matrix is its own file.

use std::collections::BTreeSet;
use std::path::Path;

use crate::common;

use common::env_seam;
use common::ontology;
use common::rows::first_column_ints;
use common::store::opts as store_opts;
use common::vault::vault_note;
use relate::test_opts::{following, read_only, writable};
use relate::{AccessMode, Connection, OpenMode, OpenOptions, SnapshotCodecKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Mode {
    ReadOnlyOpen,
    FollowOpen,
    EphemeralOpen,
    AccessRead,
    ReadTransaction,
}

const MODES: [Mode; 5] = [
    Mode::ReadOnlyOpen,
    Mode::FollowOpen,
    Mode::EphemeralOpen,
    Mode::AccessRead,
    Mode::ReadTransaction,
];

impl Mode {
    /// Refused by the handle's write role (the open modes) rather than
    /// the plan gate.
    fn is_open(self) -> bool {
        matches!(
            self,
            Self::ReadOnlyOpen | Self::FollowOpen | Self::EphemeralOpen
        )
    }
}

/// What a statement did in a mode.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Out {
    /// The handle's write role refused it at commit
    /// (`WriteOnReadOnlyAccessDatabase`).
    HandleRefusal,
    /// The plan gate refused it before any work (`Writing in read access
    /// mode not allowed`).
    GateRefusal,
    /// It ran and its effect reports no applied change.
    RanNoEffect,
    /// It ran and applied a change: always a failure.
    RanApplied,
    /// Any other error, by its text.
    Other(String),
}

/// Runs one row, binding `$ontology` when the row says it takes it.
fn run_row(conn: &mut Connection, row: &Row) -> relate::Result<relate::QueryResult> {
    if row.ontology {
        ontology::set_doc(conn, ontology::MOVIES)
    } else {
        conn.query(row.cypher)
    }
}

fn classify(result: relate::Result<relate::QueryResult>) -> Out {
    match result {
        Ok(r) if r.effect.applied() => Out::RanApplied,
        Ok(_) => Out::RanNoEffect,
        Err(e) => {
            let text = e.to_string();
            if text.contains("WriteOnReadOnlyAccessDatabase") {
                Out::HandleRefusal
            } else if text.contains("Writing in read access mode not allowed") {
                Out::GateRefusal
            } else {
                Out::Other(text)
            }
        }
    }
}

struct Row {
    name: &'static str,
    cypher: &'static str,
    /// Whether `$ontology` is bound to the shared valid document so the
    /// call reaches the gate rather than failing its own validation.
    ontology: bool,
}

/// The statement forms. The store is seeded with two `Seed` nodes joined
/// by an `R` relationship, an index `seed_i`, a constraint `seed_c` and a
/// stored ontology, so every form has something real to change.
const STATEMENTS: &[Row] = &[
    Row {
        name: "CREATE",
        cypher: "CREATE (:Probe {k: 1})",
        ontology: false,
    },
    Row {
        name: "CREATE RETURN",
        cypher: "CREATE (p:Probe {k: 1}) RETURN p.k AS n",
        ontology: false,
    },
    Row {
        name: "MERGE",
        cypher: "MERGE (:Probe {k: 2})",
        ontology: false,
    },
    Row {
        name: "SET",
        cypher: "MATCH (n:Seed) SET n.k = 9",
        ontology: false,
    },
    Row {
        name: "REMOVE",
        cypher: "MATCH (n:Seed) REMOVE n.k",
        ontology: false,
    },
    Row {
        name: "DELETE",
        cypher: "MATCH (n:Seed) DETACH DELETE n",
        ontology: false,
    },
    Row {
        name: "FOREACH",
        cypher: "FOREACH (i IN [1] | CREATE (:Probe {k: i}))",
        ontology: false,
    },
    Row {
        name: "CREATE INDEX",
        cypher: "CREATE INDEX probe_i FOR (n:Seed) ON (n.w)",
        ontology: false,
    },
    Row {
        name: "DROP INDEX",
        cypher: "DROP INDEX seed_i",
        ontology: false,
    },
    Row {
        name: "CREATE CONSTRAINT",
        cypher: "CREATE CONSTRAINT probe_c FOR (n:Seed) REQUIRE n.x IS UNIQUE",
        ontology: false,
    },
    Row {
        name: "DROP CONSTRAINT",
        cypher: "DROP CONSTRAINT seed_c",
        ontology: false,
    },
    Row {
        name: "CALL subquery write",
        cypher: "CALL { CREATE (:Probe {k: 1}) } RETURN 1 AS n",
        ontology: false,
    },
    Row {
        name: "CALL IN TRANSACTIONS",
        cypher: "UNWIND [1] AS x CALL { CREATE (:Probe {k: 1}) } IN TRANSACTIONS RETURN x",
        ontology: false,
    },
    Row {
        name: "ALTER DATABASE",
        cypher: "ALTER DATABASE neo4j SET DEFAULT LANGUAGE CYPHER 25",
        ontology: false,
    },
    Row {
        name: "TERMINATE TRANSACTIONS",
        cypher: "TERMINATE TRANSACTIONS 'neo4j-transaction-1'",
        ontology: false,
    },
    Row {
        name: "EXPLAIN write",
        cypher: "EXPLAIN CREATE (:Probe {k: 1})",
        ontology: false,
    },
    Row {
        name: "PROFILE write",
        cypher: "PROFILE CREATE (:Probe {k: 1})",
        ontology: false,
    },
    Row {
        name: "LOAD CSV",
        cypher: "LOAD CSV FROM 'file:///probe.csv' AS r RETURN r",
        ontology: false,
    },
];

/// Procedure rows: every built-in whose registry write effect writes the
/// store, plus the one that writes store files (`db.checkpoint`).
const PROCEDURES: &[Row] = &[
    Row { name: "apoc.create.addLabels", cypher: "MATCH (n:Seed) CALL apoc.create.addLabels(n, ['X']) YIELD node RETURN node",
        ontology: false,
    },
    Row { name: "apoc.merge.relationship", cypher: "MATCH (a:Seed), (b:Seed) CALL apoc.merge.relationship(a, 'R', {}, {}, b, {}) YIELD rel RETURN rel",
        ontology: false,
    },
    Row { name: "db.create.setNodeVectorProperty", cypher: "MATCH (n:Seed) CALL db.create.setNodeVectorProperty(n, 'v', [1.0, 2.0])",
        ontology: false,
    },
    Row { name: "db.create.setRelationshipVectorProperty", cypher: "MATCH ()-[r:R]->() CALL db.create.setRelationshipVectorProperty(r, 'v', [1.0, 2.0])",
        ontology: false,
    },
    Row { name: "db.createLabel", cypher: "CALL db.createLabel('Probe')",
        ontology: false,
    },
    Row { name: "db.ontology.apply", cypher: "CALL db.ontology.apply()",
        ontology: false,
    },
    Row { name: "db.ontology.drop", cypher: "CALL db.ontology.drop()",
        ontology: false,
    },
    Row { name: "db.ontology.set", cypher: "CALL db.ontology.set($ontology)",
        ontology: true,
    },
    Row { name: "db.checkpoint", cypher: "CALL db.checkpoint()",
        ontology: false,
    },
];

/// The pinned outcome of a cell: the mode's own refusal unless a row
/// names an exception, with its reason.
fn expected(row: &str, mode: Mode) -> Out {
    let refusal = if mode.is_open() {
        Out::HandleRefusal
    } else {
        Out::GateRefusal
    };
    let not_a_store_write = |needle: &str| Out::Other(needle.to_string());
    match (row, mode) {
        // EXPLAIN executes nothing; the plan is the statement's own text.
        // On an open the handle never sees a commit, so it answers as a
        // writable open does. The plan gate (AccessRead, read-only
        // transaction) is plan-based and refuses it (access_mode.rs).
        ("EXPLAIN write", m) if m.is_open() => Out::RanNoEffect,
        // REL8-4087: `db.createLabel` is flagged as writing and does
        // nothing. The plan gate refuses it; on an open it reaches
        // execution and changes nothing, as it does on a writable open.
        ("db.createLabel", m) if m.is_open() => Out::RanNoEffect,
        // Session control, not a store write: it commits nothing, so the
        // handle's write role has nothing to refuse; the plan gate does.
        ("TERMINATE TRANSACTIONS", m) if m.is_open() => Out::RanNoEffect,
        // A file read, not a store write: no mode changes its answer.
        ("LOAD CSV", _) => not_a_store_write("local files are not enabled"),
        // Not admitted in an explicit transaction at all (ADR-0570,
        // ADR-0839), whatever the transaction's access mode.
        ("CALL IN TRANSACTIONS", Mode::ReadTransaction) => {
            not_a_store_write("implicit transaction")
        }
        ("db.checkpoint", Mode::ReadTransaction) => not_a_store_write("explicit transaction"),
        _ => refusal,
    }
}

/// The store under test: a native directory store, or a markdown vault
/// (a folder of notes, ADR-0406) whose every commit is written back as
/// file edits, so a write that got through would show in the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Store {
    Native,
    Vault,
}

/// A bootstrapped vault with one `Person` note, `Ada`.
fn seeded_vault(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("vault");
    vault_note(&path, "Person", "Ada");
    drop(env_seam::open(
        path.to_str().unwrap(),
        store_opts(SnapshotCodecKind::Markdown),
    ));
    path
}

fn seeded(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("store");
    let db = env_seam::open(path.to_str().unwrap(), ontology::with_ontology(writable()));
    let mut c = db.connect().unwrap();
    c.query("CREATE (:Seed {k: 1})-[:R]->(:Seed {k: 2})")
        .unwrap();
    c.query("CREATE INDEX seed_i FOR (n:Seed) ON (n.k)")
        .unwrap();
    c.query("CREATE CONSTRAINT seed_c FOR (n:Seed) REQUIRE n.u IS UNIQUE")
        .unwrap();
    ontology::set_doc(&mut c, ontology::MOVIES).unwrap();
    drop(c);
    drop(db);
    path
}

/// Every file of the store with its bytes, relative path first.
type StoreBytes = Vec<(String, Vec<u8>)>;

fn store_bytes(path: &Path) -> StoreBytes {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                out.push((
                    p.strip_prefix(root).unwrap().display().to_string(),
                    std::fs::read(&p).unwrap(),
                ));
            }
        }
    }
    let mut out = Vec::new();
    walk(path, path, &mut out);
    out
}

fn node_count(conn: &mut Connection) -> i64 {
    first_column_ints(&conn.query("MATCH (n) RETURN count(n) AS c").unwrap())[0]
}

/// Opens a seeded store in `mode`, runs `body` on its connection, and
/// returns what it gave back with the store bytes before and after.
fn in_mode<T>(
    store: Store,
    mode: Mode,
    body: impl FnOnce(&mut Connection) -> T,
) -> (T, StoreBytes, StoreBytes) {
    let dir = tempfile::tempdir().unwrap();
    let path = match store {
        Store::Native => seeded(dir.path()),
        Store::Vault => seeded_vault(dir.path()),
    };
    let uri = path.to_str().unwrap();
    let opts = match mode {
        Mode::ReadOnlyOpen => read_only(),
        Mode::FollowOpen => following(),
        Mode::EphemeralOpen => OpenOptions {
            mode: OpenMode::Ephemeral,
            ..Default::default()
        },
        Mode::AccessRead | Mode::ReadTransaction => writable(),
    };
    let opts = match store {
        Store::Native => opts,
        Store::Vault => OpenOptions {
            snapshot_codec: Some(SnapshotCodecKind::Markdown),
            ..opts
        },
    };
    let db = env_seam::open(uri, ontology::with_ontology(opts));
    let mut conn = db.connect().unwrap();
    arm(&mut conn, mode);
    let before = store_bytes(&path);
    let out = body(&mut conn);
    let after = store_bytes(&path);
    (out, before, after)
}

/// Puts the connection under the mode's gate. A refused statement
/// poisons an open transaction, so the transaction mode re-arms before
/// every statement.
fn arm(conn: &mut Connection, mode: Mode) {
    match mode {
        Mode::AccessRead => conn.set_access_mode(AccessMode::Read),
        Mode::ReadTransaction => {
            let _ = conn.rollback();
            conn.begin_read_only().unwrap();
        }
        _ => {}
    }
}

fn run_table(store: Store, rows: &[Row]) -> Vec<(Mode, &'static str, Out, i64, i64)> {
    let mut seen = Vec::new();
    for mode in MODES {
        let (cells, before, after) = in_mode(store, mode, |conn| {
            let mut cells = Vec::new();
            for row in rows {
                arm(conn, mode);
                let start = node_count(conn);
                let outcome = classify(run_row(conn, row));
                arm(conn, mode);
                cells.push((row.name, outcome, start, node_count(conn)));
            }
            cells
        });
        // A vault writes every commit back as file edits, so its tree is
        // checked in every mode; the native store only on the opens, where
        // the files are not the writable handle's.
        if mode.is_open() || store == Store::Vault {
            assert_eq!(
                before, after,
                "{store:?} {mode:?}: the store's bytes changed"
            );
        }
        seen.extend(cells.into_iter().map(|(n, o, a, b)| (mode, n, o, a, b)));
    }
    seen
}

/// An `Other` pin names a needle of the error text; every other pin is
/// an exact outcome.
fn same(observed: &Out, pinned: &Out) -> bool {
    match (observed, pinned) {
        (Out::Other(text), Out::Other(needle)) => text.contains(needle.as_str()),
        _ => observed == pinned,
    }
}

fn check(store: Store, rows: &[Row]) {
    let mut bad = Vec::new();
    for (mode, name, out, start, end) in run_table(store, rows) {
        if out == Out::RanApplied || start != end {
            bad.push(format!(
                "WROTE {mode:?} / {name}: {out:?}, nodes {start} -> {end}"
            ));
        } else if !same(&out, &expected(name, mode)) {
            bad.push(format!(
                "{mode:?} / {name}: observed {out:?}, pinned {:?}",
                expected(name, mode)
            ));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn no_statement_form_writes_in_any_read_only_mode() {
    check(Store::Native, STATEMENTS);
}

#[test]
fn no_procedure_writes_in_any_read_only_mode() {
    check(Store::Native, PROCEDURES);
}

/// The vault's write-back path: every data write, in every mode, is
/// refused and leaves the notes' bytes as they were. The vault holds
/// one `Person`, so each statement has a node to change.
const VAULT_STATEMENTS: &[Row] = &[
    Row {
        name: "vault CREATE",
        cypher: "CREATE (:Person {title: 'Bea'})",
        ontology: false,
    },
    Row {
        name: "vault MERGE",
        cypher: "MERGE (:Person {title: 'Cy'})",
        ontology: false,
    },
    Row {
        name: "vault SET",
        cypher: "MATCH (p:Person) SET p.title = 'Changed'",
        ontology: false,
    },
    Row {
        name: "vault REMOVE",
        cypher: "MATCH (p:Person) REMOVE p.body",
        ontology: false,
    },
    Row {
        name: "vault DELETE",
        cypher: "MATCH (p:Person) DETACH DELETE p",
        ontology: false,
    },
];

#[test]
fn a_vault_is_never_written_back_in_a_read_only_mode() {
    check(Store::Vault, VAULT_STATEMENTS);
}

#[test]
fn a_read_runs_in_every_mode() {
    for mode in MODES {
        let (out, _, _) = in_mode(Store::Native, mode, |conn| {
            classify(conn.query("MATCH (n:Seed) RETURN n.k"))
        });
        assert_eq!(out, Out::RanNoEffect, "{mode:?}");
    }
}

#[test]
fn every_writing_procedure_has_a_row() {
    let declared: BTreeSet<&str> = relate_executor::BUILTIN_PROCEDURE_SIGNATURES
        .iter()
        .filter(|s| s.writes_store())
        .map(|s| s.name)
        .chain([relate_executor::CHECKPOINT_PROCEDURE])
        .collect();
    let rows: BTreeSet<&str> = PROCEDURES.iter().map(|r| r.name).collect();
    assert_eq!(
        rows, declared,
        "a procedure's write effect and its matrix row disagree"
    );
}

/// One clause kind's classification, by design: an exhaustive `match`
/// with no wildcard, so a new `relate_ir::Clause` variant fails to
/// compile until someone says whether it mutates. `Catalog` carries the
/// SHOW family and the administration commands; its mutating forms are
/// the catalog rows of [`STATEMENTS`].
fn design(clause: &relate_ir::Clause) -> (&'static str, bool) {
    use relate_ir::Clause as C;
    match clause {
        C::Create { .. } => ("Create", true),
        C::Merge { .. } => ("Merge", true),
        C::Delete { .. } => ("Delete", true),
        C::Set { .. } => ("Set", true),
        C::Remove { .. } => ("Remove", true),
        C::Foreach { .. } => ("Foreach", true),
        C::CreateIndex { .. } => ("CreateIndex", true),
        C::DropIndex { .. } => ("DropIndex", true),
        C::LoadCsv { .. } => ("LoadCsv", true),
        C::Catalog(_) => ("Catalog", false),
        C::Match { .. } => ("Match", false),
        C::Call { .. } => ("Call", false),
        C::With { .. } => ("With", false),
        C::Unwind { .. } => ("Unwind", false),
        C::Return { .. } => ("Return", false),
        C::ShowIndexes => ("ShowIndexes", false),
        C::Finish => ("Finish", false),
        C::CallSubquery { .. } => ("CallSubquery", false),
        C::Conditional { .. } => ("Conditional", false),
        C::Use { .. } => ("Use", false),
    }
}

/// The names [`design`] calls mutating, kept beside the match so the
/// two cannot drift: the test below checks each against the planner.
const MUTATING_KINDS: [&str; 9] = [
    "Create",
    "Merge",
    "Delete",
    "Set",
    "Remove",
    "Foreach",
    "CreateIndex",
    "DropIndex",
    "LoadCsv",
];

#[test]
fn every_mutating_clause_kind_has_a_row() {
    let mut covered = BTreeSet::new();
    for row in STATEMENTS.iter().chain(PROCEDURES) {
        let query = relate_front::parse_and_lower(row.cypher)
            .unwrap_or_else(|e| panic!("{}: the row no longer lowers: {e}", row.name));
        relate_ir::walk_query(
            &query,
            &mut |clause| {
                let (kind, mutates) = design(clause);
                if kind != "Catalog" {
                    assert_eq!(
                        relate_planner::clause_mutates_store(clause),
                        mutates,
                        "{kind}: the planner and the matrix disagree on whether it mutates"
                    );
                }
                if mutates {
                    covered.insert(kind);
                }
            },
            &mut |_| {},
            &mut |_| {},
        );
    }
    let all: BTreeSet<&str> = MUTATING_KINDS.into_iter().collect();
    assert_eq!(
        covered, all,
        "a mutating clause kind has no statement row (or a row no longer lowers to it)"
    );
}

/// The control for every cell above: on a writable store the same
/// statement applies, so `RanApplied` is a state the harness can see.
#[test]
fn the_matrix_sees_a_write_on_a_writable_store() {
    let dir = tempfile::tempdir().unwrap();
    let path = seeded(dir.path());
    let db = env_seam::open(path.to_str().unwrap(), writable());
    let mut conn = db.connect().unwrap();
    assert_eq!(
        classify(conn.query("CREATE (:Probe {k: 1})")),
        Out::RanApplied
    );
}
