//! A quantified group predicate over a later-declared name is decided
//! against that name's final binding, per iteration
//! (`relate_ir::qpp_predicate_split`): the order machinery — reversal and
//! the junction split — leaves such a path to the GPM walker, exactly as
//! it leaves a group whose predicates read only their own names.

use std::collections::HashSet;

use super::*;

const GROUP_OVER_LATER_NAME: &str =
    "MATCH (x)((a)-[e]->(b) WHERE a.h > u.h)+ (u) RETURN count(*) AS c";
const GROUP_OVER_OWN_NAMES: &str =
    "MATCH (x)((a)-[e]->(b) WHERE a.h > b.h)+ (u) RETURN count(*) AS c";

#[test]
fn a_deferred_group_path_is_never_reversed() {
    for cypher in [GROUP_OVER_LATER_NAME, GROUP_OVER_OWN_NAMES] {
        with_leading_match(cypher, |path, _| {
            assert!(!can_reverse_path(path, &unbound), "{cypher}");
        });
    }
}

#[test]
fn a_deferred_group_leg_declines_the_junction_split() {
    let none = HashSet::new();
    let defers = |cypher: &str| {
        with_leading_match(cypher, |path, _| {
            junction_legs_have_cross_inline_refs(path, path, &none, &none)
        })
    };
    assert!(defers(GROUP_OVER_LATER_NAME));
    assert!(!defers(GROUP_OVER_OWN_NAMES));
}
