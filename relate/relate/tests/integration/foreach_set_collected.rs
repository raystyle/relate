//! `FOREACH … SET` over a collected list writes every element, matching the
//! `UNWIND … SET` spelling of the same write.

use crate::common;

use common::fixtures::connection;
use common::rows::{first_column_ints, run};

#[test]
fn a_foreach_over_a_collected_list_sets_every_node_like_unwind() {
    let mut c = connection();
    run(&mut c, "UNWIND range(0, 2999) AS i CREATE (:T {id: i})");
    run(
        &mut c,
        "MATCH (t:T) WITH collect(t) AS ts FOREACH (t IN ts | SET t.j = t.id * 2)",
    );
    run(
        &mut c,
        "MATCH (t:T) WITH collect(t) AS ts UNWIND ts AS t SET t.k = t.id * 2",
    );
    let counts = first_column_ints(&run(
        &mut c,
        "MATCH (t:T) WHERE t.j = t.id * 2 AND t.k = t.j RETURN count(*) AS c",
    ));
    assert_eq!(counts, vec![3000]);
}
