//! The ADR-0257 input caps pinned at exactly `N` (accepted) and `N + 1`
//! (refused with the typed syntax class) through `Database`, one table row
//! per construct: the query-text size and every recursive construct class
//! the parser and the front-end walkers depth-guard.
//!
//! The statement runs on a 2 MiB caller stack (tokio's worker default, the
//! size ADR-0259's 64 MiB query worker exists to make irrelevant), so a row
//! also proves the cap fires before any stack is spent. The module name
//! starts with `stack` on purpose: the `stack-release` CI lane runs
//! `cargo test -p relate --release --lib tests::stack`, which therefore
//! runs this table in the release profile, as ADR-0259 requires of the
//! ADR-0257 limit tests.
//!
//! `n` is the largest accepted count of the construct; the cap is one number
//! (500) and the per-construct counts differ only by the fixed offset
//! the shared table derives (`relate_test_support::input_caps`), which each
//! row names.
//!
//! Adding a row: `docs/testing/cap-boundary.md`.

use crate::{error_info, Connection, Database, Error, ErrorStage, OpenOptions, PreviewFeatures};
use relate_error::SYNTAX_ERROR_CODE;
use relate_parser::parser::{MAX_NESTING_DEPTH, MAX_QUERY_BYTES};
use relate_test_support::cap_table::{assert_table_well_formed, judge, Expectation};
use relate_test_support::input_caps::{self, InputCap, CALLER_STACK_BYTES};
use relate_test_support::run_with_stack;

/// The refusal every row expects at `N + 1`: the syntax class,
/// `Error::Syntax` under the syntax error code, a compile-stage failure.
const EXPECTATION: Expectation<TypedSyntax> = Expectation::Target(TypedSyntax);

#[derive(Clone, Copy, Debug)]
struct TypedSyntax;

impl TypedSyntax {
    fn matches(self, observed: &Result<(), Error>) -> bool {
        observed.as_ref().is_err_and(|error| {
            let info = error_info(error);
            matches!(error.unlocated(), Error::Syntax(_))
                && info.neo4j_code == SYNTAX_ERROR_CODE
                && info.stage == ErrorStage::Compile
        })
    }
}

fn rows() -> Vec<InputCap> {
    input_caps::rows(MAX_QUERY_BYTES, MAX_NESTING_DEPTH as usize)
}

/// Run the row's statement at `N` and check it against its answer.
fn assert_accepts_n(conn: &mut Connection, cap: &InputCap) {
    let result = conn
        .query(&(cap.build)(cap.n))
        .unwrap_or_else(|e| panic!("cap `{}` must accept N = {}: {e:?}", cap.cap, cap.n));
    if let Some(expected) = cap.answer.value(cap.n) {
        assert!(
            matches!(result.rows.as_slice(), [one] if one.as_slice() == [expected.clone()]),
            "cap `{}` at N = {} must return {expected:?}: got {:?}",
            cap.cap,
            cap.n,
            result.rows
        );
    }
}

#[test]
fn every_input_cap_is_exact_at_n_and_refused_at_n_plus_1() {
    run_with_stack(CALLER_STACK_BYTES, || {
        for row in rows() {
            let preview = row
                .preview
                .iter()
                .fold(PreviewFeatures::none(), |set, feature| {
                    set.with_feature(*feature)
                });
            // The preview-gated constructs (ADR-0371) open through the typed
            // field: no process-environment mutation.
            let db = Database::open_with(
                ":memory:",
                OpenOptions {
                    preview,
                    ..Default::default()
                },
            )
            .unwrap();
            let mut conn = db.connect().unwrap();
            for statement in row.setup {
                conn.query(statement).unwrap();
            }
            assert_accepts_n(&mut conn, &row);
            let observed = conn.query(&(row.build)(row.n + 1)).map(|_| ());
            judge(row.cap, &EXPECTATION, |refusal| refusal.matches(&observed));
        }
    });
}

#[test]
fn the_input_cap_table_is_well_formed() {
    let rows = rows();
    assert_table_well_formed(rows.iter().map(|row| (row.cap, &EXPECTATION)));
}
