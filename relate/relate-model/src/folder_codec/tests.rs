use super::*;
use serde::de::DeserializeOwned;
use serde_json::json;

fn round_trip<T: Serialize + DeserializeOwned + PartialEq + fmt::Debug>(value: &T) {
    let json = serde_json::to_string(value).unwrap();
    assert_eq!(&serde_json::from_str::<T>(&json).unwrap(), value, "{json}");
}

fn props() -> IndexMap<String, CypherValue> {
    IndexMap::from([
        ("name".to_string(), CypherValue::Str("build".into())),
        ("n".to_string(), CypherValue::Int(3)),
        ("ratio".to_string(), CypherValue::Float(1.0)),
        (
            "tags".to_string(),
            CypherValue::List(vec![CypherValue::Str("a".into()), CypherValue::Bool(true)]),
        ),
    ])
}

#[test]
fn folder_file_bytes_are_base64_and_lossless() {
    let file = FolderFile {
        path: "dir/a.txt".into(),
        bytes: vec![0, 159, 146, 150, b'\n', 255],
    };
    assert_eq!(
        serde_json::to_value(&file).unwrap(),
        json!({"path": "dir/a.txt", "bytes": "AJ+Slgr/"})
    );
    round_trip(&file);
    let refused = serde_json::from_value::<FolderFile>(json!({"path": "a", "bytes": "!!"}));
    assert!(refused.is_err());
}

#[test]
fn decoded_graph_round_trips_with_typed_props() {
    let graph = CodecGraph {
        nodes: vec![CodecNode {
            key: "docker-compose.yml#services.web".into(),
            labels: vec!["Service".into()],
            props: props(),
        }],
        rels: vec![CodecRel {
            rel_type: "DEPENDS_ON".into(),
            start: "docker-compose.yml#services.web".into(),
            end: "docker-compose.yml#services.db".into(),
            props: IndexMap::new(),
        }],
    };
    let json = serde_json::to_value(&graph).unwrap();
    assert_eq!(json["rels"][0]["type"], json!("DEPENDS_ON"));
    assert_eq!(json["nodes"][0]["props"]["ratio"], json!(1.0));
    round_trip(&graph);
    let back: CodecGraph = serde_json::from_value(json).unwrap();
    assert!(matches!(
        back.nodes[0].props["ratio"],
        CypherValue::Float(_)
    ));
}

#[test]
fn encode_graph_round_trips_keyed_and_keyless_nodes() {
    let graph = EncodeGraph {
        nodes: vec![
            EncodeNode {
                id: 0,
                key: Some("a.txt".into()),
                labels: vec!["File".into()],
                props: props(),
            },
            EncodeNode {
                id: 7,
                key: None,
                labels: vec!["Line".into()],
                props: IndexMap::new(),
            },
        ],
        rels: vec![EncodeRel {
            id: 2,
            rel_type: "HAS_LINE".into(),
            start: 0,
            end: 7,
            props: IndexMap::new(),
        }],
    };
    assert_eq!(
        serde_json::to_value(&graph).unwrap()["nodes"][1]["key"],
        json!(null)
    );
    round_trip(&graph);
}

#[test]
fn folder_patch_and_codec_error_round_trip() {
    round_trip(&FolderPatch {
        writes: vec![FolderFile {
            path: "a.txt".into(),
            bytes: b"alpha\n".to_vec(),
        }],
        deletes: vec!["b.txt".into()],
        keys: vec![NodeKey {
            id: 7,
            key: "a.txt#2".into(),
        }],
    });
    let error = CodecError::unsupported("a.txt: a line cannot carry two labels");
    assert_eq!(
        serde_json::to_value(&error).unwrap(),
        json!({"kind": "unsupported", "message": "a.txt: a line cannot carry two labels"})
    );
    assert_eq!(
        error.to_string(),
        "unsupported: a.txt: a line cannot carry two labels"
    );
    round_trip(&error);
    round_trip(&CodecError::malformed("x"));
}

#[test]
fn a_folder_codec_error_keeps_the_refusal_kind() {
    let refusal = FolderCodecError::from(CodecError::malformed("a.txt: line 3"));
    assert_eq!(
        refusal,
        FolderCodecError::Codec(CodecError::malformed("a.txt: line 3"))
    );
    assert_eq!(refusal.to_string(), "malformed: a.txt: line 3");
    let transport = FolderCodecError::Transport("the codec ended".into());
    assert_eq!(transport.to_string(), "the codec ended");
}

#[test]
fn refusal_point_spells_lowercase_and_defaults_to_commit() {
    assert_eq!(RefusalPoint::default(), RefusalPoint::Commit);
    for (point, text) in [
        (RefusalPoint::Total, "total"),
        (RefusalPoint::Checkpoint, "checkpoint"),
        (RefusalPoint::Commit, "commit"),
    ] {
        assert_eq!(serde_json::to_value(point).unwrap(), json!(text));
        assert_eq!(point.as_str(), text);
        round_trip(&point);
    }
    assert!(serde_json::from_value::<RefusalPoint>(json!("never")).is_err());
}

#[test]
fn graph_delta_round_trips() {
    round_trip(&GraphDelta {
        nodes: vec![EncodeNode {
            id: 4,
            key: None,
            labels: vec!["Line".into()],
            props: props(),
        }],
        rels: vec![EncodeRel {
            id: 9,
            rel_type: "HAS_LINE".into(),
            start: 1,
            end: 4,
            props: IndexMap::new(),
        }],
        endpoints: vec![NodeKey {
            id: 1,
            key: "a.txt".into(),
        }],
        deleted: vec![NodeKey {
            id: 2,
            key: "a.txt#2".into(),
        }],
    });
    let refused = serde_json::from_value::<GraphDelta>(
        json!({"nodes": [], "rels": [], "endpoints": [], "deleted": [], "extra": 1}),
    );
    assert!(refused.is_err());
}

#[test]
fn check_answer_names_its_answer_and_paths() {
    assert_eq!(
        serde_json::to_value(CheckAnswer::Admit).unwrap(),
        json!({"answer": "admit"})
    );
    let need = CheckAnswer::Need(vec!["a.txt".into()]);
    assert_eq!(
        serde_json::to_value(&need).unwrap(),
        json!({"answer": "need", "paths": ["a.txt"]})
    );
    round_trip(&need);
    round_trip(&CheckAnswer::Admit);
    assert!(serde_json::from_value::<CheckAnswer>(json!({"answer": "maybe"})).is_err());
}

#[test]
fn codec_ontology_is_the_document_json_verbatim() {
    let document = json!({
        "schema": "https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json",
        "nodes": {"svc": {"extensions": {"custom": {"acme": {"opaque": ["a", 1]}}}}}
    });
    let ontology = CodecOntology(document.clone());
    assert_eq!(serde_json::to_value(&ontology).unwrap(), document);
    round_trip(&ontology);
}

#[test]
fn unknown_fields_are_refused() {
    let refused = serde_json::from_value::<CodecNode>(
        json!({"key": "k", "labels": [], "props": {}, "extra": 1}),
    );
    assert!(refused.is_err());
    let refused = serde_json::from_value::<CodecErrorKind>(json!("fatal"));
    assert!(refused.is_err());
}

#[test]
fn codec_info_omits_its_defaults_on_the_wire() {
    let mut info = CodecInfo::new("lines-codec", "0.1.0");
    info.file_extensions = vec!["txt".into()];
    assert_eq!(
        serde_json::to_value(&info).unwrap(),
        json!({"name": "lines-codec", "version": "0.1.0", "fileExtensions": ["txt"]})
    );
    assert_eq!(
        serde_json::from_value::<CodecInfo>(
            json!({"name": "lines-codec", "version": "0.1.0", "fileExtensions": ["txt"]})
        )
        .unwrap(),
        info
    );
    round_trip(&info);
}

#[test]
fn codec_info_spells_every_declaration_off_its_default() {
    let info = CodecInfo {
        wants_ontology: true,
        refusal_point: RefusalPoint::Checkpoint,
        walks_hidden_files: true,
        view_file_names: vec!["index.md".into()],
        checks_loaded_graph: false,
        session_cache: true,
        ..CodecInfo::new("markdown", "1.0.0")
    };
    assert_eq!(
        serde_json::to_value(&info).unwrap(),
        json!({
            "name": "markdown",
            "version": "1.0.0",
            "fileExtensions": [],
            "wantsOntology": true,
            "refusalPoint": "checkpoint",
            "walksHiddenFiles": true,
            "viewFileNames": ["index.md"],
            "checksLoadedGraph": false,
            "sessionCache": true
        })
    );
    round_trip(&info);
    let refused = serde_json::from_value::<CodecInfo>(
        json!({"name": "x", "version": "1", "fileExtensions": [], "extra": 1}),
    );
    assert!(refused.is_err());
}

#[test]
fn session_cache_defaults_false_and_omits_on_wire() {
    let info = CodecInfo::new("lines", "1");
    assert!(!info.session_cache);
    let encoded = serde_json::to_value(&info).unwrap();
    assert!(encoded.get("sessionCache").is_none());
    let decoded: CodecInfo =
        serde_json::from_value(json!({"name": "lines", "version": "1", "fileExtensions": []}))
            .unwrap();
    assert!(!decoded.session_cache);
}

#[test]
fn hidden_files_are_an_opt_in_absent_from_the_wire() {
    let info: CodecInfo =
        serde_json::from_value(json!({"name": "lines", "version": "1", "fileExtensions": []}))
            .unwrap();
    assert!(!info.walks_hidden_files);
    assert!(!CodecInfo::new("lines", "1").walks_hidden_files);
}

#[test]
fn a_codec_name_is_one_to_64_portable_characters() {
    for name in ["lines", "a", "my_codec-1.2", "A.B", &"x".repeat(64)] {
        assert!(is_codec_name(name), "{name:?}");
    }
    for name in [
        "",
        &"x".repeat(65),
        "my codec",
        "a/b",
        "a\\b",
        "line\ns",
        "café",
        " lines",
    ] {
        assert!(!is_codec_name(name), "{name:?}");
    }
}

#[test]
fn codec_info_matches_extensions_and_views_by_file_name() {
    let info = CodecInfo {
        file_extensions: vec!["md".into()],
        view_file_names: vec!["index.md".into(), "log.md".into()],
        ..CodecInfo::new("markdown", "1.0.0")
    };
    assert!(info.has_file_extension("Person/ada.md"));
    assert!(!info.has_file_extension("Person/ada.txt"));
    assert!(info.is_view("index.md"));
    assert!(info.is_view("Person/INDEX.MD"));
    assert!(!info.is_view("Person/reindex.md"));
    assert!(!info.is_view("index.md/ada.md"));
}

#[test]
fn codec_settings_and_state_are_their_json_objects() {
    let settings = CodecSettings(serde_json::Map::from_iter([(
        "bodies".to_string(),
        json!({"default": ["body"]}),
    )]));
    assert_eq!(
        serde_json::to_value(&settings).unwrap(),
        json!({"bodies": {"default": ["body"]}})
    );
    assert!(!settings.is_empty());
    assert!(CodecSettings::default().is_empty());
    round_trip(&settings);
    round_trip(&CodecState(serde_json::Map::new()));
}

#[test]
fn a_resolve_error_names_its_codec() {
    let errors = [
        CodecResolveError::Unavailable {
            name: "lines".into(),
        },
        CodecResolveError::PinMismatch {
            name: "lines".into(),
            detail: "version 0.1.0 does not meet ^0.2".into(),
        },
        CodecResolveError::Failed {
            name: "lines".into(),
            message: "the codec ended".into(),
        },
        CodecResolveError::Mismatch {
            name: "lines".into(),
            supplied: "names".into(),
        },
        CodecResolveError::RecordedMismatch {
            name: "lines".into(),
            recorded: "names".into(),
        },
        CodecResolveError::NoProvider {
            name: "lines".into(),
            surface: "wasm".into(),
        },
    ];
    for error in &errors {
        assert_eq!(error.name(), "lines");
        assert!(error.to_string().contains("'lines'"), "{error}");
    }
}

#[test]
fn a_pin_parses_a_semver_requirement_and_a_lowercased_digest() {
    let digest = "AB".repeat(32);
    let pin = CodecPin::parse(Some(">=1.2, <2"), Some(&digest)).unwrap();
    assert_eq!(pin.version.as_deref(), Some(">=1.2, <2"));
    assert_eq!(pin.sha256, Some("ab".repeat(32)));
    assert!(!pin.is_empty());
    assert!(CodecPin::parse(None, None).unwrap().is_empty());
    let refused = CodecPin::parse(Some("one"), None).unwrap_err();
    assert!(refused.contains("not a semver requirement"), "{refused}");
    for digest in ["abc", &"g".repeat(64), &"a".repeat(65)] {
        let refused = CodecPin::parse(None, Some(digest)).unwrap_err();
        assert!(refused.contains("64 hexadecimal digits"), "{refused}");
    }
}

#[test]
fn a_pin_admits_the_versions_its_requirement_meets() {
    let pin = CodecPin::parse(Some("^1.2"), None).unwrap();
    assert_eq!(pin.check_version("lines", "1.4.0"), Ok(()));
    for (version, detail) in [
        ("1.1.9", "version 1.1.9 does not meet ^1.2"),
        ("2.0.0", "version 2.0.0 does not meet ^1.2"),
        ("one", "is not a semver version"),
    ] {
        match pin.check_version("lines", version) {
            Err(CodecResolveError::PinMismatch { name, detail: got }) => {
                assert_eq!(name, "lines");
                assert!(got.contains(detail), "{got}");
            }
            other => panic!("{version}: {other:?}"),
        }
    }
    assert_eq!(CodecPin::default().check_version("lines", "any"), Ok(()));
}

#[test]
fn every_value_marker_names_its_property_codec() {
    use value_marker::*;
    assert_eq!(property_codec(ABSENT), Some(PropertyCodec::Legacy));
    for marker in [
        PRE_PACKED_VERSION,
        PRE_PACKED_ONTOLOGY_VERSION,
        CURRENT_VERSION,
        ONTOLOGY_VERSION,
        UUID_VERSION,
        BYTES_VERSION,
    ] {
        assert_eq!(property_codec(marker), Some(PropertyCodec::V2));
    }
    assert_eq!(property_codec(0), None);
    assert_eq!(property_codec(BYTES_VERSION + 1), None);
}

#[derive(Debug)]
struct Extensions(CodecInfo);

impl FolderCodec for Extensions {
    fn info(&self) -> &CodecInfo {
        &self.0
    }
    fn decode(&self, _input: DecodeInput<'_>) -> Result<Decoded, FolderCodecError> {
        unreachable!("the defaults test never decodes")
    }
    fn encode(&self, _input: EncodeInput<'_>) -> Result<Encoded, FolderCodecError> {
        unreachable!("the defaults test never encodes")
    }
    fn check(
        &self,
        _paths: &[String],
        _files: &[FolderFile],
        _delta: &GraphDelta,
        _ontology: Option<&CodecOntology>,
    ) -> Result<CheckAnswer, FolderCodecError> {
        unreachable!("the defaults test never checks")
    }
}

#[test]
fn a_codec_defaults_to_its_extensions_no_keys_and_no_legacy_identities() {
    let codec = Extensions(CodecInfo {
        file_extensions: vec!["txt".into()],
        ..CodecInfo::new("lines", "1")
    });
    let paths = vec!["a.txt".to_string(), ".env".to_string(), "b.md".to_string()];
    assert_eq!(codec.select(&paths, None).unwrap(), ["a.txt"]);
    assert!(codec
        .implicit_keys(&CodecState::default())
        .unwrap()
        .is_empty());
    let rel = CodecRel {
        rel_type: "R".into(),
        start: "a".into(),
        end: "b".into(),
        props: IndexMap::new(),
    };
    assert_eq!(
        codec.legacy_rel_identities(&[rel.clone(), rel]).unwrap(),
        [None, None]
    );
    let existing = std::collections::BTreeMap::new();
    let existing_paths = std::collections::BTreeSet::new();
    let dirty_nodes = std::collections::BTreeSet::new();
    let recorded_keys = std::collections::BTreeMap::new();
    let graph = EncodeGraph::default();
    let state = CodecState::default();
    let vector_properties = std::collections::BTreeSet::new();
    assert_eq!(
        codec
            .prepare_incremental_encode(IncrementalPrepareInput {
                existing_paths: &existing_paths,
                dirty_nodes: &dirty_nodes,
                recorded_keys: &recorded_keys,
                graph: &graph,
                state: &state,
            })
            .unwrap(),
        IncrementalPrepare::Declined
    );
    assert_eq!(
        codec
            .encode_incremental(IncrementalEncodeInput {
                existing: &existing,
                dirty_nodes: &dirty_nodes,
                graph: &graph,
                ontology: None,
                state: &state,
                vector_properties: &vector_properties,
            })
            .unwrap(),
        IncrementalEncoded::Declined
    );
}
