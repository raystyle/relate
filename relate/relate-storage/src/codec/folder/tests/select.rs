//! The codec's file selection (ADR-0863): the host offers every walked
//! path — hidden files included, hidden directories and the store's own
//! files never — reads only the selected ones, guards them, and limits
//! every patch to them.

use std::collections::BTreeSet;

use relate_model::folder_codec::FolderFile;

use super::*;

const ENV: &str = "node ada Person Ada\n";
const LOCAL: &str = "node grace Person Grace\n";

/// A folder with dotfiles, a hidden directory, an extension-less file
/// and the store's config.
fn dotted(vfs: &dyn Vfs) {
    atomic_write(vfs, ".env", ENV.as_bytes()).unwrap();
    atomic_write(vfs, "sub/.env.local", LOCAL.as_bytes()).unwrap();
    atomic_write(vfs, "CODEOWNERS", b"* @owners\n").unwrap();
    atomic_write(vfs, ".git/config", b"[core]\n").unwrap();
    atomic_write(vfs, ".hidden/x.fake", b"node x Person X\n").unwrap();
    atomic_write(vfs, "relate.yaml", b"version: 1\n").unwrap();
}

fn files_of(target: &StoreTarget) -> BTreeSet<String> {
    sidecar(&*target.vfs())["files"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect()
}

#[test]
#[expect(
    clippy::clone_on_ref_ptr,
    reason = "unsizing coercion blocks Arc::clone"
)]
fn the_codec_selects_among_every_walked_file_and_only_its_picks_are_read() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    dotted(&*vfs);
    let tap = Tap::new(Arc::clone(&vfs));
    let codec = Arc::new(LineCodec::picking(&[".env", "sub/.env.local"]));
    let target = on_vfs(tap.clone(), codec.clone());
    let graph = open(&target);
    assert_eq!(
        codec.offers(),
        [vec![
            ".env".to_string(),
            "CODEOWNERS".to_string(),
            "sub/.env.local".to_string(),
        ]],
        "hidden files are offered; hidden directories and the store's files never"
    );
    assert_eq!(
        names_by_id(&graph).into_values().collect::<BTreeSet<_>>(),
        BTreeSet::from(["Ada".to_string(), "Grace".to_string()])
    );
    let opened = &tap.opened;
    assert!(opened.read_opens(".env") > 0 && opened.read_opens("sub/.env.local") > 0);
    for unread in ["CODEOWNERS", ".git/config", ".hidden/x.fake"] {
        assert!(opened.opens(unread) == 0, "{unread} is never read");
    }

    set_name(&graph, id_of(&graph, "Ada"), "Augusta");
    crate::checkpoint(&target, &graph, None).unwrap();
    assert_eq!(text(&*vfs, ".env"), "node ada Person Augusta\n");
    assert_eq!(
        files_of(&target),
        BTreeSet::from([
            ".env".to_string(),
            "relate.yaml".to_string(),
            "sub/.env.local".to_string(),
        ]),
        "the selection and the store's files are the guarded set"
    );

    atomic_write(&*vfs, "CODEOWNERS", b"* @others\n").unwrap();
    crate::checkpoint(&target, &graph, None).unwrap();
    atomic_write(&*vfs, "sub/.env.local", b"node grace Person Hopper\n").unwrap();
    let err = crate::checkpoint(&target, &graph, None).unwrap_err();
    assert!(
        err.to_string().contains("the folder changed on disk"),
        "a selected dotfile is guarded: {err}"
    );

    let reopened = open(&on_vfs(
        Arc::clone(&vfs),
        Arc::new(LineCodec::picking(&[".env"])),
    ));
    assert_eq!(
        names_by_id(&reopened).into_values().collect::<Vec<_>>(),
        ["Augusta"],
        "a reload selects afresh"
    );
}

#[test]
fn a_select_answer_outside_the_offer_refuses_the_open() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    dotted(&*vfs);
    let codec = LineCodec::picking(&[".env"]).stray(".git/config");
    let err = refused(crate::open_store::<Graph>(&on_vfs(vfs, Arc::new(codec))));
    assert!(
        err.to_string().contains(
            "folder codec 'lines': select: the codec answered '.git/config', which the host \
             did not offer"
        ),
        "{err}"
    );
}

#[test]
fn a_patch_reaches_only_selected_files() {
    let created = |graph: &Graph| {
        graph.begin_write().unwrap();
        graph
            .create_node(
                vec!["Person".into()],
                [("name".to_string(), Value::String("Mary".into()))].into(),
            )
            .unwrap();
        graph.commit_write();
    };
    let env = || LineCodec::picking(&[".env"]);
    for (codec, edit, needle) in [
        (
            env(),
            created as fn(&Graph),
            "the patch path 'new.fake' is not one of the codec's selected files",
        ),
        (
            env().rewrite(|patch| {
                patch.writes.push(FolderFile {
                    path: "CODEOWNERS".into(),
                    bytes: b"* @mine\n".to_vec(),
                })
            }),
            (|_: &Graph| {}) as fn(&Graph),
            "the patch path 'CODEOWNERS' is not one of the codec's selected files",
        ),
        (
            env().rewrite(|patch| patch.deletes.push("CODEOWNERS".into())),
            (|_: &Graph| {}) as fn(&Graph),
            "deletes 'CODEOWNERS', which the folder does not hold",
        ),
        (
            env().rewrite(|patch| {
                patch.writes.push(FolderFile {
                    path: ".git/config".into(),
                    bytes: Vec::new(),
                })
            }),
            (|_: &Graph| {}) as fn(&Graph),
            "segment '.git' is a hidden directory",
        ),
    ] {
        let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
        dotted(&*vfs);
        let target = on_vfs(Arc::clone(&vfs), Arc::new(codec));
        let graph = open(&target);
        edit(&graph);
        let err = crate::checkpoint(&target, &graph, None).unwrap_err();
        assert!(err.to_string().contains(needle), "{needle}: {err}");
        assert_eq!(text(&*vfs, "CODEOWNERS"), "* @owners\n", "{needle}");
        assert!(!vfs.exists("new.fake").unwrap(), "{needle}");
    }
}

#[test]
#[expect(
    clippy::clone_on_ref_ptr,
    reason = "unsizing coercion blocks Arc::clone"
)]
fn a_new_file_the_codec_selects_is_written_and_joins_the_guarded_set() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    dotted(&*vfs);
    let codec = Arc::new(LineCodec::picking(&[".env", "new.fake"]));
    let target = on_vfs(Arc::clone(&vfs), codec.clone());
    let graph = open(&target);
    graph.begin_write().unwrap();
    let id = graph
        .create_node(
            vec!["Person".into()],
            [("name".to_string(), Value::String("Mary".into()))].into(),
        )
        .unwrap();
    graph.commit_write();
    crate::checkpoint(&target, &graph, None).unwrap();
    assert_eq!(text(&*vfs, "new.fake"), format!("node n{id} Person Mary\n"));
    assert_eq!(
        codec.offers().last().unwrap(),
        &["new.fake".to_string()],
        "only the new path is offered"
    );
    assert!(files_of(&target).contains("new.fake"));
    atomic_write(&*vfs, "new.fake", b"node mary Person Edited\n").unwrap();
    let err = crate::checkpoint(&target, &graph, None).unwrap_err();
    assert!(err.to_string().contains("changed on disk"), "{err}");
}

#[test]
#[expect(
    clippy::clone_on_ref_ptr,
    reason = "unsizing coercion blocks Arc::clone"
)]
fn a_crash_after_every_write_rolls_forward_over_the_selection() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    dotted(&*vfs);
    let tap = Tap::new(Arc::clone(&vfs));
    let target = on_vfs(tap.clone(), Arc::new(LineCodec::picking(&[".env"])));
    let graph = open(&target);
    crate::checkpoint(&target, &graph, None).unwrap();
    set_name(&graph, id_of(&graph, "Ada"), "Augusta");
    tap.fail_rename(".relate/manifest.json");
    let err = crate::checkpoint(&target, &graph, None).unwrap_err();
    assert!(err.to_string().contains("injected crash"), "{err}");

    let reopened = open(&on_vfs(
        Arc::clone(&vfs),
        Arc::new(LineCodec::picking(&[".env"])),
    ));
    assert_eq!(text(&*vfs, ".env"), "node ada Person Augusta\n");
    assert!(!vfs.exists(".relate/checkpoint-journal").unwrap());
    assert_eq!(id_of(&reopened, "Augusta"), id_of(&graph, "Augusta"));
}

#[test]
#[expect(
    clippy::clone_on_ref_ptr,
    reason = "unsizing coercion blocks Arc::clone"
)]
fn a_patch_never_overwrites_a_file_the_load_did_not_read() {
    for (picks, needle) in [
        (
            &[".env", "new.fake"][..],
            "the patch writes 'new.fake', which the folder holds but the load did not read; \
             the folder changed on disk",
        ),
        (
            &[".env"][..],
            "the patch path 'new.fake' is not one of the codec's selected files",
        ),
    ] {
        let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
        dotted(&*vfs);
        let tap = Tap::new(Arc::clone(&vfs));
        let codec = Arc::new(LineCodec::picking(picks));
        let target = on_vfs(tap.clone(), codec);
        let graph = open(&target);
        atomic_write(&*vfs, "new.fake", b"outside\n").unwrap();
        graph.begin_write().unwrap();
        graph
            .create_node(
                vec!["Person".into()],
                [("name".to_string(), Value::String("Mary".into()))].into(),
            )
            .unwrap();
        graph.commit_write();
        tap.take_published();
        let err = crate::checkpoint(&target, &graph, None).unwrap_err();
        assert!(err.to_string().contains(needle), "{needle}: {err}");
        assert_eq!(text(&*vfs, "new.fake"), "outside\n", "{needle}");
        assert!(tap.take_published().is_empty(), "{needle}: nothing written");
        assert!(!vfs.exists(".relate/checkpoint-journal").unwrap());
    }
}

#[test]
fn a_file_unselected_at_load_is_never_overwritten_once_selectable() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    dotted(&*vfs);
    // The codec selects `CODEOWNERS` too once `selectable` opens.
    let selectable = Arc::new(Mutex::new(false));
    let gate = Arc::clone(&selectable);
    let codec = LineCodec::new()
        .pick(move |path| path == ".env" || (path == "CODEOWNERS" && *gate.lock().unwrap()))
        .rewrite(|patch| {
            patch.writes.push(FolderFile {
                path: "CODEOWNERS".into(),
                bytes: b"* @mine\n".to_vec(),
            })
        });
    let codec = Arc::new(codec);
    let target = on_vfs(Arc::clone(&vfs), codec);
    let graph = open(&target);
    *selectable.lock().unwrap() = true;
    let err = crate::checkpoint(&target, &graph, None).unwrap_err();
    assert!(
        err.to_string().contains(
            "the patch writes 'CODEOWNERS', which the folder holds but the load did not read"
        ),
        "{err}"
    );
    assert_eq!(text(&*vfs, "CODEOWNERS"), "* @owners\n");
}

#[test]
#[expect(
    clippy::clone_on_ref_ptr,
    reason = "unsizing coercion blocks Arc::clone"
)]
fn a_delete_only_checkpoint_crashing_before_the_removal_rolls_back() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    dotted(&*vfs);
    let tap = Tap::new(Arc::clone(&vfs));
    let picks: &[&str] = &[".env", "sub/.env.local"];
    let target = on_vfs(tap.clone(), Arc::new(LineCodec::picking(picks)));
    let graph = open(&target);
    crate::checkpoint(&target, &graph, None).unwrap();
    let sidecar = read_to_vec(&*vfs, ".relate/manifest.json").unwrap();
    let grace = id_of(&graph, "Grace");
    graph.begin_write().unwrap();
    graph.delete_node(grace, true).unwrap();
    graph.commit_write();
    tap.fail_remove("sub/.env.local");
    let err = crate::checkpoint(&target, &graph, None).unwrap_err();
    assert!(err.to_string().contains("injected crash removing"), "{err}");
    assert!(vfs
        .exists(".relate/checkpoint-journal/intent.json")
        .unwrap());

    let reopened = open(&on_vfs(
        Arc::clone(&vfs),
        Arc::new(LineCodec::picking(picks)),
    ));
    assert_eq!(
        read_to_vec(&*vfs, ".relate/manifest.json").unwrap(),
        sidecar,
        "the old manifest governs"
    );
    assert!(!vfs.exists(".relate/checkpoint-journal").unwrap());
    assert_eq!(text(&*vfs, "sub/.env.local"), LOCAL);
    assert_eq!(id_of(&reopened, "Grace"), grace, "the deleted node is back");
}

#[test]
#[expect(
    clippy::clone_on_ref_ptr,
    reason = "unsizing coercion blocks Arc::clone"
)]
fn a_retried_checkpoint_recovers_a_failed_delete_before_its_census() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    dotted(&*vfs);
    let tap = Tap::new(Arc::clone(&vfs));
    let target = on_vfs(
        tap.clone(),
        Arc::new(LineCodec::picking(&[".env", "sub/.env.local"])),
    );
    let graph = open(&target);
    crate::checkpoint(&target, &graph, None).unwrap();
    let sidecar = read_to_vec(&*vfs, ".relate/manifest.json").unwrap();
    graph.begin_write().unwrap();
    graph.delete_node(id_of(&graph, "Grace"), true).unwrap();
    graph.commit_write();
    tap.fail_remove("sub/.env.local");
    crate::checkpoint(&target, &graph, None).unwrap_err();
    tap.stop_failing();

    assert!(vfs
        .exists(".relate/checkpoint-journal/intent.json")
        .unwrap());

    crate::checkpoint(&target, &graph, None).unwrap();
    assert_ne!(
        read_to_vec(&*vfs, ".relate/manifest.json").unwrap(),
        sidecar,
        "the retried checkpoint's census rolled the crash back and published"
    );
    assert!(!vfs.exists(".relate/checkpoint-journal").unwrap());
    assert!(!vfs.exists("sub/.env.local").unwrap());
    let reopened = open(&on_vfs(
        Arc::clone(&vfs),
        Arc::new(LineCodec::picking(&[".env"])),
    ));
    assert_eq!(
        names_by_id(&reopened).into_values().collect::<Vec<_>>(),
        ["Ada"]
    );
}

/// A never-bootstrapped folder's evidence is the store's codec's
/// (ADR-0807): a visible file it selects, at any depth — never one it
/// does not select, one under a hidden directory, or the store's own.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn unbootstrapped_evidence_is_a_visible_file_the_codec_selects() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    dotted(&*vfs);
    atomic_write(&*vfs, "notes.txt", b"not the codec's").unwrap();
    let target = on_vfs(Arc::clone(&vfs), lines());
    assert!(!super::super::has_unbootstrapped_evidence(&target).unwrap());
    atomic_write(&*vfs, "deep/er/b.fake", B.as_bytes()).unwrap();
    assert!(super::super::has_unbootstrapped_evidence(&target).unwrap());
}
