//! The commit check: the files a delta touches are needed in one round,
//! and the delta laid over them is admitted or refused.

use relate_model::folder_codec::{CheckAnswer, GraphDelta, NodeKey};

use super::fixtures::{compose_and_npm, files as docs, shop, shop_files, ITEMS, ORDERS, PKG};
use super::*;

/// What the edited graph leaves of the `written` nodes, as the host hands it.
fn delta(after: &EncodeGraph, written: &[i64], deleted: &[(i64, &str)]) -> GraphDelta {
    let key = |id: i64| {
        let node = after.nodes.iter().find(|n| n.id == id).unwrap();
        node.key.clone().unwrap()
    };
    let rels: Vec<EncodeRel> = after
        .rels
        .iter()
        .filter(|r| written.contains(&r.start) || written.contains(&r.end))
        .cloned()
        .collect();
    let mut endpoints: Vec<NodeKey> = Vec::new();
    for id in rels.iter().flat_map(|r| [r.start, r.end]) {
        if !written.contains(&id) && !endpoints.iter().any(|e| e.id == id) {
            endpoints.push(NodeKey { id, key: key(id) });
        }
    }
    GraphDelta {
        nodes: after
            .nodes
            .iter()
            .filter(|n| written.contains(&n.id))
            .cloned()
            .collect(),
        rels,
        endpoints,
        deleted: deleted
            .iter()
            .map(|(id, key)| NodeKey {
                id: *id,
                key: key.to_string(),
            })
            .collect(),
    }
}

/// The paths the first call needs, and the answer once the host hands them.
fn judged(
    files: &[FolderFile],
    ontology: &CodecOntology,
    delta: &GraphDelta,
) -> (Vec<String>, Result<CheckAnswer, CodecError>) {
    let paths = match check_delta(&[], &[], delta, Some(ontology)) {
        Ok(CheckAnswer::Need(paths)) => paths,
        first => return (Vec::new(), first),
    };
    let held: Vec<FolderFile> = files
        .iter()
        .filter(|f| paths.contains(&f.path))
        .cloned()
        .collect();
    let answer = check_delta(&paths, &held, delta, Some(ontology));
    (paths, answer)
}

fn edited(
    files: &[FolderFile],
    ontology: &CodecOntology,
    edit: impl FnOnce(&mut EncodeGraph) -> Vec<i64>,
) -> (EncodeGraph, Vec<i64>) {
    let mut graph = cut(&decode(files, ontology));
    let written = edit(&mut graph);
    (graph, written)
}

#[test]
fn the_codec_refuses_at_commit() {
    assert_eq!(
        crate::info().refusal_point,
        relate_model::folder_codec::RefusalPoint::Commit
    );
}

#[test]
fn an_expressible_delta_needs_its_files_once_and_is_admitted() {
    let files = shop_files(ORDERS, ITEMS);
    let (graph, written) = edited(&files, &shop(), |g| {
        let (order, ink) = (id(g, "orders.csv#0013"), id(g, "products.csv#p-2"));
        node_mut(g, "products.csv#p-2")
            .props
            .insert("title".into(), str("Blue ink"));
        add_rel(g, "CONTAINS", order, ink, &[("qty", CypherValue::Int(2))]);
        vec![order, ink]
    });
    let (paths, answer) = judged(&files, &shop(), &delta(&graph, &written, &[]));
    assert_eq!(paths, ["order_items.csv", "orders.csv", "products.csv"]);
    assert_eq!(answer.unwrap(), CheckAnswer::Admit);
}

#[test]
fn a_deleted_node_is_gone_from_the_files_it_touches() {
    let files = shop_files(ORDERS, ITEMS);
    let mut gone = 0;
    let (graph, written) = edited(&files, &shop(), |g| {
        gone = id(g, "orders.csv#0014");
        let ends = vec![id(g, "eu/customers.csv#2"), id(g, "products.csv#p-2"), gone];
        remove_node(g, "orders.csv#0014");
        ends
    });
    let (paths, answer) = judged(
        &files,
        &shop(),
        &delta(&graph, &written, &[(gone, "orders.csv#0014")]),
    );
    assert_eq!(
        paths,
        [
            "eu/customers.csv",
            "order_items.csv",
            "orders.csv",
            "products.csv"
        ]
    );
    assert_eq!(answer.unwrap(), CheckAnswer::Admit);
}

#[test]
fn a_new_node_of_an_unmapped_label_refuses_before_any_file_is_read() {
    let files = shop_files(ORDERS, ITEMS);
    let (graph, written) = edited(&files, &shop(), |g| {
        vec![add_node(g, "Ghost", &[("id", str("x"))])]
    });
    let (paths, answer) = judged(&files, &shop(), &delta(&graph, &written, &[]));
    assert!(paths.is_empty());
    unsupported(answer, "a new :Ghost node has no NODE mapping");
}

#[test]
fn a_duplicate_key_refuses_at_commit() {
    let files = shop_files(ORDERS, ITEMS);
    let (graph, written) = edited(&files, &shop(), |g| {
        vec![add_node(
            g,
            "Product",
            &[("sku", str("p-1")), ("title", str("Twin"))],
        )]
    });
    let (paths, answer) = judged(&files, &shop(), &delta(&graph, &written, &[]));
    assert_eq!(paths, ["products.csv"]);
    unsupported(answer, "keys node 'products.csv#p-1'");
}

#[test]
fn an_unmapped_property_refuses_at_commit() {
    let files = shop_files(ORDERS, ITEMS);
    let (graph, written) = edited(&files, &shop(), |g| {
        node_mut(g, "products.csv#p-1")
            .props
            .insert("colour".into(), str("red"));
        vec![id(g, "products.csv#p-1")]
    });
    let (_, answer) = judged(&files, &shop(), &delta(&graph, &written, &[]));
    unsupported(answer, "property 'colour' is not mapped");
}

#[test]
fn a_new_row_in_a_wildcard_table_naming_no_file_refuses() {
    let mut files = shop_files(ORDERS, ITEMS);
    files.push(file("us/customers.csv", "id,name\n7,Eve\n"));
    let (graph, written) = edited(&files, &shop(), |g| {
        node_mut(g, "eu/customers.csv#1")
            .props
            .insert("name".into(), str("Ada L."));
        vec![
            id(g, "eu/customers.csv#1"),
            add_node(g, "Customer", &[("id", CypherValue::Int(9))]),
        ]
    });
    let (paths, answer) = judged(&files, &shop(), &delta(&graph, &written, &[]));
    assert!(paths.is_empty());
    unsupported(
        answer,
        "a new :Customer node has no file to go in: table 'customers' reads its files by a \
         wildcard glob and the node names none",
    );
    let patch = encode_files(&files, &graph, Some(&shop()));
    unsupported(patch, "has no file to go in: the table reads 2 files");
}

/// People in `people.csv` and `KNOWS` rows in the table `knows` reads by `files`.
fn people(files: &str) -> CodecOntology {
    let cols = |names: &[&str]| -> Value { names.iter().map(|n| json!({"name": n})).collect() };
    ontology(
        json!({"person": {"labels": {"identifier": "Person"},
            "properties": {"id": {"type": "INTEGER"}, "name": {"type": "STRING"}}}}),
        json!({"knows": {"type": "KNOWS", "from": {"node": "person"}, "to": {"node": "person"},
            "properties": {"file": {"type": "STRING"}}}}),
        json!({
            "people.csv": {"source": "local", "columns": cols(&["id", "name"])},
            "knows": {"source": "local",
                "columns": [{"name": "a"}, {"name": "b"},
                    {"name": "file", "custom": {"relate": {"path": "$file"}}}],
                "custom": {"relate": {"files": files}}}
        }),
        json!([
            {"type": "NODE", "node": "person", "table": "people.csv", "identifying_properties": ["id"],
                "properties": {"id": {"column": "id"}, "name": {"column": "name"}}},
            {"type": "RELATIONSHIP", "relationship": "knows", "table": "knows",
                "from_node_identifier": [{"node_property": "id", "relationship_column": "a"}],
                "to_node_identifier": [{"node_property": "id", "relationship_column": "b"}]}
        ]),
    )
}

const PEOPLE: &str = "id,name\n1,Ada\n2,Alan\n3,Grace\n";

fn knows_split() -> Vec<FolderFile> {
    vec![
        file("people.csv", PEOPLE),
        file("knows/a.csv", "a,b\n1,2\n"),
        file("knows/b.csv", "a,b\n2,3\n"),
    ]
}

/// Ada knows Grace, from `knows` set on the new relationship.
fn ada_knows_grace(
    files: &[FolderFile],
    ontology: &CodecOntology,
    knows: &[(&str, CypherValue)],
) -> (EncodeGraph, Vec<i64>) {
    edited(files, ontology, |g| {
        let (ada, grace) = (id(g, "people.csv#1"), id(g, "people.csv#3"));
        add_rel(g, "KNOWS", ada, grace, knows);
        vec![ada, grace]
    })
}

#[test]
fn a_relationship_in_a_wildcard_join_table_naming_no_file_refuses() {
    let (files, mapped) = (knows_split(), people("knows/*.csv"));
    let (graph, written) = ada_knows_grace(&files, &mapped, &[]);
    let (paths, answer) = judged(&files, &mapped, &delta(&graph, &written, &[]));
    assert!(paths.is_empty());
    unsupported(
        answer,
        "a :KNOWS relationship has no file to go in: table 'knows' reads its files by a \
         wildcard glob and the relationship names none",
    );
    let patch = encode_files(&files, &graph, Some(&mapped));
    unsupported(patch, "has no file to go in: the table reads 2 files");

    let (graph, written) = edited(&files, &mapped, |g| {
        node_mut(g, "people.csv#1")
            .props
            .insert("name".into(), str("Ada L."));
        vec![id(g, "people.csv#1")]
    });
    let (paths, answer) = judged(&files, &mapped, &delta(&graph, &written, &[]));
    assert!(
        paths.is_empty(),
        "no file the check reads holds Ada's KNOWS rows"
    );
    unsupported(answer, "a :KNOWS relationship has no file to go in");
}

#[test]
fn a_relationship_in_a_one_file_join_table_is_admitted() {
    let files = vec![
        file("people.csv", PEOPLE),
        file("knows.csv", "a,b\n1,2\n2,3\n"),
    ];
    let mapped = people("knows.csv");
    let (graph, written) = ada_knows_grace(&files, &mapped, &[]);
    let (paths, answer) = judged(&files, &mapped, &delta(&graph, &written, &[]));
    assert_eq!(paths, ["knows.csv", "people.csv"]);
    assert_eq!(answer.unwrap(), CheckAnswer::Admit);
}

#[test]
fn a_relationship_naming_its_file_needs_that_file() {
    let mut mapped = people("knows/*.csv");
    mapped.0["extensions"]["data_source_mappings"]["default"][1]["properties"] =
        json!({"file": {"column": "file"}});
    let files = knows_split();
    let (graph, written) = ada_knows_grace(&files, &mapped, &[("file", str("knows/b.csv"))]);
    let (paths, answer) = judged(&files, &mapped, &delta(&graph, &written, &[]));
    assert_eq!(paths, ["knows/a.csv", "knows/b.csv", "people.csv"]);
    assert_eq!(answer.unwrap(), CheckAnswer::Admit);
    let patch = encode_files(&files, &graph, Some(&mapped)).unwrap();
    assert_eq!(patch.writes, [file("knows/b.csv", "a,b\n2,3\n1,3\n")]);

    let (graph, written) = ada_knows_grace(&files, &mapped, &[]);
    let (paths, answer) = judged(&files, &mapped, &delta(&graph, &written, &[]));
    assert!(paths.is_empty());
    unsupported(answer, "a :KNOWS relationship has no file to go in");
}

#[test]
fn a_file_value_that_names_no_file_the_table_reads_refuses() {
    let mut mapped = people("knows/*.csv");
    mapped.0["extensions"]["data_source_mappings"]["default"][1]["properties"] =
        json!({"file": {"column": "file"}});
    mapped.0["relationships"]["knows"]["properties"]["file"] = json!({"type": "ANY"});
    let files = knows_split();
    for (file, needle) in [
        (
            CypherValue::Int(3),
            "a :KNOWS relationship: column 'file' reads $file and takes a path, not INTEGER",
        ),
        (
            str("people.csv"),
            "a :KNOWS relationship: column 'file' names the file 'people.csv', which table 'knows' does not read",
        ),
    ] {
        let (graph, written) = ada_knows_grace(&files, &mapped, &[("file", file)]);
        let (paths, answer) = judged(&files, &mapped, &delta(&graph, &written, &[]));
        assert!(paths.is_empty());
        unsupported(answer, needle);
    }
    let (graph, _) = ada_knows_grace(&files, &mapped, &[("file", CypherValue::Int(3))]);
    unsupported(
        encode_files(&files, &graph, Some(&mapped)),
        "a new row of table 'knows': column 'file' reads $file and takes a path, not INTEGER",
    );
    unsupported(
        change(&files, &mapped, |g| {
            let rel = g.rels.iter_mut().find(|r| r.rel_type == "KNOWS").unwrap();
            rel.props.insert("file".into(), str("knows/b.csv"));
        }),
        "knows/a.csv:2 column 'file': $file is the row's place, which an edit does not move",
    );
}

#[test]
fn only_the_maps_a_relationships_ends_fit_decide_its_file() {
    let mut mapped = people("knows.csv");
    mapped.0["nodes"]["company"] = json!({"labels": {"identifier": "Company"},
        "properties": {"id": {"type": "STRING"}}});
    mapped.0["relationships"]["partners"] =
        json!({"type": "KNOWS", "from": {"node": "company"}, "to": {"node": "company"}});
    let tables = &mut mapped.0["extensions"]["data_source_tables"];
    tables["companies.csv"] = json!({"source": "local", "columns": [{"name": "id"}]});
    tables["partners"] = json!({"source": "local", "columns": [{"name": "a"}, {"name": "b"}],
        "custom": {"relate": {"files": "partners/*.csv"}}});
    let maps = mapped.0["extensions"]["data_source_mappings"]["default"]
        .as_array_mut()
        .unwrap();
    maps.push(
        json!({"type": "NODE", "node": "company", "table": "companies.csv",
        "identifying_properties": ["id"], "properties": {"id": {"column": "id"}}}),
    );
    maps.push(
        json!({"type": "RELATIONSHIP", "relationship": "partners", "table": "partners",
        "from_node_identifier": [{"node_property": "id", "relationship_column": "a"}],
        "to_node_identifier": [{"node_property": "id", "relationship_column": "b"}]}),
    );
    let files = vec![
        file("people.csv", PEOPLE),
        file("knows.csv", "a,b\n1,2\n2,3\n"),
        file("companies.csv", "id\nacme\nglobex\ninitech\n"),
        file("partners/a.csv", "a,b\nacme,globex\n"),
        file("partners/b.csv", "a,b\nglobex,initech\n"),
    ];

    let (graph, written) = ada_knows_grace(&files, &mapped, &[]);
    let (paths, answer) = judged(&files, &mapped, &delta(&graph, &written, &[]));
    assert_eq!(paths, ["knows.csv", "people.csv"]);
    assert_eq!(answer.unwrap(), CheckAnswer::Admit);
    encode_files(&files, &graph, Some(&mapped)).unwrap();

    let (graph, written) = edited(&files, &mapped, |g| {
        node_mut(g, "people.csv#1")
            .props
            .insert("name".into(), str("Ada L."));
        vec![id(g, "people.csv#1")]
    });
    let (paths, answer) = judged(&files, &mapped, &delta(&graph, &written, &[]));
    assert_eq!(paths, ["knows.csv", "people.csv"], "Alan is an endpoint");
    assert_eq!(answer.unwrap(), CheckAnswer::Admit);

    let (graph, written) = edited(&files, &mapped, |g| {
        let (acme, initech) = (id(g, "companies.csv#acme"), id(g, "companies.csv#initech"));
        add_rel(g, "KNOWS", acme, initech, &[]);
        vec![acme, initech]
    });
    let (paths, answer) = judged(&files, &mapped, &delta(&graph, &written, &[]));
    assert!(paths.is_empty());
    unsupported(
        answer,
        "a :KNOWS relationship has no file to go in: table 'partners'",
    );
}

#[test]
fn a_new_row_whose_literal_file_is_absent_refuses() {
    let mut mapped = shop();
    mapped.0["extensions"]["data_source_tables"]["customers"]["custom"] =
        json!({"relate": {"files": "customers.csv"}});
    let files = shop_files(ORDERS, ITEMS);
    let (graph, written) = edited(&files, &shop(), |g| {
        vec![add_node(g, "Customer", &[("id", CypherValue::Int(9))])]
    });
    let (paths, answer) = judged(&files, &mapped, &delta(&graph, &written, &[]));
    assert_eq!(paths, ["customers.csv"]);
    unsupported(
        answer,
        "a new row of table 'customers' goes in 'customers.csv', which is not among the files read",
    );
}

#[test]
fn a_foreign_key_to_an_unread_file_is_kept_beside_its_mapped_column() {
    let mut mapped = shop();
    mapped.0["nodes"]["order"]["properties"]["customer"] = json!({"type": "INTEGER"});
    mapped.0["extensions"]["data_source_mappings"]["default"][1]["properties"]["customer"] =
        json!({"column": "customer"});
    let files = shop_files(ORDERS, ITEMS);
    let (graph, written) = edited(&files, &mapped, |g| {
        node_mut(g, "products.csv#p-1")
            .props
            .insert("title".into(), str("Quill"));
        vec![id(g, "products.csv#p-1")]
    });
    let (paths, answer) = judged(&files, &mapped, &delta(&graph, &written, &[]));
    assert_eq!(paths, ["order_items.csv", "orders.csv", "products.csv"]);
    assert_eq!(answer.unwrap(), CheckAnswer::Admit);
}

#[test]
fn a_new_document_row_goes_in_the_file_it_names() {
    let mut mapped = compose_and_npm();
    mapped.0["nodes"]["dependency"]["properties"]["package"] = json!({"type": "STRING"});
    mapped.0["extensions"]["data_source_mappings"]["default"][3]["properties"]["package"] =
        json!({"column": "package"});
    let files = docs();
    let new_dependency = |pairs: &[(&str, CypherValue)]| {
        let pairs = pairs.to_vec();
        edited(&files, &mapped, move |g| {
            let pkg = id(g, PKG);
            let dependency = add_node(g, "Dependency", &pairs);
            add_rel(g, "REQUIRES", pkg, dependency, &[]);
            vec![pkg, dependency]
        })
    };
    let (graph, written) = new_dependency(&[
        ("package", str("web/package.json")),
        ("name", str("zod")),
        ("range", str("^3.23.8")),
    ]);
    let (paths, answer) = judged(&files, &mapped, &delta(&graph, &written, &[]));
    assert_eq!(paths, ["web/package.json"]);
    assert_eq!(answer.unwrap(), CheckAnswer::Admit);
    let (graph, written) = new_dependency(&[("name", str("zod")), ("range", str("^3.23.8"))]);
    let (_, answer) = judged(&files, &mapped, &delta(&graph, &written, &[]));
    unsupported(
        answer,
        "a new :Dependency node has no file to go in: table 'deps' reads its files by a wildcard glob",
    );
    let (graph, written) =
        new_dependency(&[("package", str("api/deps.json")), ("name", str("zod"))]);
    let (_, answer) = judged(&files, &mapped, &delta(&graph, &written, &[]));
    unsupported(
        answer,
        "a new :Dependency node: column 'package' names the file 'api/deps.json', which table 'deps' does not read",
    );
}

#[test]
fn check_refuses_cross_file_elsewhere_resolution() {
    let mut single_customer_ont = shop();
    single_customer_ont.0["extensions"]["data_source_tables"]["customers"]["custom"] =
        json!({"relate": {"files": "eu/customers.csv"}});
    let part_files = [
        file("eu/customers.csv", "id,name\n1,Ada\n"),
        file("orders.csv", "id,customer,total\n0012,1,9.5\n0099,9,4.0\n"),
    ];
    let delta = GraphDelta {
        nodes: vec![EncodeNode {
            id: 500,
            key: None,
            labels: vec!["Customer".into()],
            props: props(&[("id", CypherValue::Int(9)), ("name", str("Nine"))]),
        }],
        rels: Vec::new(),
        endpoints: Vec::new(),
        deleted: Vec::new(),
    };
    let answer = check_delta(
        &["eu/customers.csv".into(), "orders.csv".into()],
        &part_files,
        &delta,
        Some(&single_customer_ont),
    );
    unsupported(
        answer,
        "the edited files do not read back as the graph: (eu/customers.csv#9)-[:PLACED]->(orders.csv#0099) appears",
    );
}

#[test]
fn check_delta_admits_subset_with_endpoints_and_rels() {
    let ont = shop();
    let files = shop_files(ORDERS, ITEMS);
    let decoded = decode(&files, &ont);
    let graph = cut(&decoded);
    let o12 = id(&graph, "orders.csv#0012");
    let p1 = id(&graph, "products.csv#p-1");
    let delta = GraphDelta {
        nodes: vec![graph.nodes.iter().find(|n| n.id == p1).cloned().unwrap()],
        rels: graph
            .rels
            .iter()
            .filter(|r| r.start == p1 || r.end == p1)
            .cloned()
            .collect(),
        endpoints: vec![NodeKey {
            id: o12,
            key: "orders.csv#0012".into(),
        }],
        deleted: Vec::new(),
    };
    let (paths, answer) = judged(&files, &ont, &delta);
    assert!(!paths.is_empty());
    assert_eq!(answer.unwrap(), CheckAnswer::Admit);
}
