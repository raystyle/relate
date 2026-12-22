//! The markdown vault codec (ADR-0406, ADR-0877): the built-in folder
//! codec whose files are a vault of markdown notes — linked into the
//! engine as its built-in, served by the folder host like any folder
//! codec, selected by the `markdown` snapshot format. The crate reaches
//! only the engine's leaf crates and the vault grammar, so the same
//! implementation runs in the host's process or behind `relate-codec/1`.
//!
//! ## Layout
//!
//! This module is the codec's wiring and shared-policy home: the
//! [`FolderCodec`] implementation, the body-property configuration, the
//! identity policies, and the plan vocabulary both pipelines consult
//! (the case fold, the vault-key join, the key-property inference, the
//! placement decision and the node plan, the relationship identity).
//! The pipelines live in child modules — [`load`] (decode the selected
//! files into the keyed graph) and [`checkpoint`] (encode the graph back
//! into the vault's files and views) — and the label-key rule both
//! pipelines enforce (ADR-0806) has its one shared home in
//! [`label_keys`]. The host owns the sidecar, the guards, the journal,
//! the exclusion list and every engine id; the codec's own state — the
//! learned schema, the body configuration, the embeddings — rides the
//! sidecar as its [`record`].
//!
//! ## Classification
//!
//! A frontmatter key is a link list iff it names a relationship type in
//! the vocabulary (the learned schema's set, extended by this open's
//! bare-wikilink evidence — drift regenerates the schema, ADR-0406 §2).
//! Shape validates entries; it never classifies them.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use relate_core::{Error, Result};
use relate_markdown as md;
use relate_model::folder_codec::{
    CheckAnswer, CodecError, CodecInfo, CodecOntology, CodecRel, CodecState, DecodeInput, Decoded,
    EncodeInput, Encoded, FolderCodec, FolderCodecError, FolderFile, GraphDelta,
    IncrementalEncodeInput, IncrementalEncoded, IncrementalPrepare, IncrementalPrepareInput,
    RefusalPoint,
};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

#[doc(hidden)]
pub use label_keys::key_property_remedy;
#[doc(hidden)]
pub use record::{EmbeddingKey, LearnedSchema, MarkdownRecord};

/// The markdown vault's body-property configuration (ADR-0460): an
/// ordered default list plus per-label overrides, the one carrier the
/// open-time flags, `OpenOptions`, and the sidecar manifest's `bodies`
/// field all share. Store configuration, not learned schema — an
/// explicit config at open replaces the recorded one wholesale, and
/// every checkpoint records the resolved configuration back so the
/// vault is self-describing (later opens need no flag).
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq, Eq)]
pub struct MarkdownBodyProperties {
    /// The ordered default list for labels without their own entry.
    /// Empty is the wire form of the unconfigured legacy vault — the
    /// single-property `["body"]` list that
    /// [`materialize_legacy_default`](Self::materialize_legacy_default)
    /// supplies at the construction and resolution boundaries, never
    /// [`resolve`](Self::resolve) (the plain lookup).
    #[serde(default)]
    pub default: Vec<String>,
    /// Label → its ordered body-property list, replacing the default
    /// for that label.
    #[serde(default)]
    pub per_label: BTreeMap<String, Vec<String>>,
}

impl MarkdownBodyProperties {
    /// Parse the one configuration grammar both the CLI flag and
    /// `RELATE_MARKDOWN_BODY_PROPERTIES` use (ADR-0460):
    /// `;`-separated segments; a bare segment is one or more
    /// comma-separated property names accumulating as the default in
    /// order (`summary,notes`), a `Label=summary,notes` segment sets
    /// that label's list. Names may not be empty; every list passes the
    /// grammar crate's validation (reserved names, duplicates).
    pub fn parse(spec: &str) -> Result<Self> {
        let mut config = MarkdownBodyProperties::default();
        for segment in spec.split(';') {
            let segment = segment.trim();
            let names_error = || {
                Error::semantic(format!(
                    "invalid markdown body properties '{spec}': an entry names no property"
                ))
            };
            if let Some((label, names)) = segment.split_once('=') {
                let label = label.trim();
                if label.is_empty() {
                    return Err(names_error());
                }
                let list = parse_body_name_list(names).ok_or_else(names_error)?;
                // A `=` inside a name (`Book=summary=x`) would silently
                // configure a property the grammar can never express
                // back — the entry separator is reserved (ADR-0460).
                if list.iter().any(|name| name.contains('=')) {
                    return Err(Error::semantic(format!(
                        "invalid markdown body properties '{spec}': '=' is the entry \
                         separator and cannot appear in a property name"
                    )));
                }
                if config.per_label.insert(label.to_string(), list).is_some() {
                    return Err(Error::semantic(format!(
                        "invalid markdown body properties '{spec}': label '{label}' is named \
                         twice"
                    )));
                }
            } else {
                let list = parse_body_name_list(segment).ok_or_else(names_error)?;
                config.default.extend(list);
            }
        }
        // Every segment of the split either fails above or contributes
        // names, and the per-label-only form materializes its explicit
        // default — so a parsed configuration is always resolve-ready.
        config.materialize_legacy_default();
        config.validate()?;
        Ok(config)
    }

    /// The one validation every list in the configuration passes
    /// (the grammar crate's own — reserved names, duplicates, names the
    /// section grammar can round-trip), run at every entry: the spec
    /// parse above, the codec's sidecar resolution, and the host's
    /// install of an open-time config.
    pub fn validate(&self) -> Result<()> {
        md::validate_body_properties(&self.default)
            .map_err(|e| Error::semantic(format!("invalid markdown body properties: {e}")))?;
        for (label, list) in &self.per_label {
            // An empty per-label list is refused loudly: `resolve`
            // would return it and the grammar would read no body for
            // the label at all — the file's text silently dropped at
            // the next checkpoint. The empty *default* is the one
            // legitimate empty list (the unconfigured legacy form).
            if list.is_empty() {
                return Err(Error::semantic(format!(
                    "invalid markdown body properties for label '{label}': the list names no \
                     property"
                )));
            }
            md::validate_body_properties(list).map_err(|e| {
                Error::semantic(format!(
                    "invalid markdown body properties for label '{label}': {e}"
                ))
            })?;
        }
        Ok(())
    }

    /// The configuration a store's codec state records (ADR-0460): its
    /// `bodies` key, the default form when it records none. A state
    /// that does not parse is a corrupt sidecar, refused.
    pub fn recorded(state: &CodecState) -> Result<Self> {
        Ok(MarkdownRecord::of(state)?.bodies)
    }

    /// The label's ordered body-property list (ADR-0460): its per-label
    /// entry, else the default — the plain lookup, materialized at the
    /// boundaries ([`Self::parse`] for constructed configurations,
    /// [`Self::materialize_legacy_default`] for the sidecar's wire
    /// form), never here.
    fn resolve(&self, label: &str) -> &[String] {
        self.per_label
            .get(label)
            .map(Vec::as_slice)
            .unwrap_or(&self.default)
    }

    /// Whether `property` is one of `label`'s resolved body properties
    /// (ADR-0460, ADR-0875) — the one membership fact shared by key
    /// inference, checkpoint key choice, and load-side key validation.
    fn is_body_property(&self, label: &str, property: &str) -> bool {
        self.resolve(label).iter().any(|name| name == property)
    }

    /// The wire-minimal default: no default list and no per-label
    /// entries — the field a sidecar manifest omits.
    fn is_default(&self) -> bool {
        self.default.is_empty() && self.per_label.is_empty()
    }

    /// The legacy form's one materialization: an empty default list —
    /// the wire form of an unconfigured sidecar — becomes the explicit
    /// single-property `["body"]` list, so a configuration that passed
    /// a construction or resolution boundary is always resolve-ready.
    /// The two boundaries that call this are [`Self::parse`] (the spec
    /// grammar's output) and the codec's `resolve_bodies` (a sidecar's
    /// recorded form); no reader re-spells the rule.
    fn materialize_legacy_default(&mut self) {
        if self.default.is_empty() {
            self.default = vec![md::BODY_KEY.to_string()];
        }
    }
}

/// One segment's comma-separated, trimmed name list — the grammar's
/// name half, `None` when any entry is empty or the segment names
/// nothing (a `summary,,notes` typo fails closed, never silently
/// drops).
fn parse_body_name_list(names: &str) -> Option<Vec<String>> {
    names
        .split(',')
        .map(|name| {
            let name = name.trim();
            (!name.is_empty()).then(|| name.to_string())
        })
        .collect()
}

/// The body-property configuration's two resolved forms (ADR-0460),
/// derived together by [`resolve_bodies`]: the materialized view the
/// parse, inference and render consult, and the pre-materialization
/// form the sidecar records.
struct ResolvedBodies {
    materialized: MarkdownBodyProperties,
    recorded: MarkdownBodyProperties,
}

/// The one resolution of the body-property configuration both sides of
/// the codec consult (ADR-0460): the explicit open-time config when this
/// open carried one — replacing the sidecar's recorded one wholesale —
/// else the recorded one, else the default (ADR-0406's single
/// `body`). The resolved configuration is validated here, so a
/// hand-edited sidecar's `bodies` fails the open loudly instead of
/// silently dropping bodies at the next checkpoint.
fn resolve_bodies(
    explicit: Option<&MarkdownBodyProperties>,
    previous: &MarkdownBodyProperties,
) -> Result<ResolvedBodies> {
    let recorded = explicit.unwrap_or(previous).clone();
    let mut materialized = recorded.clone();
    materialized.validate()?;
    materialized.materialize_legacy_default();
    Ok(ResolvedBodies {
        materialized,
        recorded,
    })
}

/// The reserved implicit label root-level `.md` files load under
/// (ADR-0406 §2). The engine never writes a node to the vault root.
#[doc(hidden)]
pub const VAULT_LABEL: &str = "Vault";

/// The reserved implicit root label under the vault's one identity
/// relation (ADR-0406 §2, ADR-0647) — the one home of the question
/// every codec consumer asks: the load's collision refusal, the
/// checkpoint's root round-trip decision, and the view render's
/// label-directory check. Never a second, exact-`==` spelling beside
/// it: a user-created `:vault`/`:VAULT` node would slip past an exact
/// comparison into `vault/<key>.md` and the next open's refusal.
fn is_root_label(label: &str) -> bool {
    md::fold_case(label) == md::fold_case(VAULT_LABEL)
}

/// The fallback key property when nothing else identifies a node
/// (ADR-0406 §2): the checkpoint-side inference's floor. The load-side
/// inference and the stub materializer consult the same fact.
const DEFAULT_KEY_PROPERTY: &str = "name";

/// The one vault-key join — `Label/name` (ADR-0406 §2). Every site that
/// constructs a node's vault key (the checkpoint plan, the load-side
/// canonicalization, the root-file prefixing) consults this, never a
/// bare `format!`.
fn vault_key(label: &str, name: &str) -> String {
    format!("{label}/{name}")
}

/// The suffix every planned node file carries (ADR-0875): both the
/// stem-budget reservation and the plan's path composition consult it.
const NODE_FILE_SUFFIX: &str = ".md";

/// The plan's one placement value: where the node's file lives in the
/// vault, decided exactly once in the plan loop. The single carrier of
/// the root-vs-directory verdict — the planned `path` rides beside it,
/// and every downstream question (the view render's label grouping,
/// the link target's label segment) matches the placement, never a
/// second bool copy of the verdict.
enum Placement {
    /// A root file: the bare `{name}.md` at the vault root — no label
    /// directory of its own and no label index (the vault root has
    /// none); its link targets speak the canonical reserved label.
    Root,
    /// A label-directory file: `{dir}/{name}.md`.
    Label { dir: String },
}

impl Placement {
    /// The label segment a full-form wikilink to this node carries:
    /// the canonical reserved label for a root file, the node's own
    /// directory otherwise — the one spelling the link plan and the
    /// vault key's `label/name` composition both consult.
    fn link_label(&self) -> &str {
        match self {
            Placement::Root => VAULT_LABEL,
            Placement::Label { dir } => dir,
        }
    }
}

/// One node's file plan — the plan loop's decision carried as data:
/// where the node lands (path, directory, name), its identity (the
/// vault key `label/name`), and its labels. The render pass, the view
/// render, and the manifest's stable-id maps all read the plan; none
/// re-derives the decision (the root-vs-directory branch is made
/// exactly once, in the plan loop). The checkpoint and view passes —
/// sibling modules of this one — both read the vocabulary here, its
/// one home; neither imports it from the other.
struct NodePlan {
    /// The node's primary label, unsanitized — the doc's
    /// `primary_label` and the vector-property filter key.
    primary: String,
    /// Where the file lives — the one placement decision, made exactly
    /// once (the primary label's fold, ADR-0406 §2). A label like
    /// `` `Vault ` `` sanitizes into the reserved root directory while
    /// not being a root label; the plan refuses that case, so the
    /// placement and the path it implies cannot disagree.
    placement: Placement,
    /// The sanitized key value — the filename stem.
    name: String,
    /// The vault key `label/name` — the codec's identity convention
    /// (ADR-0406 §5's stable-id maps key on it). The view render reads
    /// it (the changelog's linkability set).
    vault_key: String,
    /// Labels beyond the primary, sorted.
    extra_labels: Vec<String>,
    /// The planned file path implied by the placement: the bare
    /// `{name}.md` for a root file, `{dir}/{name}.md` otherwise.
    path: String,
}

/// Candidate property names tried ahead of the alphabetical property
/// scan during key inference (ADR-0406 §2).
const PREFERRED_KEY_PROPERTIES: [&str; 2] = [DEFAULT_KEY_PROPERTY, "title"];

/// The one key-property inference core for labels the learned schema
/// does not know (ADR-0406 §2, ADR-0875): [`PREFERRED_KEY_PROPERTIES`],
/// then the alphabetically first property declared on any entry —
/// skipping every property in `label`'s resolved body list (ADR-0460
/// prose is never identity). Returns `Some(candidate)` for the first
/// admissible property accepted by `candidate_fits`, or `None` when no
/// candidate fits so each pipeline applies its own floor policy.
fn infer_key<'a>(
    properties: impl IntoIterator<Item = &'a BTreeMap<String, Json>>,
    bodies: &MarkdownBodyProperties,
    label: &str,
    candidate_fits: impl Fn(&str) -> bool,
) -> Option<String> {
    let mut declared: BTreeSet<&str> = BTreeSet::new();
    for props in properties {
        declared.extend(props.keys().map(String::as_str));
    }
    for candidate in PREFERRED_KEY_PROPERTIES.into_iter().chain(declared) {
        if bodies.is_body_property(label, candidate) {
            continue;
        }
        if candidate_fits(candidate) {
            return Some(candidate.to_string());
        }
    }
    None
}

/// Whether every node carries `candidate` as a valid filename stem and
/// all sanitized stems are distinct under the vault's case fold.
fn candidate_stems_are_unique(properties: &[&BTreeMap<String, Json>], candidate: &str) -> bool {
    let mut seen = BTreeSet::new();
    for props in properties {
        let Some(sanitized) = props
            .get(candidate)
            .and_then(Json::as_str)
            .and_then(|value| md::sanitize_name_path(value).ok())
        else {
            return false;
        };
        if !seen.insert(md::fold_case(&sanitized)) {
            return false;
        }
    }
    true
}

/// The load side's policy over the shared core (ADR-0406 §2): each
/// `(properties, file_name)` entry's value must sanitize to a
/// fold-equal spelling of its own file stem through
/// [`label_keys::value_matches_name`].
fn infer_key_for_load(
    entries: &[(&BTreeMap<String, Json>, &str)],
    bodies: &MarkdownBodyProperties,
    label: &str,
) -> Option<String> {
    infer_key(
        entries.iter().map(|(props, _)| *props),
        bodies,
        label,
        |candidate| {
            entries.iter().all(|(props, file_name)| {
                props
                    .get(candidate)
                    .and_then(Json::as_str)
                    .is_some_and(|value| label_keys::value_matches_name(value, file_name))
            })
        },
    )
}

/// The checkpoint side's policy over the shared core (ADR-0406 §2):
/// every node must carry a valid filename stem that is unique across
/// the label under the vault's case fold.
fn infer_key_for_checkpoint(
    properties: &[&BTreeMap<String, Json>],
    bodies: &MarkdownBodyProperties,
    label: &str,
) -> Option<String> {
    infer_key(properties.iter().copied(), bodies, label, |candidate| {
        candidate_stems_are_unique(properties, candidate)
    })
}

/// A relationship's canonical identity (ADR-0406 §5's stable-id
/// contract): source vault key, type, target vault key, and the sorted
/// properties JSON — identical on the load side and the checkpoint
/// side, so the persisted id map addresses the same relationship both
/// directions (parallel relationships of one triple differ by
/// properties).
fn rel_identity(
    source_key: &str,
    rel_type: &str,
    target_key: &str,
    properties: &BTreeMap<String, Json>,
) -> String {
    // The properties' canonical JSON through the one policy spelling
    // (`canonical_props_json`): stable whatever produced the value — a
    // parsed file's spelling dies at the parse boundary, and a value
    // built in code sorts there (ADR-0406 §2, ADR-0634).
    let props = md::canonical_props_json(properties);
    format!("{source_key}\u{1}{rel_type}\u{1}{target_key}\u{1}{props}")
}

/// The markdown vault codec (ADR-0406, ADR-0875, ADR-0877): the built-in
/// folder codec, with the open's explicit body-property configuration
/// (ADR-0460) when it carried one. It reads `.md` files, asks for the
/// ontology, checks commits for label-less nodes (`RefusalPoint::Commit`,
/// ADR-0837 §1, ADR-0875), walks visible files only, generates the
/// `index.md` and `log.md` views, and leaves the open-time graph check
/// to the open's tail.
#[derive(Debug)]
pub struct MarkdownCodec {
    info: CodecInfo,
    bodies: Option<MarkdownBodyProperties>,
}

impl MarkdownCodec {
    pub fn new(bodies: Option<MarkdownBodyProperties>) -> Self {
        Self {
            info: CodecInfo {
                file_extensions: vec!["md".to_string()],
                wants_ontology: true,
                refusal_point: RefusalPoint::Commit,
                walks_hidden_files: false,
                view_file_names: vec![md::INDEX_VIEW.to_string(), md::LOG_VIEW.to_string()],
                checks_loaded_graph: false,
                ..CodecInfo::new(md::CODEC_NAME, env!("CARGO_PKG_VERSION"))
            },
            bodies,
        }
    }
}

/// A markdown pipeline's failure as the codec's answer. Only the
/// pipeline's refusals are the codec's, each raised at its site with
/// its kind (ADR-0877): a file the decode cannot read is `malformed`
/// ([`md::vault_error`]), a graph the encode cannot write `unsupported`
/// ([`md::vault_unsupported`]). Any other failure (an internal
/// invariant, an I/O, storage or semantic error) is not a codec answer
/// and never wears one: it reaches the host as a failed call
/// ([`FolderCodecError::Transport`]), which the host reports as the
/// step's own failure, never as the codec refusing the data.
fn refusal(error: Error) -> FolderCodecError {
    match error {
        Error::CodecRefused { error, .. } => FolderCodecError::Codec(error),
        other => FolderCodecError::Transport(other.to_string()),
    }
}

/// A failure's own text, for a refusal that re-raises it under its own
/// context and kind: a codec refusal's message — never its
/// `folder codec 'markdown': <kind>:` prefix, which the re-raised
/// refusal carries once — or any other failure's display.
fn refusal_text(error: &Error) -> String {
    match error {
        Error::CodecRefused { error, .. } => error.message.clone(),
        other => other.to_string(),
    }
}

impl FolderCodec for MarkdownCodec {
    fn info(&self) -> &CodecInfo {
        &self.info
    }

    fn select(
        &self,
        paths: &[String],
        _ontology: Option<&CodecOntology>,
    ) -> std::result::Result<Vec<String>, FolderCodecError> {
        Ok(paths
            .iter()
            .filter(|path| vault::is_node_file(path))
            .cloned()
            .collect())
    }

    fn decode(&self, input: DecodeInput<'_>) -> std::result::Result<Decoded, FolderCodecError> {
        let record = MarkdownRecord::of(input.state).map_err(refusal)?;
        let (graph, record) = load::decode(
            input.files,
            input.ontology,
            record,
            self.bodies.as_ref(),
            input.value_encoding,
        )
        .map_err(refusal)?;
        Ok(Decoded {
            graph,
            state: record.into_state(),
        })
    }

    fn encode(&self, input: EncodeInput<'_>) -> std::result::Result<Encoded, FolderCodecError> {
        let record = MarkdownRecord::of(input.state).map_err(refusal)?;
        let (patch, record) =
            checkpoint::encode(&input, record, self.bodies.as_ref()).map_err(refusal)?;
        Ok(Encoded {
            patch,
            state: record.into_state(),
        })
    }

    fn prepare_incremental_encode(
        &self,
        input: IncrementalPrepareInput<'_>,
    ) -> std::result::Result<IncrementalPrepare, FolderCodecError> {
        let record = MarkdownRecord::of(input.state).map_err(refusal)?;
        checkpoint::prepare_incremental(&input, &record, self.bodies.as_ref()).map_err(refusal)
    }

    fn encode_incremental(
        &self,
        input: IncrementalEncodeInput<'_>,
    ) -> std::result::Result<IncrementalEncoded, FolderCodecError> {
        let record = MarkdownRecord::of(input.state).map_err(refusal)?;
        checkpoint::encode_incremental(&input, record, self.bodies.as_ref()).map_err(refusal)
    }

    fn check(
        &self,
        _paths: &[String],
        _files: &[FolderFile],
        delta: &GraphDelta,
        _ontology: Option<&CodecOntology>,
    ) -> std::result::Result<CheckAnswer, FolderCodecError> {
        for node in &delta.nodes {
            if checkpoint::primary_label(node).is_none() {
                return Err(refusal(label_keys::labelless_node_refusal(node.id)));
            }
        }
        Ok(CheckAnswer::Admit)
    }

    fn implicit_keys(
        &self,
        state: &CodecState,
    ) -> std::result::Result<BTreeMap<String, String>, FolderCodecError> {
        MarkdownRecord::of(state)
            .map(|record| record.learned.keys)
            .map_err(refusal)
    }

    /// The identity the markdown codec recorded before the folder host
    /// served it: source and target vault keys, type and the canonical
    /// properties JSON. A relationship this codec decoded carries
    /// JSON-spelled properties by construction, so one that does not
    /// encode is refused as malformed, never silently given a fresh id.
    fn legacy_rel_identities(
        &self,
        rels: &[CodecRel],
    ) -> std::result::Result<Vec<Option<String>>, FolderCodecError> {
        rels.iter()
            .map(|rel| {
                let props = relate_model::serde_value::props_to_json(&rel.props).map_err(|e| {
                    CodecError::malformed(format!(
                        "relationship '{}' from '{}' to '{}': properties do not encode as JSON: \
                         {e}",
                        rel.rel_type, rel.start, rel.end
                    ))
                })?;
                Ok(Some(rel_identity(
                    &rel.start,
                    &rel.rel_type,
                    &rel.end,
                    &props.into_iter().collect(),
                )))
            })
            .collect()
    }
}

mod checkpoint;
mod label_keys;
mod load;
mod ontology;
mod record;
mod vault;
mod views;

#[cfg(test)]
mod tests;
