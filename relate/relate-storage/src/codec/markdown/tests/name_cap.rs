//! The ADR-0875 name-bound suite: the checkpoint's derive crossing
//! reserves the file suffix and the host's atomic temp-name suffix
//! against the filesystem component cap, and the plan holds the whole
//! composed path under the folder path budget.

use super::*;

#[test]
fn an_over_long_key_value_refuses_at_the_plan_with_the_remedy() {
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Markdown).unwrap();
    let graph = single_node_graph(
        vec!["Person".to_string()],
        props(&[("name", string(&"a".repeat(216)))]),
    );
    refused_key_choice_at_the_plan(&store, &graph, "Person", "filesystem component cap");
}

#[test]
fn a_nested_name_reserves_the_suffix_on_its_final_segment_only() {
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Markdown).unwrap();
    let over = single_node_graph(
        vec!["Person".to_string()],
        props(&[("name", string(&format!("ok/{}", "a".repeat(216))))]),
    );
    refused_key_choice_at_the_plan(&store, &over, "Person", "filesystem component cap");

    let fits = single_node_graph(
        vec!["Person".to_string()],
        props(&[("name", string(&format!("ok/{}", "a".repeat(215))))]),
    );
    committed_at_the_plan(&store, &fits, &format!("Person/ok/{}.md", "a".repeat(215)));
}

#[test]
fn the_stem_reservation_boundary_is_the_component_cap() {
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Markdown).unwrap();
    let graph = single_node_graph(
        vec!["Person".to_string()],
        props(&[("name", string(&"a".repeat(215)))]),
    );
    committed_at_the_plan(&store, &graph, &format!("Person/{}.md", "a".repeat(215)));
}

#[test]
fn a_deeply_nested_name_refuses_at_the_plan_under_the_path_budget() {
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Markdown).unwrap();
    let deep = single_node_graph(
        vec!["Person".to_string()],
        props(&[("name", string(&format!("{}end", "ab/".repeat(300))))]),
    );
    refused_key_choice_at_the_plan(&store, &deep, "Person", "vault path budget");

    let fits = single_node_graph(
        vec!["Person".to_string()],
        props(&[("name", string(&format!("{}c", "ab/".repeat(165))))]),
    );
    committed_at_the_plan(&store, &fits, &format!("Person/{}c.md", "ab/".repeat(165)));
}
