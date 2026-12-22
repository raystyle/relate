//! The decode path (ADR-0406 §4, ADR-0877): parse the selected vault
//! files into the keyed graph the host installs — schema inference,
//! frontmatter classification, stub materialization, embeddings, and the
//! fold rules.
//!
//! Extracted from `mod.rs` (the no-1k-line rule, LABS-311); the
//! identity-resolution cluster (stable-id restoration, target
//! resolution, the link pass) sits beside it in [`ids`] and the
//! label-key rule's load stages in [`label_keys`], mirroring how
//! `tests.rs` does; the rule's carrier-agnostic core (ADR-0806)
//! lives in [`super::label_keys`].

use std::collections::{BTreeMap, BTreeSet};

use relate_core::Result;
use relate_markdown as md;
use relate_model::folder_codec::value_marker::{decode_props, PropsDecodeError};
use relate_model::folder_codec::{CodecGraph, CodecNode, CodecOntology, FolderFile};
use relate_model::{CypherValue, IndexMap};
use serde_json::Value as Json;

use super::ontology;
use super::record::{LearnedSchema, MarkdownRecord};
use super::vault::{root_file, stem};
use super::MarkdownBodyProperties;
use super::VAULT_LABEL;

mod ids;
mod label_keys;

use ids::{resolve_links_and_stubs, KeyIndex, Links};
use label_keys::{enforce_label_keys, enforce_stub_label_keys};

/// One parsed node file plus its vault identity. The key's segments
/// are carried structured — `label` and `name` — set once where the
/// key is built, so no consumer re-splits the composite. The root-file
/// fact stays on the walked entry (the derivation site consults it
/// once, where the label is derived); it is not re-carried here.
struct ParsedFile {
    path: String,
    key: String,
    label: String,
    /// The key's name segment (the filename without `.md`).
    name: String,
    doc: md::NodeDoc,
}

/// One file's frontmatter, split and parsed once (ADR-0406 §6, as
/// amended by ADR-0746): every pass — link evidence,
/// undeclared-map-link rejection, and the node parse — consults this;
/// none re-parses the yaml.
struct Frontmatter<'a> {
    file: &'a FolderFile,
    body: &'a str,
    /// The parsed block, or `None` when the file has no frontmatter
    /// block (the body-only file — a shape of the grammar, not a
    /// failure). A present block that does not parse fails the open in
    /// [`read_frontmatter`], so no consumer ever sees a third state.
    root: Option<Json>,
}

/// The walked file's frontmatter: decode the raw bytes, then cross
/// the one split-and-parse boundary ([`md::parse_frontmatter`]) — the
/// wrapper adds the decode and the `VaultFile` carrier, never a second
/// parse_frontmatter one layer above the boundary it calls.
fn read_frontmatter(file: &FolderFile) -> Result<Frontmatter<'_>> {
    // UTF-8 first — the walk hands raw bytes — then the one
    // split-and-parse boundary every caller crosses (ADR-0746): a
    // present block that does not parse fails the open here, naming
    // the file and the parser's message with its line — the same
    // fail-closed shape as the key-mismatch refusal. A body-only load
    // would drop every property and every outgoing edge the file
    // declares while fulltext still finds its body: the silent
    // degradation this boundary refuses.
    let text = std::str::from_utf8(&file.bytes)
        .map_err(|e| md::vault_error(format!("{} is not UTF-8: {e}", file.path)))?;
    let (root, body) = md::parse_frontmatter(text, &file.path)?;
    Ok(Frontmatter { file, body, root })
}

/// Per-key link evidence across the whole vault, computed in one scan
/// of the parsed frontmatter (ADR-0406 §2): which keys some file
/// declares with a bare wikilink — the only shape evidence the
/// vocabulary ever accepts — and which (file, key) sites hold map-form
/// link entries. The vocabulary extension consults the first, the
/// undeclared-map rejection the pair: one traversal, one home for the
/// classification evidence.
struct LinkEvidence {
    /// Keys some file declares with a bare wikilink.
    bare: BTreeSet<String>,
    /// (file, key) sites holding map-form link entries, in walk order.
    map_form_sites: Vec<(String, String)>,
}

/// The one evidence scan (ADR-0406 §2): for every frontmatter key
/// holding a list, whether any entry is a bare wikilink (the
/// declaration) and whether any is a map-form link entry.
fn link_evidence(frontmatter: &[Frontmatter<'_>]) -> LinkEvidence {
    let mut bare = BTreeSet::new();
    let mut map_form_sites = Vec::new();
    for fm in frontmatter {
        // Absent frontmatter is no evidence; a present block that did
        // not parse never reaches here — the open refused it in
        // `read_frontmatter`.
        let Some(Json::Object(map)) = &fm.root else {
            continue;
        };
        for (key, value) in map {
            let Some(items) = value.as_array() else {
                continue;
            };
            // One bare wikilink entry is the declaration (the error
            // text for the ambiguous case says "use a bare link");
            // map-only lists never self-evidence (ADR-0406 §2).
            if items.iter().any(|item| {
                item.as_str()
                    .is_some_and(|raw| md::parse_link(raw).is_some())
            }) {
                bare.insert(key.clone());
            }
            // A map entry whose `target` parses as a wikilink is
            // link-shaped — the undeclared-map rejection's input.
            if items.iter().any(|item| {
                matches!(item, Json::Object(map) if map
                    .get(md::KEY_TARGET)
                    .and_then(Json::as_str)
                    .and_then(md::parse_link)
                    .is_some())
            }) {
                map_form_sites.push((fm.file.path.clone(), key.clone()));
            }
        }
    }
    LinkEvidence {
        bare,
        map_form_sites,
    }
}

impl LinkEvidence {
    /// A map-form entry (or any non-bare shape) under a key the
    /// vocabulary does not know is the one bootstrap ambiguity that
    /// fails closed (ADR-0406 §2: declare it or use a bare link
    /// somewhere) — at the first site, in walk order.
    fn reject_undeclared_map_links(&self, vocabulary: &BTreeSet<String>) -> Result<()> {
        for (path, key) in &self.map_form_sites {
            if vocabulary.contains(key) {
                continue;
            }
            return Err(md::vault_error(format!(
                "{path}: '{key}' holds map-form link entries but no file declares the \
                 relationship type with a bare wikilink; declare it or use a bare link"
            )));
        }
        Ok(())
    }
}

/// Resolve the per-label key properties into `learned` (ADR-0406 §2,
/// ADR-0875): keep keys the learned schema already holds and infer only
/// walked labels it does not know, skipping each label's body
/// properties.
fn infer_keys(
    parsed: &[ParsedFile],
    bodies: &MarkdownBodyProperties,
    learned: &mut BTreeMap<String, String>,
) {
    let mut by_label: BTreeMap<&str, Vec<&ParsedFile>> = BTreeMap::new();
    for file in parsed {
        by_label.entry(&file.label).or_default().push(file);
    }
    for (label, files) in by_label {
        if learned.contains_key(label) {
            continue;
        }
        let entries: Vec<(&BTreeMap<String, Json>, &str)> = files
            .iter()
            .map(|file| (&file.doc.properties, file.name.as_str()))
            .collect();
        let key = super::infer_key_for_load(&entries, bodies, label)
            .unwrap_or_else(|| super::DEFAULT_KEY_PROPERTY.to_string());
        learned.insert(label.to_string(), key);
    }
}

/// The one identity derivation (ADR-0406 §2, ADR-0647): split the
/// disk-derived stem into the (label, name) pair — a root file keys
/// under the implicit label, its disk path stays the bare
/// root-relative path — compose both segments to the canonical NFC
/// spelling (a filename a normalizing copy tool left decomposed still
/// resolves; the key property, vault key and checkpoint plan all carry
/// the one canonical form, so the next checkpoint renames the file to
/// it), refuse the reserved-label collision on the codec's one
/// identity relation, and join the composite vault key, never
/// re-split.
fn vault_identity(path: &str) -> Result<(String, String, String)> {
    let (label, name) = if root_file(path) {
        (VAULT_LABEL.to_string(), md::compose(stem(path)))
    } else {
        let (label, name) = stem(path).split_once('/').ok_or_else(|| {
            md::vault_error(format!("node file outside a label directory: {path}"))
        })?;
        (md::compose(label), md::compose(name))
    };
    // The reserved-label collision at the one site where
    // `(label, root_file())` is derived, asked of the codec's one
    // root-label home ([`super::is_root_label`] — the same fold every
    // other consumer asks): a label directory whose name folds to the
    // implicit root label (`vault/`, `VAULT/`) collides
    // case-insensitively with the root files' `:Vault` namespace and
    // fails closed here.
    if !root_file(path) && super::is_root_label(&label) {
        return Err(md::vault_error(format!(
            "{path}: label directory '{label}' collides with the reserved implicit root \
             label '{VAULT_LABEL}'; rename the label or the file location"
        )));
    }
    let key = super::vault_key(&label, &name);
    Ok((label, name, key))
}

/// Load phase 1's output — the canonical vault: the fold-canonicalized
/// files plus the canonicalization pass's fold→canonical-label table
/// (the walked-label fact's one home, which the link pass's
/// primary-label resolution consults instead of re-deriving it). The
/// per-label keys live in `learned.keys` alone; the label-key rule's
/// state stays in [`label_keys::LabelKeyStage`].
struct CanonicalVault {
    files: Vec<ParsedFile>,
    label_folds: BTreeMap<String, String>,
}

/// Load phase 1 (ADR-0406 §2/§6, as amended by ADR-0746): parse every
/// file once — a present-but-unparseable frontmatter block fails the
/// open in [`read_frontmatter`] — canonicalize case-folded identities
/// (the loser of a case-only duplicate drops, its fold recorded as the
/// load's warning), bind any committed ontology key declarations, and
/// infer the remaining per-label key properties over the canonical
/// walked labels (so mixed-case label directories group under their
/// fold-survivor spelling instead of splitting the learned key).
/// `bodies` is the resolved body-property configuration (ADR-0460):
/// each file's label picks its ordered list. The vault-committed
/// ontology (ADR-0649), when the vault carries one, seeds its
/// relationship vocabulary into the classification before the parse
/// runs and binds its key declarations against the fold-canonical
/// walked labels before inference fills the remainder — the whole
/// committed feature lives inside this phase, never as branches
/// flanking it in the orchestrator. Returns the canonical vault
/// ([`CanonicalVault`]); `learned` accumulates the fold records and
/// resolved per-label keys. The label-key rule's first stage runs
/// beside this phase, as a visible call in the orchestrator over the
/// phase's outputs.
fn parse_and_canonicalize_files(
    frontmatter: &[Frontmatter<'_>],
    learned: &mut LearnedSchema,
    bodies: &MarkdownBodyProperties,
    committed: Option<&ontology::VaultOntology>,
) -> Result<CanonicalVault> {
    // The classification vocabulary: the learned schema's set extended
    // by this open's bare-link evidence (drift regenerates the schema)
    // — and seeded first by the committed ontology's declared
    // relationship types (map-form entries under a declared type are
    // declared, ADR-0649 §2), so the file's declarations feed the same
    // fact every other source feeds.
    if let Some(ontology) = committed {
        ontology.seed_vocabulary(learned);
    }
    let evidence = link_evidence(frontmatter);
    let mut vocabulary = learned.rel_types.clone();
    vocabulary.extend(evidence.bare.iter().cloned());
    evidence.reject_undeclared_map_links(&vocabulary)?;

    // `frontmatter` alone carries the rows — each `Frontmatter` holds
    // its own `file` reference (one carrier, no positional pairing to
    // keep in step).
    let mut parsed = Vec::with_capacity(frontmatter.len());
    for fm in frontmatter {
        let file = fm.file;
        let (label, name, vault_key) = vault_identity(&file.path)?;
        // The already-parsed root (or `None` for the body-only file)
        // feeds the node parse — the classification pass's one parse,
        // never a second. The label's body list resolves once for both
        // states. The walked path is the `file` argument, so the
        // authored node-parse error names the actual file under the
        // crate's one prefix — the same shape the frontmatter stage
        // produces one loop earlier.
        let body_list = bodies.resolve(&label);
        let doc = md::parse_node_doc_root(
            &label,
            &file.path,
            fm.root.clone(),
            fm.body,
            &vocabulary,
            body_list,
        )?;
        parsed.push(ParsedFile {
            path: file.path.clone(),
            key: vault_key,
            label,
            name,
            doc,
        });
    }

    let (parsed, label_folds) = canonicalize_by_fold(parsed, learned);

    // The committed key declarations bind against the fold-canonical
    // walked labels before inference runs (ADR-0649 §2): a declaration
    // whose label differs only in case or normalization from a label
    // directory binds to the walked canonical spelling, overriding any
    // stale sidecar record; a forward declaration — a label the vault
    // does not carry yet — stays inert. Inference then fills only the
    // walked labels the schema still does not know.
    if let Some(ontology) = committed {
        ontology.bind_keys(&label_folds, &mut learned.keys);
    }
    infer_keys(&parsed, bodies, &mut learned.keys);
    label_keys::refuse_body_property_keys(&parsed, &learned.keys, bodies)?;
    Ok(CanonicalVault {
        files: parsed,
        label_folds,
    })
}

/// The canonicalization pass (ADR-0406 §2), one home: the canonical
/// label and the canonical key are both the first spelling in path
/// order, and a case-only duplicate row is dropped right here — its
/// fold recorded as the load's warning. Later passes never re-split or
/// re-derive the identity: the structured (label, name) fields are the
/// composite key's one spelling, and the fold→canonical-label table
/// built along the way is returned with the files — the walked-label
/// fact's one home, consulted by the link pass's primary-label
/// resolution instead of being re-derived there.
fn canonicalize_by_fold(
    parsed: Vec<ParsedFile>,
    learned: &mut LearnedSchema,
) -> (Vec<ParsedFile>, BTreeMap<String, String>) {
    // First occurrence in path order decides everything: the canonical
    // label per fold (the table this pass returns — its payload is
    // read downstream), and the surviving key — a key fold already
    // seen drops its file right here, the fold recorded as the load's
    // warning. No per-fold canonical-key payload: nothing downstream
    // reads one, first occurrence is the whole decision.
    let mut label_by_fold: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_key_folds: BTreeSet<(String, String)> = BTreeSet::new();
    let mut canonical: Vec<ParsedFile> = Vec::with_capacity(parsed.len());
    for mut file in parsed {
        let label_fold = md::fold_case(&file.label);
        let canonical_label = label_by_fold
            .entry(label_fold.clone())
            .or_insert_with(|| file.label.clone());
        if !seen_key_folds.insert((label_fold, md::fold_case(&file.key))) {
            learned.folded_keys.insert(file.path.clone());
            continue;
        }
        file.label = canonical_label.clone();
        file.key = super::vault_key(&file.label, &file.name);
        canonical.push(file);
    }
    (canonical, label_by_fold)
}

/// A property map in the frontmatter's tagged JSON, decoded through the
/// store's value encoding into the exchange's form; a failure names its
/// carrier.
fn exchange_props<'a>(
    props: impl IntoIterator<Item = (&'a String, &'a Json)>,
    value_encoding: u64,
    carrier: impl FnOnce() -> String,
) -> Result<IndexMap<String, CypherValue>> {
    decode_props(props, value_encoding)
        .map_err(|e| md::vault_error(format!("{}: {}", carrier(), storage(e))))
}

/// A property decode failure as the storage error the engine's other
/// tagged-value readers raise.
fn storage(error: PropsDecodeError) -> relate_core::Error {
    relate_core::Error::storage(error.to_string())
}

/// One parsed file's node row: the key-mirrored properties decoded
/// through the store's value encoding (the two label-key stages own the
/// complete key-mirror rule and both ran ahead of the node pass), and
/// the label merge/sort/dedup.
fn node_row(file: &ParsedFile, value_encoding: u64) -> Result<CodecNode> {
    let props = exchange_props(&file.doc.properties, value_encoding, || file.path.clone())?;
    let mut labels = vec![file.label.clone()];
    labels.extend(file.doc.extra_labels.iter().cloned());
    labels.sort();
    labels.dedup();
    Ok(CodecNode {
        key: file.key.clone(),
        labels,
        props,
    })
}

/// Embeddings back onto their nodes (ADR-0406 §3) — derived state,
/// keyed `"<vault key>#<property>"` in the codec's state (a store with
/// no sidecar has none to restore).
fn restore_embeddings(
    nodes: &mut [CodecNode],
    record: &MarkdownRecord,
    value_encoding: u64,
) -> Result<()> {
    if record.embeddings.is_empty() {
        return Ok(());
    }
    let by_key: BTreeMap<String, usize> = nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.key.clone(), index))
        .collect();
    for (embedding_key, value) in &record.embeddings {
        let Some(&index) = by_key.get(&embedding_key.vault_key) else {
            continue;
        };
        let decoded =
            decode_props([(&embedding_key.property, value)], value_encoding).map_err(|e| {
                md::vault_error(format!(
                    "restoring embedding '{embedding_key}': {}",
                    storage(e)
                ))
            })?;
        nodes[index].props.extend(decoded);
    }
    Ok(())
}

/// Decode the selected vault files into the keyed graph (ADR-0406 §4,
/// ADR-0877): one frontmatter parse per file, the learned schema
/// regenerated with this load's evidence and seeded by the committed
/// ontology, the label-key rule's two stages around the link pass, the
/// stubs after the walked nodes (in link order), and the embeddings the
/// record holds. Returns the graph beside the record as the load leaves
/// it: the regenerated learned schema and the body configuration in the
/// form the sidecar records.
pub(super) fn decode(
    files: &[FolderFile],
    ontology: Option<&CodecOntology>,
    record: MarkdownRecord,
    explicit_bodies: Option<&MarkdownBodyProperties>,
    value_encoding: u64,
) -> Result<(CodecGraph, MarkdownRecord)> {
    let frontmatter: Vec<Frontmatter<'_>> = files
        .iter()
        .map(read_frontmatter)
        .collect::<Result<Vec<_>>>()?;
    let vault_ontology = ontology::vault_ontology(ontology)?;
    let mut learned = record.learned.clone();
    let super::ResolvedBodies {
        materialized: bodies,
        recorded,
    } = super::resolve_bodies(explicit_bodies, &record.bodies)?;
    let mut canonical =
        parse_and_canonicalize_files(&frontmatter, &mut learned, &bodies, vault_ontology.as_ref())?;
    let stage = enforce_label_keys(&mut canonical.files, &learned.keys, &canonical.label_folds)?;
    let mut keys = KeyIndex::of(&canonical.files);
    let Links {
        rels,
        stubs,
        carriers,
    } = resolve_links_and_stubs(
        &canonical,
        &learned.keys,
        stage.claims(),
        &mut keys,
        value_encoding,
    )?;
    enforce_stub_label_keys(stage, &mut canonical.files, &carriers)?;
    let mut nodes = canonical
        .files
        .iter()
        .map(|file| node_row(file, value_encoding))
        .collect::<Result<Vec<_>>>()?;
    nodes.extend(stubs);
    restore_embeddings(&mut nodes, &record, value_encoding)?;
    let record = MarkdownRecord {
        learned,
        bodies: recorded,
        ..record
    };
    Ok((CodecGraph { nodes, rels }, record))
}
