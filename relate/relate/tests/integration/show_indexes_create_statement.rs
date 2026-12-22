//! Regression test: `SHOW INDEXES`' `createStatement` for LOOKUP indexes
//! renders the `ON EACH` form (Neo4j CE) instead of broken label/property
//! syntax.

use crate::common;

use common::fixtures::connection;
use common::values::string;

#[test]
fn lookup_index_create_statement_renders_the_each_form() {
    let mut conn = connection();
    let result = conn
        .query(
            "SHOW INDEXES YIELD name, createStatement RETURN name, createStatement ORDER BY name",
        )
        .unwrap();
    assert_eq!(
        result.rows,
        vec![
            vec![
                string("index_1b9dcc97"),
                string("CREATE LOOKUP INDEX `index_1b9dcc97` FOR ()-[r]-() ON EACH type(r)"),
            ],
            vec![
                string("index_460996c0"),
                string("CREATE LOOKUP INDEX `index_460996c0` FOR (n) ON EACH labels(n)"),
            ],
        ]
    );
}
