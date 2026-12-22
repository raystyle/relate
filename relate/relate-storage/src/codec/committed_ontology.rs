//! The store-committed ontology file (ADR-0649, ADR-0837 §2): a
//! user-owned document — `ontology.yaml` or `ontology.json` at the store
//! root, or the file `relate.yaml`'s locator names — that is the store's
//! committed schema. The engine reads it and never writes it. The
//! resolution, the bounded read, the validation and the codec-neutral
//! extraction (the canonical document, its graph type, its
//! extension-envelope indexes) live here, shared by the markdown vault
//! and the folder store; each codec keeps only its own use of the
//! document.
//!
//! The document engine is the published spec library (ADR-0744 §4):
//! the extraction below reads its typed model — `NodeIndex` and
//! `IndexOption` included — through the `relate-ontology` re-exports.

use std::collections::{BTreeMap, BTreeSet};

use relate_core::{Error, Result, Value as CypherValue};
use relate_engine_api::redo::IndexKindSpec;
use relate_ontology::{canonical_json, GraphModel, IndexOption, IndexType};

use crate::snapshot::{CommittedIndex, CommittedSchema};
use crate::vfs::Vfs;

/// The committed ontology file's one naming policy: every refusal
/// of the file wraps its reason with the file's name through this
/// helper — never a re-spelled inline closure or bespoke `format!` at a
/// refusal site, so the wrapping text has one home whatever the
/// underlying failure class.
fn file_error(file: &str, e: impl std::fmt::Display) -> Error {
    Error::storage(format!("ontology file {file}: {e}"))
}

/// The ontology file's YAML spelling, at the store root.
pub(in crate::codec) const ONTOLOGY_YAML: &str = relate_core::ONTOLOGY_YAML_FILE;
/// The ontology file's JSON spelling, at the store root.
pub(in crate::codec) const ONTOLOGY_JSON: &str = relate_core::ONTOLOGY_JSON_FILE;
/// The fixed root spellings for a committed ontology file.
pub(in crate::codec) const ONTOLOGY_FILES: [&str; 2] = [ONTOLOGY_YAML, ONTOLOGY_JSON];

/// One candidate source of the store's committed ontology (ADR-0649
/// decision 1, widened by ADR-0719 decision 2): a fixed root spelling
/// found on disk, or the file the store config's locator declares —
/// each carrying how it came to be a candidate, so a refusal names it
/// without re-deriving that.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OntologySource<'a> {
    Fixed(&'a str),
    Declared(&'a str),
}

impl<'a> OntologySource<'a> {
    /// The root-relative path the VFS opens.
    fn path(self) -> &'a str {
        match self {
            Self::Fixed(path) | Self::Declared(path) => path,
        }
    }

    /// How the ambiguous-source refusal names this candidate.
    fn label(self) -> String {
        match self {
            Self::Fixed(path) => path.to_string(),
            Self::Declared(path) => {
                format!("{path} (declared by {})", relate_core::STORE_CONFIG_FILE)
            }
        }
    }
}

/// The ambiguous-source refusal (ADR-0649 decision 1, widened to the
/// locator by ADR-0719 decision 2): more than one source for the one
/// committed document — both fixed spellings, or a declared locator
/// beside a fixed spelling naming a different file — refused naming
/// every source before any is read.
fn ambiguous_source_refusal(sources: &[OntologySource<'_>]) -> Error {
    let named: Vec<String> = sources.iter().map(|source| source.label()).collect();
    Error::storage(format!(
        "the store's committed ontology has more than one source ({}); \
         a store's committed ontology is one document — keep one",
        named.join(", ")
    ))
}

/// The fixed root ontology spellings (`ONTOLOGY_FILES`) currently
/// present in `vfs` — one scan shared by source resolution and the
/// committed-ontology evidence probe.
pub(in crate::codec) fn existing_fixed_spellings(vfs: &dyn Vfs) -> Result<Vec<&'static str>> {
    let mut found = Vec::new();
    for spelling in ONTOLOGY_FILES {
        if vfs.exists(spelling)? {
            found.push(spelling);
        }
    }
    Ok(found)
}

/// Whether `vfs` holds committed ontology evidence: either fixed root
/// spelling (`ontology.yaml` / `ontology.json`) or a `relate.yaml`
/// declaring the ontology locator.
#[cfg(not(target_arch = "wasm32"))]
pub(in crate::codec) fn has_committed_ontology_evidence(vfs: &dyn Vfs) -> Result<bool> {
    if !existing_fixed_spellings(vfs)?.is_empty() {
        return Ok(true);
    }
    Ok(crate::store_config::peek_vfs_config(vfs)?
        .ontology()
        .is_some())
}

/// A declared locator reads only through plain directories: a symlinked
/// directory on its parent chain would redirect the read outside the
/// store root, so it is refused before the file is read — the store's
/// symlinked entries are refused the same way at its walk.
fn refuse_symlinked_parents(vfs: &dyn Vfs, declared: &str) -> Result<()> {
    if let Some(parent) = super::paths::aliased_parent(vfs, declared)? {
        return Err(crate::store_config::file_error(format!(
            "the ontology locator names '{declared}', whose parent '{parent}' is not a plain \
             directory (symlinks refused)"
        )));
    }
    Ok(())
}

/// The selected committed ontology file is itself a plain file — a
/// symlinked file (a fixed spelling or the declared locator) would
/// redirect the read outside the store root, so it is refused by the
/// VFS's no-follow stat before any byte is read.
fn refuse_symlinked_source(vfs: &dyn Vfs, path: &str) -> Result<()> {
    if vfs.metadata(path)?.kind != crate::vfs::VfsEntryKind::File {
        return Err(file_error(
            path,
            "the committed ontology is not a plain file (symlinks refused)",
        ));
    }
    Ok(())
}

/// The store's committed ontology source — the one selection policy,
/// shared by the load and the clone carry: the fixed spellings found on
/// disk, then the declared locator, and one choice over them. None is no
/// committed document, one is that file's root-relative path, more than
/// one is the ambiguous source, refused before any is read. A declared
/// locator's target must exist: the declaration replaced the fixed
/// spellings, so nothing falls back to them — the refusal is the config
/// file's own, through its one wrap.
pub(in crate::codec) fn resolve_ontology_source(
    vfs: &dyn Vfs,
    locator: Option<&str>,
) -> Result<Option<String>> {
    let mut sources: Vec<OntologySource<'_>> = existing_fixed_spellings(vfs)?
        .into_iter()
        .map(OntologySource::Fixed)
        .collect();
    if let Some(declared) = locator {
        if !vfs.exists(declared)? {
            return Err(crate::store_config::file_error(format!(
                "the ontology locator names '{declared}', which does not exist"
            )));
        }
        refuse_symlinked_parents(vfs, declared)?;
        // The locator arrives canonical, so a locator naming a fixed
        // spelling is that one file — its declaration, not a second
        // source.
        sources.retain(|source| source.path() != declared);
        sources.push(OntologySource::Declared(declared));
    }
    match sources.as_slice() {
        [] => Ok(None),
        [only] => {
            refuse_symlinked_source(vfs, only.path())?;
            Ok(Some(only.path().to_string()))
        }
        _ => Err(ambiguous_source_refusal(&sources)),
    }
}

/// The committed ontology file's bytes, through the ontology document
/// class's own bounded read (ADR-0120 §3): the metadata proof (a
/// past-bound file refused before any byte is fetched), the
/// opened-handle proof, the exact read and the after-read re-proof all
/// come from the one home. Every failure names the file.
fn read_committed_bytes(vfs: &dyn Vfs, name: &str) -> Result<Vec<u8>> {
    crate::snapshot::read_bounded_vfs_path(vfs, name, &crate::snapshot::ONTOLOGY_DOC)
        .map_err(|e| file_error(name, e))
}

/// The markdown codec's carry row (ADR-0719): the committed ontology
/// file the source root resolves — a fixed spelling or the file the
/// carried locator names — copied verbatim to the
/// same path in the destination, so a carried locator names a file the
/// clone holds. A locator naming a missing file refuses with the open's
/// own refusal.
pub(crate) fn carry_committed_ontology(
    source: &dyn Vfs,
    dest: &crate::StoreTarget,
    config: &crate::store_config::StoreConfig,
) -> Result<()> {
    if let Some(path) = resolve_ontology_source(source, config.ontology())? {
        let bytes = read_committed_bytes(source, &path)?;
        crate::vfs::atomic_write(&*dest.vfs(), &path, &bytes)?;
    }
    Ok(())
}

/// The two list fields an index entry declares — the typed field name
/// the exactly-one refusals render. Each variant carries its own
/// singular and plural spellings (an appended `s` would read
/// "propertys"), so both refusals read correctly and the vocabulary
/// lives in one place.
#[derive(Clone, Copy)]
enum IndexListField {
    /// The index's `labels` list.
    Label,
    /// The index's `properties` list.
    Property,
}

impl IndexListField {
    /// The field's plural spelling.
    fn plural(self) -> &'static str {
        match self {
            Self::Label => "labels",
            Self::Property => "properties",
        }
    }
}

impl std::fmt::Display for IndexListField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Label => f.write_str("label"),
            Self::Property => f.write_str("property"),
        }
    }
}

/// Extract the extension-envelope indexes (ADR-0649 §5): node entries
/// install under their labels; relationship entries are refused — the
/// engine's catalog row does not yet round-trip a relationship index,
/// and a committed file declares only what every open can hold. The
/// catalog row holds one label and one property; entries declaring
/// more of either are refused the same way. The typed model
/// (ADR-0744 §4) carries the indexes as `NodeIndex` values: the kind,
/// the labels, the properties and the typed option payload read off
/// the entry directly. The refusal reasons are bare —
/// [`read_committed`] wraps each with the file's name once.
fn indexes_of(document: &GraphModel) -> std::result::Result<Vec<CommittedIndex>, String> {
    let mut out = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    // An absent section is an empty iteration, never an early return:
    // the relationship refusal below runs unconditionally, so a
    // committed file that declares indexes on relationships refuses
    // the same way whether or not it also declares nodes.
    for (_, node) in &document.nodes {
        for (index_id, index) in &node.extensions.indexes {
            // Absent names default to the entry's id; an explicitly
            // empty name is a hand edit, not an absent member —
            // refused naming the entry, never silently rewritten to
            // the id.
            let name = match index.name.as_deref() {
                Some("") => {
                    return Err(format!(
                        "index '{index_id}' declares an empty name; an index name is non-empty"
                    ))
                }
                absent => absent.unwrap_or(index_id).to_string(),
            };
            if !seen.insert(name.clone()) {
                return Err(format!(
                    "index '{name}' is declared more than once in the document"
                ));
            }
            let kind = index_kind(&index.r#type)?;
            // The surviving entry of each exactly-one check is the
            // fact the row below is built from — never a clone of the
            // whole list the check just proved held one.
            let label = exactly_one(&index.labels, IndexListField::Label, &name)?;
            let property = exactly_one(&index.properties, IndexListField::Property, &name)?;
            let options = options_of(index.options.as_ref())
                .map_err(|what| format!("index '{name}': {what}"))?;
            out.push(CommittedIndex {
                name,
                detail: relate_engine_api::redo::IndexDetailSpec {
                    kind,
                    relationship: false,
                    labels: vec![label.to_string()],
                    properties: vec![property.to_string()],
                    with_properties: Vec::new(),
                },
                options,
            });
        }
    }
    // A relationship entry's index envelopes are refused as a class:
    // the catalog row the engine holds does not round-trip them.
    for (id, relationship) in &document.relationships {
        if !relationship.extensions.indexes.is_empty() {
            return Err(format!(
                "relationship '{id}' declares indexes; relationship indexes are \
                 not held from the committed ontology file"
            ));
        }
    }
    Ok(out)
}

/// One list field's "exactly one entry" check — the catalog row holds
/// one label and one property, and the two fields' refusals share one
/// shape, naming the field and the index. The answer is the surviving
/// entry, so the row is built from the fact the check proved.
fn exactly_one<'a>(
    list: &'a [String],
    field: IndexListField,
    name: &str,
) -> std::result::Result<&'a str, String> {
    match list {
        [only] => Ok(only.as_str()),
        [] => Err(format!("index '{name}' declares no {}", field.plural())),
        _ => Err(format!(
            "index '{name}' must declare exactly one {field} (multi-{} indexes are not \
             held from the committed ontology file)",
            field.plural()
        )),
    }
}

/// The index-kind classifier, one match owning both the mapping and
/// the refusal: the token vocabulary the published model carries
/// (`FULLTEXT | POINT | RANGE | TEXT | VECTOR | LOOKUP`) against the
/// kinds the engine's catalog row holds. `LOOKUP` is spec-valid but
/// not held from the committed ontology file.
fn index_kind(kind: &IndexType) -> std::result::Result<IndexKindSpec, String> {
    // The token→kind mapping lives once, in the engine's own
    // display-name table — this arm holds only the committed file's policy
    // over the parsed kinds.
    match IndexKindSpec::from_display_name(kind.as_str()) {
        Some(kind) if kind.is_lookup() => {
            Err("the LOOKUP index kind is not held from the committed ontology file".to_string())
        }
        Some(kind) => Ok(kind),
        None => Err(format!(
            "index type '{}' is not one the engine holds",
            kind.as_str()
        )),
    }
}

/// The typed option payload → the engine's value model, carrying only
/// what differs from the option's default (the same normalization the
/// canonical form writes, ADR-0744 §4: an explicitly written default
/// is indistinguishable from an absent member in the published model).
/// The members decode through the scalar-only canonical helper
/// ([`CypherValue::from_json_scalars`] — no `_type` shape-sniffing),
/// and the spec's flat-scalar-or-list rule fails closed over the
/// member's shape: a mapping member (nothing the spec's index options
/// define) is refused naming the key, exactly as the typed conversion
/// the engine swap removed did.
fn options_of(
    options: Option<&IndexOption>,
) -> std::result::Result<BTreeMap<String, CypherValue>, String> {
    let Some(options) = options else {
        return Ok(BTreeMap::new());
    };
    // The published model's own serde view is the one home for the
    // option spellings: every key below is the crate's `#[serde(rename)]`
    // string and every omission its `skip_serializing_if` default — a
    // crate release that adds an option field surfaces here (visible,
    // never silently dropped), and no dotted key or default is spelled
    // twice. The `type` tag names the kind the committed index row
    // already carries; the config members are the answer. The crate's
    // own serializers fail on a non-finite coordinate rather than
    // write null — the failure carries its reason, never dropped.
    let mut members = match serde_json::to_value(options) {
        Ok(serde_json::Value::Object(members)) => members,
        Err(e) => return Err(format!("the index's options are not representable: {e}")),
        // An internally tagged enum's serde view is always a map; any
        // other `Ok` shape is a crate release changing the encode —
        // the unshaped value is named, never folded into the error
        // above.
        Ok(unshaped) => {
            return Err(format!(
                "the index's options are not representable: {unshaped}"
            ))
        }
    };
    members.remove("type");
    members
        .into_iter()
        .map(|(key, value)| {
            if holds_a_mapping(&value) {
                return Err(format!("option '{key}' holds a mapping"));
            }
            Ok((key, CypherValue::from_json_scalars(&value)))
        })
        .collect()
}

/// Whether one option member's JSON shape is a mapping, or a list
/// holding one — the spec's index options are flat scalars and lists,
/// so a mapping is either a foreign extension or a hand edit, and
/// both fail closed naming the key that carried it.
fn holds_a_mapping(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(_) => true,
        serde_json::Value::Array(items) => items.iter().any(holds_a_mapping),
        _ => false,
    }
}

/// A store's committed ontology, resolved and validated: the file it was
/// read from and the committed schema the facade's open tail applies.
pub(in crate::codec) struct CommittedOntology {
    pub(in crate::codec) path: String,
    pub(in crate::codec) committed: CommittedSchema,
}

/// Read the store's committed ontology, `None` when the store carries no
/// such file. `locator` is the store config's ontology locator
/// (ADR-0837 §2): present, it replaces the fixed root spellings. Fails
/// closed on every shape that would make the file a schema the engine
/// cannot hold: more than one source, a declared locator whose target
/// does not exist, a document past the ontology document class's 16 MiB
/// bound (ADR-0120 §3 — the file is untrusted input), a document that
/// does not parse or validate against the pinned Ontology Graph Spec
/// (ADR-0487), or one whose graph type ADR-0226's converter cannot
/// express — each refusal names the file.
pub(in crate::codec) fn read_committed(
    vfs: &dyn Vfs,
    locator: Option<&str>,
) -> Result<Option<CommittedOntology>> {
    let Some(path) = resolve_ontology_source(vfs, locator)? else {
        return Ok(None);
    };
    let bytes = read_committed_bytes(vfs, &path)?;
    parse_committed(path, &bytes).map(Some)
}

/// [`read_committed`] over the bytes a guarded walk already read — the
/// census the external-write guard just checked, so the document parsed
/// is the one the guard proved unchanged, with no second read. The
/// resolved file must be among `guarded` (matched under the sidecar
/// family's identity fold, as the filesystem resolved it): a member
/// guards its committed ontology like its data, so a file the walk
/// skips (under a hidden directory) refuses, naming the file.
pub(in crate::codec) fn read_committed_guarded(
    vfs: &dyn Vfs,
    locator: Option<&str>,
    guarded: &super::sidecar::GuardedFiles,
) -> Result<Option<CommittedOntology>> {
    let Some(path) = resolve_ontology_source(vfs, locator)? else {
        return Ok(None);
    };
    let folded = super::paths::fold_path(&path);
    let bytes = guarded
        .get(&path)
        .or_else(|| {
            guarded
                .iter()
                .find(|(walked, _)| super::paths::fold_path(walked) == folded)
                .map(|(_, bytes)| bytes)
        })
        .ok_or_else(|| {
            file_error(
                &path,
                "the file is not among the store's guarded files (a committed ontology under a \
                 hidden directory is not guarded)",
            )
        })?;
    crate::snapshot::ONTOLOGY_DOC
        .check_len(&path, bytes.len() as u64)
        .map_err(|e| file_error(&path, e))?;
    parse_committed(path, bytes).map(Some)
}

/// Parse and validate one committed ontology file's bytes into the
/// schema the open tail applies — every refusal naming the file.
fn parse_committed(path: String, bytes: &[u8]) -> Result<CommittedOntology> {
    let document =
        relate_ontology::parse_ontology_document(bytes).map_err(|e| file_error(&path, e))?;
    let body = relate_ontology::to_graph_type_body(&document)
        .map_err(|e| file_error(&path, e))?
        .body;
    let graph_type = relate_engine_api::graph_type::GraphTypeSpec::from_body(&body)
        .map_err(|e| file_error(&path, e))?;
    let indexes = indexes_of(&document).map_err(|what| file_error(&path, what))?;
    let canonical = canonical_json(&document).map_err(|e| file_error(&path, e))?;
    Ok(CommittedOntology {
        committed: CommittedSchema {
            document: canonical,
            graph_type,
            indexes,
        },
        path,
    })
}

impl CommittedOntology {
    /// A refusal of a fact the codec reads off the document, naming the
    /// file like every refusal of it.
    pub(in crate::codec) fn refusal(&self, what: impl std::fmt::Display) -> Error {
        file_error(&self.path, what)
    }

    /// The document in its canonical form as structured data — what a
    /// folder codec that asks for the ontology receives (ADR-0837 §3):
    /// the canonical text [`parse_committed`] encoded once, read back,
    /// never a second encode of the parsed document.
    pub(in crate::codec) fn canonical_value(&self) -> Result<serde_json::Value> {
        serde_json::from_str(&self.committed.document).map_err(|e| self.refusal(e))
    }
}
