//! The label-key suite (ADR-0806): a file's `labels:` entries are
//! claims on those labels' identities, so the vault's one identity
//! rule — the key property mirrors the file's name segment, and a
//! `(label, key value)` pair is unique across the files that carry it
//! — holds for every carrier, on the load and the checkpoint alike.

use super::{int, node_by_name, open_markdown, props, string};
use crate::codec::SnapshotCodecKind;
use crate::vfs::read_to_vec;
use relate_core::{Node, Value};
use relate_executor::Graph;
use std::sync::Arc;

fn open(dir: &std::path::Path) -> Result<Graph, relate_core::Error> {
    open_markdown(dir).map(|(_, graph)| graph)
}

/// The committed ontology declaring both labels keyed by `name`.
const NAME_KEY_ONTOLOGY: &str = r#"schema: https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json
id: label-key-vault
version: "1"
nodes:
  wiki:
    label: wiki
    properties:
      name: { type: STRING, key: true }
  log:
    label: log
    properties:
      name: { type: STRING, key: true }
relationships:
  logged:
    type: LOGGED
    from: { node: log }
    to: { node: wiki }
"#;

/// The committed ontology declaring :wiki keyed by `slug` — a key a
/// claiming file does not carry for free, so the mirror validation and
/// the missing-key insert are both visible.
const SLUG_KEY_ONTOLOGY: &str = r#"schema: https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json
id: label-key-vault
version: "1"
nodes:
  wiki:
    label: wiki
    properties:
      slug: { type: STRING, key: true }
  log:
    label: log
    properties:
      name: { type: STRING, key: true }
relationships:
  logged:
    type: LOGGED
    from: { node: log }
    to: { node: wiki }
"#;

/// The pairing shape the rule refuses: a directory file and a claiming
/// file both carrying `(wiki, transformer)` — the claiming file
/// forges a second identity under a label it holds no file in.
fn write_pairing_vault(root: &std::path::Path) {
    let wiki = root.join("wiki");
    let log = root.join("log");
    std::fs::create_dir_all(&wiki).unwrap();
    std::fs::create_dir_all(&log).unwrap();
    std::fs::write(
        wiki.join("transformer.md"),
        "---\ntype: wiki\nname: transformer\n---\n",
    )
    .unwrap();
    std::fs::write(
        log.join("transformer.md"),
        "---\ntype: log\nname: transformer\nlabels:\n  - wiki\n---\n",
    )
    .unwrap();
}

#[test]
fn a_duplicate_label_key_refuses_naming_both_paths_with_and_without_a_declared_key() {
    // The refusal holds whatever resolved the key — the value-matching
    // inference without a committed ontology and a declared key alike —
    // because the rule is over the resolved key map, never over its
    // source.
    let dir = tempfile::tempdir().unwrap();
    write_pairing_vault(dir.path());
    let refused = open(dir.path()).unwrap_err().to_string();
    assert!(
        refused.contains(
            "log/transformer.md: label 'wiki' with key value 'transformer' is already \
             carried by wiki/transformer.md"
        ),
        "the duplicate names both files: {refused}"
    );

    let declared = tempfile::tempdir().unwrap();
    write_pairing_vault(declared.path());
    std::fs::write(declared.path().join("ontology.yaml"), NAME_KEY_ONTOLOGY).unwrap();
    let refused = open(declared.path()).unwrap_err().to_string();
    assert!(
        refused.contains("is already carried by wiki/transformer.md")
            && refused.contains("log/transformer.md"),
        "the declared key refuses the same duplicate: {refused}"
    );
}

/// A walked `wiki/` label plus one claiming `log/` file: `log/x.md`
/// carries `labels: [wiki]` and the given extra frontmatter line, so a
/// test spells only the claim's own key property.
fn write_claiming_vault(root: &std::path::Path, claim_key_line: &str) {
    let wiki = root.join("wiki");
    let log = root.join("log");
    std::fs::create_dir_all(&wiki).unwrap();
    std::fs::create_dir_all(&log).unwrap();
    std::fs::write(wiki.join("entry.md"), "---\ntype: wiki\nslug: entry\n---\n").unwrap();
    std::fs::write(
        log.join("x.md"),
        format!("---\ntype: log\nname: x\nlabels:\n  - wiki\n{claim_key_line}---\n"),
    )
    .unwrap();
}

#[test]
fn a_declared_extra_label_key_mismatch_refuses_and_a_missing_one_takes_the_name_segment() {
    // The mirror rule over an extra label: the declared key of the
    // claimed label must sanitize to the claiming file's own name
    // segment. A disagreeing present value refuses the open naming the
    // property, the claimed label, and the filename — carrying the one
    // key-choice remedy, the same suffix the checkpoint twin appends;
    // a missing one takes the segment, and the node loads carrying
    // the label with the key.
    let mismatch = tempfile::tempdir().unwrap();
    write_claiming_vault(mismatch.path(), "slug: not-x\n");
    std::fs::write(mismatch.path().join("ontology.yaml"), SLUG_KEY_ONTOLOGY).unwrap();
    let refused = open(mismatch.path()).unwrap_err().to_string();
    let remedy = relate_codec_markdown::key_property_remedy("wiki");
    assert!(
        refused.contains(
            "log/x.md: key property 'slug' of label :wiki value 'not-x' does not match its \
             filename 'x'"
        ),
        "the mismatched declared key refuses: {refused}"
    );
    assert!(
        refused.ends_with(&remedy),
        "the mismatch carries the key-choice remedy: {refused}"
    );

    for (case, claim_key_line) in [("a matching value", "slug: x\n"), ("an absent value", "")] {
        let dir = tempfile::tempdir().unwrap();
        write_claiming_vault(dir.path(), claim_key_line);
        std::fs::write(dir.path().join("ontology.yaml"), SLUG_KEY_ONTOLOGY).unwrap();
        let graph = open(dir.path()).unwrap();
        let x = node_by_name(&graph, "x");
        assert_eq!(
            x.labels(),
            &["log".to_string(), "wiki".to_string()],
            "{case}: the claim loads the label"
        );
        assert_eq!(
            x.properties().get("slug").and_then(Value::as_string),
            Some("x"),
            "{case}: the claimed label's key mirrors the name segment"
        );
    }
}

#[test]
fn a_link_target_already_claimed_as_a_label_refuses_naming_the_link_file_and_the_claimer() {
    // The link half: `wiki/` is walked by another file, so the label
    // owns its namespace, and `(wiki, transformer)` carries no
    // directory file — a link to it would stub a second carrier over
    // the identity `log/transformer.md` already claims. The refusal
    // names the file holding the link, the target, and the claimer.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for label in ["wiki", "log"] {
        std::fs::create_dir_all(root.join(label)).unwrap();
    }
    std::fs::write(
        root.join("wiki/entry.md"),
        "---\ntype: wiki\nname: entry\n---\n",
    )
    .unwrap();
    std::fs::write(
        root.join("log/transformer.md"),
        "---\ntype: log\nname: transformer\nlabels:\n  - wiki\n---\n",
    )
    .unwrap();
    std::fs::write(
        root.join("log/note.md"),
        "---\ntype: log\nname: note\nMENTIONS:\n  - \"[[wiki/transformer]]\"\n---\n",
    )
    .unwrap();
    let refused = open(root).unwrap_err().to_string();
    assert!(
        refused.contains("log/note.md")
            && refused.contains("[[wiki/transformer]]")
            && refused.contains("log/transformer.md"),
        "the refusal names the link file, the target, and the claimer: {refused}"
    );
}

#[test]
fn fold_variant_claims_of_one_label_collide() {
    // A claim joins the label's namespace through the vault's one
    // identity relation: `Spec` and `SPEC` are the same claim as the
    // walked `spec`, and two files claiming the one identity refuse —
    // naming both, whatever spelling each used.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for dir_name in ["spec", "adr", "decision"] {
        std::fs::create_dir_all(root.join(dir_name)).unwrap();
    }
    std::fs::write(
        root.join("spec/two.md"),
        "---\ntype: spec\nname: two\n---\n",
    )
    .unwrap();
    std::fs::write(
        root.join("adr/one.md"),
        "---\ntype: adr\nname: one\nlabels:\n  - Spec\n---\n",
    )
    .unwrap();
    std::fs::write(
        root.join("decision/one.md"),
        "---\ntype: decision\nname: one\nlabels:\n  - SPEC\n---\n",
    )
    .unwrap();
    let refused = open(root).unwrap_err().to_string();
    assert!(
        refused.contains("label 'spec' with key value 'one' is already carried by adr/one.md")
            && refused.contains("decision/one.md"),
        "the case-variant claims collide through the fold: {refused}"
    );
}

/// One memory-store checkpoint over a `:Wiki`-primary node (keyed by
/// `slug` through the inference — it is the first candidate the node
/// carries as a string) plus a `:Log`-primary node claiming `:Wiki`
/// with the given properties — the claimer's own key choice (`:Log`
/// keyed by `name`) or its claimed label's key, whichever breaks
/// first; the answer is the checkpoint's refusal text.
fn checkpoint_refusal(claiming: &[(&str, Value)]) -> String {
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Markdown).unwrap();
    let graph = Graph::default();
    graph
        .load_checkpoint_node(Node::new(
            1,
            Arc::new(vec!["Wiki".into()]),
            props(&[("slug", string("transformer"))]),
        ))
        .unwrap();
    graph
        .load_checkpoint_node(Node::new(
            2,
            Arc::new(vec!["Log".into(), "Wiki".into()]),
            props(claiming),
        ))
        .unwrap();
    graph.set_next_node_id(3);
    graph.set_commit_ts(1);
    crate::checkpoint(&store, &graph, None)
        .unwrap_err()
        .to_string()
}

#[test]
fn the_checkpoint_refuses_duplicate_mismatched_and_missing_extra_label_keys() {
    // The write-side twin: a committed graph must reopen, so a node
    // claiming a keyed label carries that label's key — sanitizing to
    // the planned filename — and the `(label, key value)` pair stays
    // unique across the nodes that carry it. The load fills a missing
    // key; the checkpoint refuses one, the primary precedent.
    let mismatch = checkpoint_refusal(&[("name", string("x")), ("slug", string("not-x"))]);
    assert!(
        mismatch.contains(
            "node 2: key property 'slug' of label :Wiki value 'not-x' does not match its \
             filename 'x'"
        ),
        "the mismatched extra key refuses: {mismatch}"
    );

    let missing = checkpoint_refusal(&[("name", string("x"))]);
    assert!(
        missing.contains("node 2 has no 'slug' property for the :Wiki it carries"),
        "the missing extra key refuses: {missing}"
    );

    let duplicate = checkpoint_refusal(&[
        ("name", string("transformer")),
        ("slug", string("transformer")),
    ]);
    assert!(
        duplicate.contains(
            "node 2: label 'Wiki' with key value 'transformer' is already carried by node 1"
        ),
        "the duplicate claim refuses naming both nodes: {duplicate}"
    );
}

#[test]
fn key_choice_refusals_name_the_committed_ontology_file() {
    // The refusals that fire on the choice of key property carry the one
    // remedy suffix (REL8-1997): the committed ontology file declares
    // per-label keys, so a bad learned-or-inferred key is fixable by
    // declaration. The expected suffix is the helper's own output.
    let remedy = relate_codec_markdown::key_property_remedy("Log");
    #[allow(clippy::type_complexity)]
    let cases: [(&str, &[(&str, Value)], &str); 3] = [
        ("missing key property", &[], "has no 'name' property"),
        (
            "non-string key value",
            &[("name", int(42))],
            "key property 'name' must be a string",
        ),
        (
            "empty key value",
            &[("name", string(""))],
            "no representable characters",
        ),
    ];
    for (case, claiming, lead) in cases {
        let err = checkpoint_refusal(claiming);
        assert!(err.contains(lead), "{case}: {err}");
        assert!(err.ends_with(&remedy), "{case}: {err}");
    }
}

#[test]
fn an_honest_log_wiki_claim_round_trips() {
    // The honest shape: a log file claims :wiki, whose key is `slug`;
    // the load fills the missing key with the file's name segment, the
    // checkpoint renders it, and the cycle reopens identically — an
    // idempotent re-checkpoint changes no guarded byte.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_claiming_vault(root, "");
    let (store, graph) = open_markdown(root).unwrap();
    let x = node_by_name(&graph, "x");
    assert_eq!(
        x.labels(),
        &["log".to_string(), "wiki".to_string()],
        "the claim loads the label"
    );
    assert_eq!(
        x.properties().get("slug").and_then(Value::as_string),
        Some("x"),
        "the load inserts the claimed label's key from the name segment"
    );

    crate::checkpoint(&store, &graph, None).unwrap();
    let rendered = String::from_utf8(read_to_vec(&*store.vfs(), "log/x.md").unwrap()).unwrap();
    assert!(
        rendered.contains("labels:\n  - wiki\n") && rendered.contains("slug: x\n"),
        "the checkpoint renders the claim and its key: {rendered}"
    );

    let (reloaded, _) = crate::open_store::<Graph>(&store).unwrap();
    let x = node_by_name(&reloaded, "x");
    assert_eq!(
        x.labels(),
        &["log".to_string(), "wiki".to_string()],
        "the claim survives the reload"
    );
    assert_eq!(
        x.properties().get("slug").and_then(Value::as_string),
        Some("x"),
        "the claimed key survives the reload"
    );
    crate::checkpoint(&store, &reloaded, None).unwrap();
    let again = String::from_utf8(read_to_vec(&*store.vfs(), "log/x.md").unwrap()).unwrap();
    assert_eq!(again, rendered, "the re-checkpoint is byte-stable");
}

/// The stub-seam vault (ADR-0806's enforced set): `log/x.md` claims
/// :wiki and links `[[wiki/foo]]`, and no `wiki/` directory exists —
/// the label is carried only by the link's stub. The claim key line
/// spells the claiming file's own `wiki` key property (`name`, the
/// stub's default) when the arm needs one; `title` keys :log, so the
/// claim's key is never the claimer's own directory key for free.
fn write_link_stubbed_vault(root: &std::path::Path, claim_key_line: &str) {
    let log = root.join("log");
    std::fs::create_dir_all(&log).unwrap();
    std::fs::write(
        log.join("x.md"),
        format!(
            "---\ntype: log\ntitle: x\nlabels:\n  - wiki\n{claim_key_line}MENTIONS:\n  - \
             \"[[wiki/foo]]\"\n---\n"
        ),
    )
    .unwrap();
}

#[test]
fn a_claim_on_a_link_stubbed_label_refuses_at_load_when_its_key_does_not_satisfy_it() {
    // No wiki/ directory exists — the label is carried only by the
    // [[wiki/foo]] stub — so before the enforced-set rule this vault
    // opened fine and stranded its first checkpoint. The load's second
    // stage refuses it with the one mirror refusal, naming the
    // property, the label, and the filename, remedy suffix included.
    let dir = tempfile::tempdir().unwrap();
    write_link_stubbed_vault(dir.path(), "name: not-x\n");
    let refused = open(dir.path()).unwrap_err().to_string();
    assert!(
        refused.contains(
            "log/x.md: key property 'name' of label :wiki value 'not-x' does not match its \
             filename 'x'"
        ),
        "the stub-carried claim refuses at the open: {refused}"
    );
    assert!(
        refused.ends_with(&relate_codec_markdown::key_property_remedy("wiki")),
        "the refusal carries the key-choice remedy: {refused}"
    );
}

#[test]
fn a_claim_colliding_with_a_link_stub_refuses_naming_both_carriers() {
    // The uniqueness arm over the link pass's stubs: the first claimer
    // (`log/x.md`) owns the §2 substitution, so a link naming the
    // second claimer's identity stubs a carrier over it — and the
    // load's second stage refuses naming the claiming file and the
    // stub's node, never stranding the checkpoint to fail on the same
    // pair.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for label in ["log", "other"] {
        std::fs::create_dir_all(root.join(label)).unwrap();
    }
    std::fs::write(
        root.join("log/x.md"),
        "---\ntype: log\nname: x\nlabels:\n  - wiki\n---\n",
    )
    .unwrap();
    std::fs::write(
        root.join("other/z.md"),
        "---\ntype: other\nname: z\nlabels:\n  - wiki\n---\n",
    )
    .unwrap();
    std::fs::write(
        root.join("log/note.md"),
        "---\ntype: log\nname: note\nMENTIONS:\n  - \"[[wiki/z]]\"\n---\n",
    )
    .unwrap();
    let refused = open(root).unwrap_err().to_string();
    assert!(
        refused.contains("other/z.md")
            && refused.contains(
                "label 'wiki' with key value 'z' is already carried by the stub of the link \
                     [[wiki/z]]"
            ),
        "the claim over the stub refuses naming both carriers: {refused}"
    );
}

#[test]
fn an_honest_claim_on_a_link_stubbed_label_round_trips_through_the_stub_directory() {
    // Both fill arms of the second stage — a present mirroring value
    // and a missing one the load inserts — load, checkpoint, and
    // reload identically: the checkpoint materializes the stub's
    // wiki/ directory, and the next open walks it, so the claim
    // validates against the walked label one pass earlier and the
    // re-checkpoint is byte-stable.
    for (case, claim_key_line) in [("a present value", "name: x\n"), ("an absent value", "")] {
        let dir = tempfile::tempdir().unwrap();
        write_link_stubbed_vault(dir.path(), claim_key_line);
        let (store, graph) = open_markdown(dir.path()).unwrap();
        let x = node_by_name(&graph, "x");
        assert_eq!(
            x.labels(),
            &["log".to_string(), "wiki".to_string()],
            "{case}: the stub-carried claim loads the label"
        );
        assert_eq!(
            x.properties().get("name").and_then(Value::as_string),
            Some("x"),
            "{case}: the claim carries the stub label's key"
        );

        crate::checkpoint(&store, &graph, None).unwrap();
        let stub = String::from_utf8(read_to_vec(&*store.vfs(), "wiki/foo.md").unwrap()).unwrap();
        assert!(
            stub.contains("name: foo"),
            "{case}: the checkpoint materializes the stub's own file: {stub}"
        );
        let rendered = String::from_utf8(read_to_vec(&*store.vfs(), "log/x.md").unwrap()).unwrap();
        assert!(
            rendered.contains("labels:\n  - wiki\n") && rendered.contains("name: x\n"),
            "{case}: the checkpoint renders the claim and its key: {rendered}"
        );

        let (reloaded, _) = crate::open_store::<Graph>(&store).unwrap();
        let x = node_by_name(&reloaded, "x");
        assert_eq!(
            x.labels(),
            &["log".to_string(), "wiki".to_string()],
            "{case}: the claim survives the reload, now walked-label enforced"
        );
        assert_eq!(
            x.properties().get("name").and_then(Value::as_string),
            Some("x"),
            "{case}: the claimed key survives the reload"
        );
        crate::checkpoint(&store, &reloaded, None).unwrap();
        let again = String::from_utf8(read_to_vec(&*store.vfs(), "log/x.md").unwrap()).unwrap();
        assert_eq!(again, rendered, "{case}: the re-checkpoint is byte-stable");
    }
}
