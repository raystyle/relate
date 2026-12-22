use relate_model::folder_codec::{CheckAnswer, FolderCodec, GraphDelta};

use super::fixtures::shop;
use super::*;

fn big_people_csv(rows: usize) -> String {
    let mut csv = String::with_capacity(rows * 24);
    csv.push_str("id,name\n");
    for i in 0..rows {
        csv.push_str(&format!("p{i:05},User {i}\n"));
    }
    csv
}

#[test]
fn ten_thousand_row_csv_single_cell_check_and_encode() {
    let rows = 10_000;
    let ont = person();
    let csv = big_people_csv(rows);
    let files = [file("people.csv", &csv)];
    let instance = StructuredCodec::new();

    let decoded = decode_files_with(&instance, &files, Some(&ont)).unwrap();
    assert_eq!(decoded.nodes.len(), rows);

    let mut graph = cut(&decoded);
    let target_key = format!("people.csv#p{:05}", rows - 1);
    let target_id = id(&graph, &target_key);
    node_mut(&mut graph, &target_key)
        .props
        .insert("full".into(), str("Edited Last"));
    let written_node = graph
        .nodes
        .iter()
        .find(|n| n.id == target_id)
        .cloned()
        .unwrap();
    let delta = GraphDelta {
        nodes: vec![written_node],
        rels: Vec::new(),
        endpoints: Vec::new(),
        deleted: Vec::new(),
    };

    let need = codec(instance.check(&[], &[], &delta, Some(&ont))).unwrap();
    assert_eq!(need, CheckAnswer::Need(vec!["people.csv".into()]));
    let admit = codec(instance.check(&["people.csv".into()], &files, &delta, Some(&ont))).unwrap();
    assert_eq!(admit, CheckAnswer::Admit);

    let patch = encode_files_with(&instance, &files, &graph, Some(&ont)).unwrap();

    assert_eq!(patch.writes.len(), 1);
    assert!(patch.keys.is_empty());
    let expected = csv.replace(
        &format!("p{:05},User {}\n", rows - 1, rows - 1),
        &format!("p{:05},Edited Last\n", rows - 1),
    );
    assert_eq!(
        std::str::from_utf8(&patch.writes[0].bytes).unwrap(),
        expected
    );

    let (mappings, cached_bytes) = instance.cache_stats();
    assert_eq!(mappings, 1);
    assert!(cached_bytes >= csv.len() * 2);
}

#[test]
fn ten_thousand_row_joined_csv_skips_untouched_order_file() {
    let rows = 10_000;
    let ont = shop();
    let mut customers = String::with_capacity(rows * 24);
    customers.push_str("id,name\n");
    let mut orders = String::with_capacity(rows * 24);
    orders.push_str("id,customer,total\n");
    for i in 1..=rows {
        customers.push_str(&format!("{i},Customer {i}\n"));
        orders.push_str(&format!("o{i:05},{i},12.5\n"));
    }
    let files = [
        file("eu/customers.csv", &customers),
        file("orders.csv", &orders),
        file("products.csv", "sku,title\np-1,Pen\n"),
        file("order_items.csv", "order,sku,qty\n"),
    ];
    let instance = StructuredCodec::new();
    let decoded = decode_files_with(&instance, &files, Some(&ont)).unwrap();
    let mut graph = cut(&decoded);
    let target_key = format!("eu/customers.csv#{rows}");
    node_mut(&mut graph, &target_key)
        .props
        .insert("name".into(), str("Renamed"));

    let patch = encode_files_with(&instance, &files, &graph, Some(&ont)).unwrap();
    assert_eq!(patch.writes.len(), 1);
    assert_eq!(patch.writes[0].path, "eu/customers.csv");
}

#[test]
fn structured_codec_respects_custom_cache_byte_cap() {
    let ont = person();
    let instance = StructuredCodec::with_cache_cap(128);
    let files = [file("people.csv", &big_people_csv(200))];
    let decoded = decode_files_with(&instance, &files, Some(&ont)).unwrap();
    assert_eq!(decoded.nodes.len(), 200);
    let (mappings, total_bytes) = instance.cache_stats();
    assert_eq!(mappings, 1);
    assert_eq!(total_bytes, 0);
}
