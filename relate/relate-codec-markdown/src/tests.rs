//! The codec's own unit tests: the body-property grammar, key-property
//! inference and label canonicalization, the answer mapping of its
//! pipelines' failures, the legacy relationship identity, and the
//! label-key mirror fill policy.

use super::*;

#[test]
fn body_properties_parse_resolve_and_reject_the_bad() {
    // The one grammar both the flag and the env var use: bare entries
    // accumulate as the default in order; Label= entries override.
    let config = MarkdownBodyProperties::parse("summary,notes;Book=summary,review").unwrap();
    assert_eq!(
        config.default,
        vec!["summary".to_string(), "notes".to_string()]
    );
    assert_eq!(
        config.per_label.get("Book").unwrap(),
        &vec!["summary".to_string(), "review".to_string()]
    );
    // Resolution: the plain per-label-else-default lookup. The legacy
    // `body` form is materialized at the boundaries — parse normalizes
    // a per-label-only spec, and resolve_bodies the sidecar's wire
    // form — never inside resolve.
    assert_eq!(config.resolve("Person"), vec!["summary", "notes"]);
    assert_eq!(config.resolve("Book"), vec!["summary", "review"]);
    let per_label_only = MarkdownBodyProperties::parse("Book=review").unwrap();
    assert_eq!(per_label_only.default, vec!["body".to_string()]);
    assert_eq!(per_label_only.resolve("Book"), vec!["review"]);
    assert_eq!(per_label_only.resolve("Person"), vec!["body"]);
    // The `;`-less single list is the common form.
    assert_eq!(
        MarkdownBodyProperties::parse("summary,notes")
            .unwrap()
            .default,
        vec!["summary".to_string(), "notes".to_string()]
    );
    // Fail-closed grammar: empty entries, empty names, nothing at all,
    // reserved names, duplicate names, and a duplicate label (never
    // silently last-wins).
    for bad in [
        "",
        "  ",
        ";",
        "summary,,notes",
        "summary,",
        "Book=",
        "=notes",
        "Book=,",
        "type,summary",
        "summary,summary",
        "Book=notes,notes",
        "Book=summary;Book=review",
        // '=' is the entry separator; a name carrying one can never be
        // expressed back by the grammar.
        "Book=summary=x",
    ] {
        assert!(
            MarkdownBodyProperties::parse(bad).is_err(),
            "parse accepted {bad:?}"
        );
    }
    // An empty per-label list is refused by validate too — resolve()
    // would return it and the grammar would drop the label's whole
    // body at the next checkpoint.
    let mut empty_list = MarkdownBodyProperties::default();
    empty_list.per_label.insert("Book".to_string(), Vec::new());
    assert!(
        empty_list.validate().is_err(),
        "validate accepted {empty_list:?}"
    );
}

/// Only the pipeline's refusals answer as the codec's, with the kind
/// their site raised; any other engine failure — a storage error
/// included — reaches the host as a failed call, never as a refusal.
#[test]
fn only_pipeline_refusals_answer_as_codec_refusals() {
    for codec_refusal in [CodecError::unsupported("no"), CodecError::malformed("bad")] {
        assert_eq!(
            refusal(Error::codec_refused(md::CODEC_NAME, codec_refusal.clone())),
            FolderCodecError::Codec(codec_refusal)
        );
    }
    for other in [
        Error::storage("bad file"),
        Error::internal("broken invariant"),
        Error::io("disk gone"),
    ] {
        let text = other.to_string();
        assert_eq!(refusal(other), FolderCodecError::Transport(text));
    }
}

/// A relationship whose properties do not encode as JSON has no legacy
/// identity to look up: the codec refuses it as malformed, never
/// answering "no legacy identity" and handing it a fresh id.
#[test]
fn legacy_rel_identities_refuse_properties_that_do_not_encode() {
    let codec = MarkdownCodec::new(None);
    let rel = |value: relate_model::CypherValue| CodecRel {
        rel_type: "KNOWS".to_string(),
        start: "Ada".to_string(),
        end: "Grace".to_string(),
        props: [("weight".to_string(), value)].into_iter().collect(),
    };
    let identities = codec
        .legacy_rel_identities(&[
            rel(relate_model::CypherValue::Float(1.5)),
            rel(relate_model::CypherValue::Float(2.5)),
        ])
        .unwrap();
    assert_eq!(identities.len(), 2);
    assert!(identities.iter().all(|identity| identity
        .as_ref()
        .is_some_and(|identity| identity.starts_with("Ada\u{1}KNOWS\u{1}Grace"))));
    let err = codec
        .legacy_rel_identities(&[
            rel(relate_model::CypherValue::Float(1.5)),
            rel(relate_model::CypherValue::Float(f64::NAN)),
        ])
        .unwrap_err();
    assert!(
        matches!(&err, FolderCodecError::Codec(refusal)
            if refusal.kind == relate_model::folder_codec::CodecErrorKind::Malformed
                && refusal.message.contains("relationship 'KNOWS' from 'Ada' to 'Grace'")),
        "{err:?}"
    );
}

/// The load's key mirror keeps a value that sanitizes to its filename
/// (REL8-3416): the sanitizer's output is the filename's spelling,
/// never the property's, so a value carrying characters the filename
/// cannot (`:`) survives the mirror instead of being replaced by the
/// sanitized stem — the replacement the next checkpoint would bake
/// into the file. A missing key still fills from the name segment, a
/// value sanitizing elsewhere still refuses naming the file, and a
/// value left decomposed by a copy tool composes to the engine's one
/// NFC spelling (ADR-0647's heal) — the one canonicalization the kept
/// value takes.
#[test]
fn the_key_mirror_keeps_a_value_that_sanitizes_to_its_filename() {
    let mirror = |properties: &mut BTreeMap<String, Json>, name: &str, path: &str| {
        label_keys::mirror_key_property(properties, "Movie", "title", name, path)
    };
    // A present value that sanitizes to the name passes the check and
    // stays exactly as written — `:` and all.
    let mut kept = BTreeMap::from([(
        "title".to_string(),
        Json::String("Zenon: Girl of the 21st Century".to_string()),
    )]);
    mirror(
        &mut kept,
        "Zenon_ Girl of the 21st Century",
        "Movie/Zenon_ Girl of the 21st Century.md",
    )
    .unwrap();
    assert_eq!(
        kept.get("title").and_then(Json::as_str),
        Some("Zenon: Girl of the 21st Century")
    );
    // A missing key takes the name segment — the file is the identity.
    let mut filled = BTreeMap::new();
    mirror(
        &mut filled,
        "Zenon_ Girl of the 21st Century",
        "Movie/Zenon_ Girl of the 21st Century.md",
    )
    .unwrap();
    assert_eq!(
        filled.get("title").and_then(Json::as_str),
        Some("Zenon_ Girl of the 21st Century")
    );
    // A value that sanitizes elsewhere still refuses, naming the file.
    let mut mismatched = BTreeMap::from([(
        "title".to_string(),
        Json::String("Different: Title".to_string()),
    )]);
    let err = mirror(
        &mut mismatched,
        "Zenon_ Girl of the 21st Century",
        "Movie/Zenon_ Girl of the 21st Century.md",
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("does not match its filename 'Zenon_ Girl of the 21st Century'"),
        "{err}"
    );
    // A decomposed value (the copy-tool spelling) is kept in the
    // engine's one NFC spelling — the heal the checkpoint's rename
    // completes (ADR-0647), never a replace with the name segment.
    let mut decomposed = BTreeMap::from([(
        "title".to_string(),
        Json::String("Ado\u{0308}e2".to_string()),
    )]);
    mirror(&mut decomposed, "Ad\u{00F6}e2", "Movie/Ad\u{00F6}e2.md").unwrap();
    assert_eq!(
        decomposed.get("title").and_then(Json::as_str),
        Some("Ad\u{00F6}e2")
    );
}

#[test]
fn check_declares_commit_refusal_point_and_refuses_labelless_nodes() {
    let codec = MarkdownCodec::new(None);
    assert_eq!(codec.info().refusal_point, RefusalPoint::Commit);

    let labeled = GraphDelta {
        nodes: vec![relate_model::folder_codec::EncodeNode {
            id: 1,
            key: None,
            labels: vec!["Person".to_string()],
            props: relate_model::IndexMap::new(),
        }],
        rels: Vec::new(),
        endpoints: Vec::new(),
        deleted: Vec::new(),
    };
    assert_eq!(
        codec.check(&[], &[], &labeled, None).unwrap(),
        CheckAnswer::Admit
    );

    let labelless = GraphDelta {
        nodes: vec![relate_model::folder_codec::EncodeNode {
            id: 7,
            key: None,
            labels: Vec::new(),
            props: relate_model::IndexMap::new(),
        }],
        rels: Vec::new(),
        endpoints: Vec::new(),
        deleted: Vec::new(),
    };
    let err = codec.check(&[], &[], &labelless, None).unwrap_err();
    assert!(
        matches!(&err, FolderCodecError::Codec(refusal)
            if refusal.kind == relate_model::folder_codec::CodecErrorKind::Unsupported
                && refusal.message.contains("node 7 has no label")),
        "{err:?}"
    );
}

#[test]
fn infer_key_for_load_matches_case_folded_stems_and_skips_bodies() {
    let mut bodies = MarkdownBodyProperties::default();
    bodies.materialize_legacy_default();
    let dune = BTreeMap::from([
        ("title".to_string(), Json::String("Dune".to_string())),
        ("author".to_string(), Json::String("Herbert".to_string())),
        ("body".to_string(), Json::String("dune".to_string())),
    ]);
    let foundation = BTreeMap::from([
        ("title".to_string(), Json::String("Foundation".to_string())),
        ("author".to_string(), Json::String("Asimov".to_string())),
        ("body".to_string(), Json::String("foundation".to_string())),
    ]);
    assert_eq!(
        infer_key_for_load(
            &[(&dune, "dune"), (&foundation, "foundation")],
            &bodies,
            "Book"
        ),
        Some("title".to_string())
    );

    let slug_a = BTreeMap::from([
        ("author".to_string(), Json::String("Herbert".to_string())),
        ("body".to_string(), Json::String("Dune".to_string())),
        ("slug".to_string(), Json::String("Dune".to_string())),
    ]);
    let slug_b = BTreeMap::from([
        ("author".to_string(), Json::String("Asimov".to_string())),
        ("body".to_string(), Json::String("Foundation".to_string())),
        ("slug".to_string(), Json::String("Foundation".to_string())),
    ]);
    assert_eq!(
        infer_key_for_load(
            &[(&slug_a, "Dune"), (&slug_b, "Foundation")],
            &bodies,
            "Book"
        ),
        Some("slug".to_string())
    );
}

#[test]
fn infer_key_for_checkpoint_requires_unique_valid_stems_and_skips_bodies() {
    let mut bodies = MarkdownBodyProperties::default();
    bodies.materialize_legacy_default();
    let a = BTreeMap::from([
        ("author".to_string(), Json::String("Herbert".to_string())),
        ("body".to_string(), Json::String("sand".to_string())),
        ("slug".to_string(), Json::String("dune".to_string())),
    ]);
    let b = BTreeMap::from([
        ("author".to_string(), Json::String("herbert".to_string())),
        ("body".to_string(), Json::String("messiah".to_string())),
        ("slug".to_string(), Json::String("dune-messiah".to_string())),
    ]);
    assert_eq!(
        infer_key_for_checkpoint(&[&a, &b], &bodies, "Book"),
        Some("slug".to_string())
    );

    let empty_name = BTreeMap::from([
        ("name".to_string(), Json::String(String::new())),
        ("slug".to_string(), Json::String("only".to_string())),
    ]);
    assert_eq!(
        infer_key_for_checkpoint(&[&empty_name], &bodies, "Book"),
        Some("slug".to_string())
    );

    let dup_a = BTreeMap::from([("name".to_string(), Json::String("Ada".to_string()))]);
    let dup_b = BTreeMap::from([("name".to_string(), Json::String("ada".to_string()))]);
    assert_eq!(
        infer_key_for_checkpoint(&[&dup_a, &dup_b], &bodies, "Person"),
        None
    );
}

#[test]
fn decode_canonicalizes_mixed_case_labels_before_inferring_and_records_keys() {
    let codec = MarkdownCodec::new(None);
    let files = vec![
        FolderFile {
            path: "Book/Dune.md".to_string(),
            bytes: b"---\ntype: Book\ntitle: Dune\nslug: Dune\n---\nsand\n".to_vec(),
        },
        FolderFile {
            path: "book/Foundation.md".to_string(),
            bytes: b"---\ntype: book\nslug: Foundation\n---\npsychohistory\n".to_vec(),
        },
    ];
    let state = CodecState::default();
    let decoded = codec
        .decode(DecodeInput {
            files: &files,
            ontology: None,
            state: &state,
            value_encoding: 1,
        })
        .unwrap();
    let keys = codec.implicit_keys(&decoded.state).unwrap();
    assert_eq!(keys.get("Book").map(String::as_str), Some("slug"));
    assert!(!keys.contains_key("book"));
}

mod incremental;
