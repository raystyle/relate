use super::*;

fn codec() -> LinesCodec {
    LinesCodec::open(&CodecSettings::default()).unwrap()
}

#[test]
fn the_codec_takes_no_settings() {
    let settings = CodecSettings(serde_json::Map::from_iter([(
        "bodies".to_string(),
        serde_json::json!([]),
    )]));
    assert_eq!(
        LinesCodec::open(&settings).unwrap_err(),
        FolderCodecError::Codec(CodecError::malformed(
            "the lines codec takes no settings, not 'bodies'"
        ))
    );
    assert_eq!(
        codec().info().refusal_point,
        relate_model::folder_codec::RefusalPoint::Commit
    );
}

fn file(path: &str, text: &str) -> FolderFile {
    FolderFile {
        path: path.to_string(),
        bytes: text.as_bytes().to_vec(),
    }
}

/// The encode graph a host hands back for an unedited decode: node ids in
/// decode order, every node carrying its key.
fn loaded(graph: &CodecGraph) -> EncodeGraph {
    let ids: BTreeMap<&str, i64> = (0..)
        .zip(&graph.nodes)
        .map(|(id, node)| (node.key.as_str(), id))
        .collect();
    EncodeGraph {
        nodes: graph
            .nodes
            .iter()
            .map(|node| EncodeNode {
                id: ids[node.key.as_str()],
                key: Some(node.key.clone()),
                labels: node.labels.clone(),
                props: node.props.clone(),
            })
            .collect(),
        rels: (100..)
            .zip(&graph.rels)
            .map(|(id, rel)| relate_model::folder_codec::EncodeRel {
                id,
                rel_type: rel.rel_type.clone(),
                start: ids[rel.start.as_str()],
                end: ids[rel.end.as_str()],
                props: rel.props.clone(),
            })
            .collect(),
    }
}

/// The node `id`, panicking naming it when absent.
fn node_mut(graph: &mut EncodeGraph, id: i64) -> &mut EncodeNode {
    graph
        .nodes
        .iter_mut()
        .find(|node| node.id == id)
        .unwrap_or_else(|| panic!("no node {id}"))
}

/// The `HAS_LINE` ending at line node `id`, panicking naming it when
/// absent.
fn line_rel_mut(graph: &mut EncodeGraph, id: i64) -> &mut relate_model::folder_codec::EncodeRel {
    graph
        .rels
        .iter_mut()
        .find(|rel| rel.end == id)
        .unwrap_or_else(|| panic!("no relationship to {id}"))
}

fn node_id(graph: &EncodeGraph, key: &str) -> i64 {
    graph
        .nodes
        .iter()
        .find(|node| node.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("no node {key}"))
        .id
}

fn text(value: &str) -> IndexMap<String, CypherValue> {
    IndexMap::from([(TEXT.to_string(), CypherValue::Str(value.to_string()))])
}

fn written(patch: &FolderPatch) -> Vec<(&str, &str)> {
    patch
        .writes
        .iter()
        .map(|file| {
            (
                file.path.as_str(),
                std::str::from_utf8(&file.bytes).unwrap(),
            )
        })
        .collect()
}

fn folder() -> Vec<FolderFile> {
    vec![file("a.txt", "alpha\n\nbeta\n"), file("sub/b.txt", "gamma")]
}

#[test]
fn select_keeps_the_visible_txt_files() {
    let offered = [
        "a.txt",
        "dir/b.txt",
        ".env",
        ".notes.txt",
        "dir/.c.txt",
        "CODEOWNERS",
        "a.txt.bak",
    ]
    .map(String::from);
    assert_eq!(
        codec().select(&offered, None).unwrap(),
        ["a.txt", "dir/b.txt"]
    );
}

#[test]
fn decode_keys_files_and_non_blank_lines() {
    let graph = decode(&folder()).unwrap();
    let keys: Vec<&str> = graph.nodes.iter().map(|node| node.key.as_str()).collect();
    assert_eq!(
        keys,
        ["a.txt", "a.txt#1", "a.txt#3", "sub/b.txt", "sub/b.txt#1"]
    );
    assert_eq!(graph.rels.len(), 3);
    assert_eq!(graph.rels[1].end, "a.txt#3");
    assert_eq!(graph.rels[1].props[ORDER], CypherValue::Int(3));
    assert_eq!(graph.nodes[2].props[TEXT], CypherValue::Str("beta".into()));
}

#[test]
fn an_unedited_graph_writes_nothing() {
    let files = folder();
    let patch = encode(&files, &loaded(&decode(&files).unwrap())).unwrap();
    assert_eq!(patch, FolderPatch::default());
}

#[test]
fn a_text_edit_rewrites_only_its_file() {
    let files = folder();
    let mut graph = loaded(&decode(&files).unwrap());
    let beta = node_id(&graph, "a.txt#3");
    node_mut(&mut graph, beta).props = text("BETA");
    let patch = encode(&files, &graph).unwrap();
    assert_eq!(written(&patch), [("a.txt", "alpha\n\nBETA\n")]);
    assert!(
        patch.deletes.is_empty() && patch.keys.is_empty(),
        "{patch:?}"
    );
}

#[test]
fn a_created_line_gets_its_key_and_a_deleted_line_leaves_a_blank() {
    let files = folder();
    let mut graph = loaded(&decode(&files).unwrap());
    let alpha = node_id(&graph, "a.txt#1");
    let a = node_id(&graph, "a.txt");
    graph.nodes.retain(|node| node.id != alpha);
    graph.rels.retain(|rel| rel.end != alpha);
    graph.nodes.push(EncodeNode {
        id: 50,
        key: None,
        labels: vec![LINE.to_string()],
        props: text("delta"),
    });
    graph.rels.push(relate_model::folder_codec::EncodeRel {
        id: 51,
        rel_type: HAS_LINE.to_string(),
        start: a,
        end: 50,
        props: IndexMap::from([(ORDER.to_string(), CypherValue::Int(5))]),
    });
    let patch = encode(&files, &graph).unwrap();
    assert_eq!(written(&patch), [("a.txt", "\n\nbeta\n\ndelta\n")]);
    assert_eq!(
        patch.keys,
        [NodeKey {
            id: 50,
            key: "a.txt#5".into()
        }]
    );

    // The written file decodes back into the encoded graph's keys.
    let reread = decode(&[patch.writes[0].clone()]).unwrap();
    let keys: Vec<&str> = reread.nodes.iter().map(|n| n.key.as_str()).collect();
    assert_eq!(keys, ["a.txt", "a.txt#3", "a.txt#5"]);
}

#[test]
fn files_are_created_renamed_and_deleted() {
    let files = folder();
    let mut graph = loaded(&decode(&files).unwrap());
    let b = node_id(&graph, "sub/b.txt");
    let b_line = node_id(&graph, "sub/b.txt#1");
    let a = node_id(&graph, "a.txt");
    graph.nodes.retain(|node| node.id != b && node.id != b_line);
    graph.rels.retain(|rel| rel.start != b);
    let renamed = node_mut(&mut graph, a);
    renamed.props[PATH] = CypherValue::Str("c.txt".into());
    graph.nodes.push(new_file(60, "new.txt"));
    let patch = encode(&files, &graph).unwrap();
    assert_eq!(
        written(&patch),
        [("c.txt", "alpha\n\nbeta\n"), ("new.txt", "")]
    );
    assert_eq!(patch.deletes, ["a.txt", "sub/b.txt"]);
    let keys: Vec<(i64, &str)> = patch
        .keys
        .iter()
        .map(|key| (key.id, key.key.as_str()))
        .collect();
    let alpha = node_id(&graph, "a.txt#1");
    let beta = node_id(&graph, "a.txt#3");
    assert_eq!(
        keys,
        [
            (a, "c.txt"),
            (alpha, "c.txt#1"),
            (beta, "c.txt#3"),
            (60, "new.txt")
        ]
    );
}

type Edit = Box<dyn Fn(&mut EncodeGraph)>;

#[test]
fn states_the_files_cannot_hold_are_unsupported() {
    let files = folder();
    let base = loaded(&decode(&files).unwrap());
    let beta = node_id(&base, "a.txt#3");
    let a = node_id(&base, "a.txt");
    let cases: Vec<(&str, Edit)> = vec![
        (
            "exactly :File or :Line",
            Box::new(|g| g.nodes[0].labels.push("Extra".into())),
        ),
        (
            "carries only 'text'",
            Box::new(move |g| {
                node_mut(g, beta)
                    .props
                    .insert("tag".into(), CypherValue::Int(1));
            }),
        ),
        (
            "not one non-blank line",
            Box::new(move |g| {
                node_mut(g, beta).props = text("a\nb");
            }),
        ),
        (
            "two lines at order 1",
            Box::new(move |g| {
                let rel = line_rel_mut(g, beta);
                rel.props[ORDER] = CypherValue::Int(1);
            }),
        ),
        (
            "has no file",
            Box::new(move |g| g.rels.retain(|r| r.end != beta)),
        ),
        (
            "only :HAS_LINE relationships, not :NEXT",
            Box::new(move |g| {
                let rel = line_rel_mut(g, beta);
                rel.rel_type = "NEXT".into();
            }),
        ),
        (
            "a :HAS_LINE runs from a :File to a :Line",
            Box::new(move |g| {
                let rel = line_rel_mut(g, beta);
                (rel.start, rel.end) = (rel.end, rel.start);
            }),
        ),
        (
            "non-hidden *.txt path",
            Box::new(move |g| {
                node_mut(g, a).props[PATH] = CypherValue::Str("../a.txt".into());
            }),
        ),
        (
            "share path 'a.txt'",
            Box::new(move |g| g.nodes.push(new_file(70, "a.txt"))),
        ),
    ];
    for (expected, edit) in cases {
        let mut graph = base.clone();
        edit(&mut graph);
        let error = encode(&files, &graph).unwrap_err();
        assert_eq!(
            error.kind,
            relate_model::folder_codec::CodecErrorKind::Unsupported
        );
        assert!(error.message.contains(expected), "{expected}: {error}");
    }
}

#[test]
fn a_file_that_is_not_utf8_is_malformed() {
    let bad = FolderFile {
        path: "bad.txt".into(),
        bytes: vec![0xff, 0xfe],
    };
    let error = decode(&[bad]).unwrap_err();
    assert_eq!(
        error.kind,
        relate_model::folder_codec::CodecErrorKind::Malformed
    );
    assert!(error.message.starts_with("bad.txt"), "{error}");
}

/// What encode could not write back is malformed at decode: a lone `\r`
/// inside a line, or a non-blank line past the order cap. A `\r\n` line
/// ending and a blank line past the cap decode.
#[test]
fn a_file_encode_could_not_write_back_is_malformed() {
    let malformed = |path: &str, text: &str| {
        let error = decode(&[file(path, text)]).unwrap_err();
        assert_eq!(
            error.kind,
            relate_model::folder_codec::CodecErrorKind::Malformed,
            "{text:?}"
        );
        error.message
    };
    assert!(malformed("cr.txt", "a\rb\n").starts_with("cr.txt:1:"));
    assert!(malformed("cr.txt", "ok\nend\r").starts_with("cr.txt:2:"));
    let past = "\n".repeat(MAX_ORDER as usize) + "late\n";
    assert_eq!(
        malformed("long.txt", &past),
        format!("long.txt: a line past line {MAX_ORDER}")
    );

    let crlf = decode(&[file("crlf.txt", "a\r\nb\r\n")]).unwrap();
    assert_eq!(crlf.nodes.len(), 3);
    let blank_tail = "x\n".to_string() + &"\n".repeat(MAX_ORDER as usize + 1);
    assert_eq!(
        decode(&[file("tail.txt", &blank_tail)])
            .unwrap()
            .nodes
            .len(),
        2
    );
}

/// The identity the child answers is the committed package's, so the
/// handshake a host checks against the manifest passes.
#[test]
fn the_identity_is_the_committed_manifests() {
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../package/extension.json")).unwrap();
    let codec = codec();
    let info = codec.info();
    assert_eq!(manifest["name"], info.name.as_str());
    assert_eq!(manifest["version"], info.version.as_str());
    assert_eq!(manifest["executable"], "lines-codec");
}

/// The delta a host hands a check over `graph` once the nodes `written`
/// were written: those nodes, every relationship at one, and the keys of
/// the relationships' other ends.
fn delta_of(graph: &EncodeGraph, written: &[i64]) -> GraphDelta {
    let nodes: Vec<EncodeNode> = graph
        .nodes
        .iter()
        .filter(|node| written.contains(&node.id))
        .cloned()
        .collect();
    let rels: Vec<EncodeRel> = graph
        .rels
        .iter()
        .filter(|rel| written.contains(&rel.start) || written.contains(&rel.end))
        .cloned()
        .collect();
    let endpoints = graph
        .nodes
        .iter()
        .filter(|node| !written.contains(&node.id))
        .filter(|node| {
            rels.iter()
                .any(|rel| rel.start == node.id || rel.end == node.id)
        })
        .map(|node| NodeKey {
            id: node.id,
            key: node.key.clone().unwrap(),
        })
        .collect();
    GraphDelta {
        nodes,
        rels,
        endpoints,
        deleted: Vec::new(),
    }
}

fn new_file(id: i64, path: &str) -> EncodeNode {
    EncodeNode {
        id,
        key: None,
        labels: vec![FILE.to_string()],
        props: IndexMap::from([(PATH.to_string(), CypherValue::Str(path.into()))]),
    }
}

fn unsupported(outcome: Result<CheckAnswer, CodecError>) -> String {
    match outcome {
        Err(CodecError {
            kind: relate_model::folder_codec::CodecErrorKind::Unsupported,
            message,
        }) => message,
        other => panic!("an unsupported refusal, got {other:?}"),
    }
}

#[test]
fn a_check_admits_a_text_edit_reading_no_file() {
    let mut graph = loaded(&decode(&folder()).unwrap());
    let beta = node_id(&graph, "a.txt#3");
    node_mut(&mut graph, beta).props = text("BETA");
    let delta = delta_of(&graph, &[beta]);
    assert_eq!(delta.endpoints[0].key, "a.txt");
    assert_eq!(check(&[], &[], &delta).unwrap(), CheckAnswer::Admit);
}

#[test]
fn a_file_taking_a_held_path_needs_it_and_refuses_when_the_folder_holds_it() {
    let files = folder();
    let mut graph = loaded(&decode(&files).unwrap());
    graph.nodes.push(new_file(70, "a.txt"));
    let delta = delta_of(&graph, &[70]);
    assert_eq!(
        check(&[], &[], &delta).unwrap(),
        CheckAnswer::Need(vec!["a.txt".into()])
    );
    let asked = ["a.txt".to_string()];
    assert_eq!(
        unsupported(check(&asked, &files[..1], &delta)),
        "two :File nodes share path 'a.txt'"
    );
    assert_eq!(check(&asked, &[], &delta).unwrap(), CheckAnswer::Admit);

    let a = node_id(&graph, "a.txt");
    let mut delta = delta_of(&graph, &[70]);
    delta.deleted.push(NodeKey {
        id: a,
        key: "a.txt".into(),
    });
    assert_eq!(
        check(&[], &[], &delta).unwrap(),
        CheckAnswer::Admit,
        "a deleted file frees its path"
    );
}

#[test]
fn a_check_refuses_what_encode_refuses_within_the_delta() {
    let files = folder();
    let base = loaded(&decode(&files).unwrap());
    let a = node_id(&base, "a.txt");
    let alpha = node_id(&base, "a.txt#1");
    let beta = node_id(&base, "a.txt#3");

    let mut twins = base.clone();
    twins
        .nodes
        .extend([new_file(70, "x.txt"), new_file(71, "x.txt")]);
    assert_eq!(
        unsupported(check(&[], &[], &delta_of(&twins, &[70, 71]))),
        "two :File nodes share path 'x.txt'"
    );

    let mut orphan = base.clone();
    orphan.rels.retain(|rel| rel.end != alpha);
    assert_eq!(
        unsupported(check(&[], &[], &delta_of(&orphan, &[a, alpha]))),
        format!("the :Line {alpha} has no file")
    );

    let mut stacked = base.clone();
    line_rel_mut(&mut stacked, beta).props[ORDER] = CypherValue::Int(1);
    assert_eq!(
        unsupported(check(&[], &[], &delta_of(&stacked, &[a, alpha, beta]))),
        "a.txt: two lines at order 1"
    );

    let mut relabeled = base.clone();
    node_mut(&mut relabeled, beta).labels = vec!["Note".into()];
    assert!(unsupported(check(&[], &[], &delta_of(&relabeled, &[beta])))
        .starts_with("a node must be exactly :File or :Line"));
}

/// A key reads back as what decode keyed: a line's key is its file's path
/// and order, a file's its path — and nothing else parses.
#[test]
fn parse_key_inverts_the_keys_decode_gives() {
    let graph = decode(&folder()).unwrap();
    for node in &graph.nodes {
        match (node.labels[0].as_str(), parse_key(&node.key)) {
            (FILE, Some(End::File(path))) => assert_eq!(path, node.key),
            (LINE, Some(End::Line)) => {}
            (label, _) => panic!("{label} {} did not parse as itself", node.key),
        }
    }
    assert!(matches!(parse_key("a#1.txt"), Some(End::File("a#1.txt"))));
    assert!(matches!(parse_key("a#b.txt#2"), Some(End::Line)));
    for foreign in ["a.md", "a.txt#0", "a.txt#+1", "a.txt#x", ".a.txt", "a.txt#"] {
        assert!(parse_key(foreign).is_none(), "{foreign}");
    }
}

/// An end outside the delta whose key no file or line spells is the
/// host's malformed delta, never guessed into a line.
#[test]
fn a_foreign_endpoint_key_is_malformed() {
    let mut graph = loaded(&decode(&folder()).unwrap());
    let beta = node_id(&graph, "a.txt#3");
    node_mut(&mut graph, beta).props = text("BETA");
    let mut delta = delta_of(&graph, &[beta]);
    delta.endpoints[0].key = "a.md".into();
    let refused = check(&[], &[], &delta).unwrap_err();
    assert_eq!(
        refused.kind,
        relate_model::folder_codec::CodecErrorKind::Malformed,
        "{refused:?}"
    );
}

/// An order past the cap is refused at check — before encode would render
/// a file of that many lines — and at encode.
#[test]
fn a_line_order_past_the_cap_is_refused() {
    let mut graph = loaded(&decode(&folder()).unwrap());
    let beta = node_id(&graph, "a.txt#3");
    line_rel_mut(&mut graph, beta).props[ORDER] = CypherValue::Int(MAX_ORDER + 1);
    let refused = unsupported(check(&[], &[], &delta_of(&graph, &[beta])));
    assert!(refused.contains("from 1 to 1000000"), "{refused}");
    assert!(encode(&folder(), &graph).is_err());

    line_rel_mut(&mut graph, beta).props[ORDER] = CypherValue::Int(MAX_ORDER);
    assert_eq!(
        check(&[], &[], &delta_of(&graph, &[beta])).unwrap(),
        CheckAnswer::Admit
    );
}

/// Each round asks for the taken-over paths not asked for yet; a later
/// round that still lacks one asks again, never admits on a folder read
/// that skipped it.
#[test]
fn a_check_asks_for_every_taken_over_path_not_yet_asked() {
    let files = folder();
    let mut graph = loaded(&decode(&files).unwrap());
    graph
        .nodes
        .extend([new_file(70, "a.txt"), new_file(71, "sub/b.txt")]);
    let delta = delta_of(&graph, &[70, 71]);
    assert_eq!(
        check(&[], &[], &delta).unwrap(),
        CheckAnswer::Need(vec!["a.txt".into(), "sub/b.txt".into()])
    );
    let partly = ["a.txt".to_string()];
    assert_eq!(
        check(&partly, &[], &delta).unwrap(),
        CheckAnswer::Need(vec!["sub/b.txt".into()])
    );
    let asked = ["a.txt".to_string(), "sub/b.txt".to_string()];
    assert_eq!(
        unsupported(check(&asked, &files, &delta)),
        "two :File nodes share path 'a.txt'"
    );
    assert_eq!(check(&asked, &[], &delta).unwrap(), CheckAnswer::Admit);
}
