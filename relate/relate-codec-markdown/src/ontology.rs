//! The vault-committed ontology file (ADR-0649): a reserved, non-`.md`
//! document at the vault root — `ontology.yaml` or `ontology.json` —
//! that is the vault's committed schema. It is user-owned content the
//! engine reads and never writes: the host guards it as one of the
//! store's own files and hands the codec its canonical form
//! (ADR-0837 §3, ADR-0877), so it is invisible to the node load, the
//! view regeneration and the checkpoint's deletion phase alike. Its
//! declarations travel with the vault through version control the way
//! the per-machine sidecar cannot.
//!
//! This module keeps the markdown codec's own use of the document: the
//! **learned-schema seed** (the relationship-type vocabulary, the
//! per-label key properties) applies inside the load — learned facts
//! are not in the schema text mirror, so the seed cannot read as drift.
//! The committed schema itself (the document, its graph type, its
//! indexes) is the host's, applied at the facade's open tail.

use std::collections::{BTreeMap, BTreeSet};

use ontology_graph_spec::model::types::ConstraintType;
use ontology_graph_spec::GraphModel;
use relate_core::Result;
use relate_markdown as md;
use relate_model::folder_codec::CodecOntology;

use super::record::LearnedSchema;

/// The vault-committed ontology, extracted for the load: the
/// learned-schema seed.
pub(super) struct VaultOntology {
    /// Relationship types the document declares — map-form frontmatter
    /// entries under any of them are declared (ADR-0406 §2's bootstrap
    /// ambiguity, answered by the committed schema instead of a
    /// scattered bare-link declaration).
    rel_types: BTreeSet<String>,
    /// The identifying label's identity fold (ADR-0647) → its key
    /// property (`key: true`): the filename-mirroring property for
    /// that label's files, the OKF Concept ID declared rather than
    /// inferred. Keyed by the fold — the same identity relation the
    /// walked labels fold under — so [`Self::bind_keys`] meets the
    /// declarations and the walked labels at one direct lookup.
    keys: BTreeMap<String, String>,
}

/// The markdown codec's own facts of the store's committed ontology —
/// the declared relationship vocabulary and the per-label key
/// declarations — `None` when the store carries none. The host resolved
/// and validated the document and hands its canonical form, which the
/// spec library decodes here; a key declaration the vault cannot bind
/// refuses here.
pub(super) fn vault_ontology(ontology: Option<&CodecOntology>) -> Result<Option<VaultOntology>> {
    let Some(ontology) = ontology else {
        return Ok(None);
    };
    let refusal = |what: String| md::vault_error(format!("the committed ontology: {what}"));
    let document = ontology_graph_spec::decode_json(&ontology.0.to_string())
        .map_err(|e| refusal(e.to_string()))?;
    // The vocabulary: every declared relationship type, by its Neo4j
    // type token. The host's expressibility gate refused the
    // empty-string type, so a surviving entry's type is that gate's
    // proven invariant.
    let rel_types = document
        .relationships
        .values()
        .map(|relationship| relationship.r#type.clone())
        .collect();
    // The key declarations (ADR-0649 §2), keyed by the identity fold:
    // [`keys_of`] refuses both ambiguity shapes closed — a two-key node
    // type, and two node types whose identifying labels collide under
    // the fold.
    let keys = keys_of(&document).map_err(refusal)?;
    Ok(Some(VaultOntology { rel_types, keys }))
}

/// One key declaration as the fold-keyed table holds it (see
/// [`keys_of`]): the declaring node type's identifying label — kept for
/// the collision refusal, which names both declarers — and the declared
/// key property, the fact the returned map answers.
struct KeyDeclaration {
    /// The declaring node type's identifying label.
    label: String,
    /// The declared key property.
    key: String,
}

/// Extract the key declarations (ADR-0649 §2): each node type's
/// identifying label and its key property — the property's addressable
/// id is its name (the map key, never the display name,
/// ADR-0364 §5.1). A key declaration is a `KEY` constraint entry
/// covering exactly one property: the decode turns the `key: true`
/// shorthand into exactly that, so both spellings of the declaration
/// bind. The returned map is keyed by the vault's one identity
/// relation (the composed fold, ADR-0647) so the declarations and the
/// walked labels meet at one direct lookup in
/// [`VaultOntology::bind_keys`]. Every ambiguity shape refuses closed:
/// an explicitly empty identifying label (the module's present-but-
/// empty policy, as the index-name extraction refuses its own), a node
/// type declaring two key properties, and two node types whose
/// identifying labels collide under the fold — never a silent
/// first-wins by map order. The refusal reasons are bare —
/// [`vault_ontology`] wraps each once.
fn keys_of(document: &GraphModel) -> std::result::Result<BTreeMap<String, String>, String> {
    // One table: the fold → the key declaration ([`KeyDeclaration`]).
    // The fold keys it — the identity relation the declarations bind
    // through — and the declared label rides the value for the
    // collision refusal's message, naming both node types.
    let mut declared: BTreeMap<String, KeyDeclaration> = BTreeMap::new();
    for (node_id, node) in &document.nodes {
        // The module's present-but-empty policy, one spelling: an
        // explicitly empty identifying label is a hand edit, not an
        // absent member — refused naming the entry, exactly as the
        // index-name extraction refuses its own empty name.
        let label = match node.labels.identifier.as_deref() {
            Some("") => {
                return Err(format!(
                    "node type '{node_id}' declares an empty identifying label; a label \
                     is non-empty"
                ))
            }
            Some(label) => label,
            None => continue,
        };
        // A node type's key declarations: the property lists its `KEY`
        // constraint entries cover, retained per entry — the decode
        // turns the `key: true` shorthand into exactly that shape, so
        // both spellings of the declaration bind, and the arms below
        // read the real declaration structure.
        let keys: Vec<&[String]> = node
            .constraints
            .values()
            .filter(|constraint| constraint.r#type == ConstraintType::Key)
            .map(|constraint| constraint.properties.as_slice())
            .collect();
        match keys.as_slice() {
            [] => continue,
            [[only]] => {
                // The insert answers the previous declaration under the
                // same fold — one lookup, the collision check and the
                // insert one operation, never a check-then-insert pair
                // that could drift apart.
                if let Some(first) = declared.insert(
                    md::fold_case(label),
                    KeyDeclaration {
                        label: label.to_string(),
                        key: only.clone(),
                    },
                ) {
                    return Err(format!(
                        "node types '{}' and '{label}' declare the same identifying \
                         label under the vault's identity fold; one label, one key \
                         declaration",
                        first.label
                    ));
                }
            }
            // The many arm reads the retained structure: which many
            // shape happened — one property asserted by several
            // entries, or several distinct properties — is the
            // extracted verdict's ([`many_declarations_refusal`]).
            _ => return Err(many_declarations_refusal(label, &keys)),
        }
    }
    Ok(declared
        .into_iter()
        .map(|(fold, declaration)| (fold, declaration.key))
        .collect())
}

/// The many-shape verdict for a node type whose `KEY` entries cover
/// anything but exactly one property (see [`keys_of`]'s many arm):
/// the distinct properties the entries cover decide which many shape
/// happened — one property asserted by several entries (the
/// decode-expanded `key` flag beside an explicit entry naming the same
/// property), or several distinct properties — so the verdict reads
/// the retained structure, not the entry count.
fn many_declarations_refusal(label: &str, keys: &[&[String]]) -> String {
    let mut distinct: Vec<&str> = keys
        .iter()
        .flat_map(|props| props.iter())
        .map(String::as_str)
        .collect();
    distinct.sort_unstable();
    distinct.dedup();
    // The declared clause is selected once and the model fact composed
    // once — the two arms cannot drift apart.
    let declared = match distinct.as_slice() {
        [one] => format!("the key property '{one}' more than once"),
        _ => "more than one key property".to_owned(),
    };
    format!("node type '{label}' declares {declared}; a node type has one Concept ID")
}

impl VaultOntology {
    /// Seed the load's vocabulary: the file's relationship types join
    /// the set the map-form classification consults, before the parse
    /// runs. The key declarations deliberately do NOT seed here —
    /// they bind after the parse, against the walked labels, through
    /// [`Self::bind_keys`].
    pub(super) fn seed_vocabulary(&self, learned: &mut LearnedSchema) {
        learned.rel_types.extend(self.rel_types.iter().cloned());
    }

    /// Bind the file's key declarations to the walked labels, through
    /// the vault's one identity relation (the case fold, composed —
    /// ADR-0647): a declaration whose label differs only in case or
    /// normalization from a label directory (`label: person` for
    /// `Person/`) binds to the walked canonical spelling, never
    /// silently missing it. Binding overrides both the sidecar's
    /// stale record and the value-matching inference — a declared key
    /// that disagrees with a filename refuses the load, exactly as
    /// ADR-0649 decision 2 records. A declaration matching no walked
    /// label under the fold is a forward declaration — the schema
    /// describes a label the vault does not carry yet — and stays
    /// inert: the keys map is keyed by walked labels only, and the
    /// vocabulary of an absent label has nothing to bind.
    ///
    /// The walked labels arrive as the canonicalization pass's own
    /// fold→canonical-label table — the declarations are keyed by the
    /// same fold ([`keys_of`]), so each declaration meets the walked
    /// spelling at one direct lookup, never a re-folded walked set.
    pub(super) fn bind_keys(
        &self,
        label_folds: &BTreeMap<String, String>,
        learned_keys: &mut BTreeMap<String, String>,
    ) {
        // The walked table is fold-unique (canonicalize_by_fold dropped
        // the losers) and the declarations are keyed by the same fold,
        // so each declaration matches at most one walked label at a
        // direct lookup — no re-fold, and no remove: the fold-collision
        // case was refused where the declarations were built.
        for (fold, key) in &self.keys {
            let Some(walked_label) = label_folds.get(fold) else {
                continue;
            };
            learned_keys.insert(walked_label.clone(), key.clone());
        }
    }
}
