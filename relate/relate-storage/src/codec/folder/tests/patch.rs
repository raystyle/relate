//! The folder host's fail-closed patch rules (ADR-0834 §4, §6): every
//! path a codec answers with passes the family's patch-path rule, no
//! patch keys a node twice or folds two files into one, the store's
//! reserved files are never the codec's, a value no codec can receive
//! fails before the codec is called, and a folder sidecar without its
//! codec identity never opens.

use relate_model::folder_codec::{FolderFile, FolderPatch};

use super::*;

/// The plain codec with every patch rewritten by `rewrite`.
fn rewritten(rewrite: impl Fn(&mut FolderPatch) + Send + Sync + 'static) -> Arc<LineCodec> {
    Arc::new(LineCodec::new().rewrite(rewrite))
}

/// Checkpoint a seeded folder through `codec` after `edit`, expecting
/// the checkpoint to refuse with `needle` and the folder untouched.
fn refused_checkpoint(codec: Arc<dyn FolderCodec>, edit: impl FnOnce(&Graph), needle: &str) {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    seed(&*vfs);
    let target = on_vfs(Arc::clone(&vfs), codec);
    let graph = open(&target);
    edit(&graph);
    let err = crate::checkpoint(&target, &graph, None).unwrap_err();
    assert!(err.to_string().contains(needle), "{needle}: {err}");
    assert_eq!(text(&*vfs, "a.fake"), A, "{needle}");
    assert_eq!(text(&*vfs, "sub/b.fake"), B, "{needle}");
    assert!(
        !vfs.exists(".relate/checkpoint-journal").unwrap(),
        "{needle}"
    );
}

#[test]
fn a_patch_path_outside_the_codec_files_fails_the_checkpoint() {
    for escape in [
        "../up.fake",
        ".relate/x.fake",
        ".relate",
        ".git/x.fake",
        "dir/.hidden/x.fake",
        "/abs.fake",
        "a.txt",
        "a//b.fake",
        "C:x.fake",
        "a.fake:s",
        "RELATE~1/manifest.json",
        "RELATE~1/x.fake",
        "CON.fake",
        "dir/nul.fake",
        "trailing.fake ",
        "nul\0.fake",
    ] {
        let codec = rewritten(move |patch| patch.writes[0].path = escape.to_string());
        refused_checkpoint(codec, |_| {}, "the patch path");
    }
}

/// A codec whose walk skips hidden files never writes one, so the
/// journal's recovery, which enumerates under the same scope, restores
/// every file a checkpoint stages.
#[test]
fn a_codec_that_skips_hidden_files_never_writes_one() {
    for hidden in [".idx.fake", "sub/.idx.fake"] {
        let codec = LineCodec::new()
            .without_hidden_files()
            .rewrite(move |patch| patch.writes[0].path = hidden.to_string());
        refused_checkpoint(Arc::new(codec), |_| {}, "is a hidden file");
    }
}

#[test]
fn the_store_config_is_never_the_codecs_file() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    atomic_write(&*vfs, "relate.yaml", b"# the store config\n").unwrap();
    atomic_write(&*vfs, "a.yaml", b"node ada Person Ada\n").unwrap();
    let target = on_vfs(
        Arc::clone(&vfs),
        Arc::new(LineCodec::new().extension(".yaml")),
    );
    let graph = open(&target);
    assert_eq!(graph.all_node_ids_at(u64::MAX).len(), 1);
    crate::checkpoint(&target, &graph, None).unwrap();
    let sidecar = sidecar(&*vfs);
    // Guarded beside the codec's files (ADR-0837 §3), never decoded.
    assert!(sidecar["files"].get("relate.yaml").is_some(), "{sidecar}");
    assert!(sidecar["files"].get("a.yaml").is_some(), "{sidecar}");

    for reserved in [
        "relate.yaml",
        "Relate.YAML",
        "relate.loaded.yaml",
        "ontology.yaml",
    ] {
        let codec = LineCodec::new().extension(".yaml").rewrite(move |patch| {
            patch.writes.push(FolderFile {
                path: reserved.to_string(),
                bytes: b"preview: []\n".to_vec(),
            })
        });
        let target = on_vfs(Arc::clone(&vfs), Arc::new(codec));
        let err = crate::checkpoint(&target, &open(&target), None).unwrap_err();
        assert!(
            err.to_string().contains("store-reserved"),
            "{reserved}: {err}"
        );
        assert_eq!(text(&*vfs, "relate.yaml"), "# the store config\n");
    }
}

#[test]
fn a_patch_keying_a_node_twice_fails_the_checkpoint() {
    let codec = rewritten(|patch| {
        let twice = patch.keys[0].clone();
        patch.keys.push(twice);
    });
    refused_checkpoint(
        codec,
        |graph| {
            graph.begin_write().unwrap();
            graph
                .create_node(
                    vec!["Person".into()],
                    [("name".to_string(), Value::String("Mary".into()))].into(),
                )
                .unwrap();
            graph.commit_write();
        },
        "twice",
    );
}

#[test]
fn a_patch_folding_two_files_into_one_fails_the_checkpoint() {
    let codec = rewritten(|patch| {
        patch.writes.push(FolderFile {
            path: "A.fake".to_string(),
            bytes: A.as_bytes().to_vec(),
        })
    });
    refused_checkpoint(codec, |_| {}, "the same file as 'a.fake'");
}

#[test]
fn a_value_no_codec_can_receive_fails_before_the_codec_is_called() {
    for value in [f64::NAN, f64::INFINITY] {
        refused_checkpoint(
            lines(),
            |graph| {
                graph.begin_write().unwrap();
                graph
                    .set_property_node(id_of(graph, "Ada"), "score", Value::Float(value))
                    .unwrap();
                graph.commit_write();
            },
            "expected finite number",
        );
    }
}

#[test]
fn a_codec_refusal_keeps_its_kind() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    atomic_write(&*vfs, "a.fake", b"garbage\n").unwrap();
    let err = refused(crate::open_store::<Graph>(&on_vfs(vfs, lines())));
    assert!(matches!(err, Error::CodecRefused { .. }), "{err:?}");
    assert!(
        err.to_string()
            .contains("folder codec 'lines': malformed: a.fake: 'garbage'"),
        "{err}"
    );
}

#[test]
fn a_folder_sidecar_without_its_codec_identity_never_opens() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    seed(&*vfs);
    let target = on_vfs(Arc::clone(&vfs), lines());
    crate::checkpoint(&target, &open(&target), None).unwrap();
    let mut sidecar = sidecar(&*vfs);
    sidecar.as_object_mut().unwrap().remove("codec_name");
    atomic_write(
        &*vfs,
        ".relate/manifest.json",
        &serde_json::to_vec(&sidecar).unwrap(),
    )
    .unwrap();
    let err = refused(crate::open_store::<Graph>(&on_vfs(vfs, lines())));
    assert!(
        err.to_string()
            .contains("sidecar manifest names no codec or does not parse"),
        "{err}"
    );
}

#[test]
fn a_sidecar_restoring_two_keys_to_one_id_never_opens() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    seed(&*vfs);
    let target = on_vfs(Arc::clone(&vfs), lines());
    crate::checkpoint(&target, &open(&target), None).unwrap();
    let mut sidecar = sidecar(&*vfs);
    let grace = sidecar["node_ids"]["grace"].clone();
    sidecar["node_ids"]["lin"] = grace.clone();
    let edited = serde_json::to_vec(&sidecar).unwrap();
    atomic_write(&*vfs, ".relate/manifest.json", &edited).unwrap();

    let err = refused(crate::open_store::<Graph>(&on_vfs(
        Arc::clone(&vfs),
        lines(),
    )));
    assert!(
        err.to_string().contains(&format!(
            "sidecar node id {grace} for 'lin' is already the id of 'grace'"
        )),
        "{err}"
    );
    assert_eq!(read_to_vec(&*vfs, ".relate/manifest.json").unwrap(), edited);
    assert_eq!(text(&*vfs, "a.fake"), A);
    assert_eq!(text(&*vfs, "sub/b.fake"), B);
    assert!(!vfs.exists(".relate/checkpoint-journal").unwrap());
}
