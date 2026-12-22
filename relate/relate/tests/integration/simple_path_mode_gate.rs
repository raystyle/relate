//! The `simple-path-mode` preview gate (ADR-0371, ADR-0857): without the
//! opt-in a statement writing the GQL `SIMPLE` path mode fails closed with
//! the authored preview error, while the other path modes stay ungated;
//! with it the mode answers. The typed opt-in only, so this suite shares
//! the merged binary safely.

use crate::common;

use common::fixtures::{connection, gated_connection};
use common::rows::{assert_preview_closed_on, run, scalar_one};
use relate::{PreviewFeature, Value};

const FIXTURE: &str = "CREATE (a:Person {name: 'A'}), (b:Person {name: 'B'}), (a)-[:KNOWS]->(b)";

fn count_query(mode: relate_parser::PathMode) -> String {
    format!(
        "MATCH {} (a:Person)-[:KNOWS]-{{1,3}}(b:Person) RETURN count(*) AS c",
        mode.keyword()
    )
}

#[test]
fn simple_needs_the_opt_in_and_the_other_modes_do_not() {
    let mut c = connection();
    run(&mut c, FIXTURE);
    assert_preview_closed_on(
        &mut c,
        PreviewFeature::SimplePathMode,
        &count_query(relate_parser::PathMode::Simple),
    );
    for mode in
        relate_parser::PathMode::modes().filter(|mode| *mode != relate_parser::PathMode::Simple)
    {
        assert_eq!(
            scalar_one(&mut c, &count_query(mode)),
            Value::Int(2),
            "{mode:?}"
        );
    }
}

#[test]
fn simple_answers_under_the_opt_in() {
    let mut c = gated_connection(&[PreviewFeature::SimplePathMode]);
    run(&mut c, FIXTURE);
    assert_eq!(
        scalar_one(&mut c, &count_query(relate_parser::PathMode::Simple)),
        Value::Int(2)
    );
}
