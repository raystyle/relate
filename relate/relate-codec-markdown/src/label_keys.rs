//! The label-key rule's one home (ADR-0806): a file that carries a
//! keyed label mirrors that label's key — ADR-0406 §2's identity rule
//! extended over every label a carrier holds, not just its
//! directory's. This module holds everything the rule needs except the
//! two pipeline orchestrations: the carrier-agnostic core (the table
//! vocabulary, the claim-candidate iteration, the carrier designation,
//! the key-mirror check with its sanitize step, the duplicate
//! refusals, the key-choice remedy), the load's fill policy
//! ([`mirror_key_property`] — a missing key takes the name segment,
//! rendered naming the file), and the checkpoint's write-side wrapper
//! ([`LabelKeyPlan`] — a missing key refuses, naming the node, because
//! a committed graph must reopen). The pipelines keep only what is
//! bound to their own carriers: `load/label_keys.rs`'s two stages —
//! `enforce_label_keys` over the walked labels inside the parse
//! phase, `enforce_stub_label_keys` over the first stage's deferred
//! candidates between the link pass and the node install — walk the
//! parsed files (their own type) through the fill policy, and
//! `checkpoint.rs` plans nodes through
//! [`LabelKeyPlan`], its primary key choice crossing the shared
//! sanitize step — never a second spelling of the rule on any side
//! (LABS-311: sibling-shared helpers go in the lowest shared module).

use std::collections::{btree_map::Entry, BTreeMap, BTreeSet};

use relate_core::{Error, Result};
use relate_markdown as md;
use relate_model::folder_codec::{
    EncodeNode, MAX_COMPONENT_BYTES, MAX_FILE_NAME_BYTES, MAX_FOLDER_PATH_BYTES,
};
use relate_model::CypherValue;
use serde_json::Value as Json;

use super::record::LearnedSchema;
use super::{refusal_text, NODE_FILE_SUFFIX};

/// The file-stem budget the derive crossing reserves (ADR-0875):
/// [`MAX_FILE_NAME_BYTES`] minus the node-file suffix, leaving room
/// inside [`MAX_COMPONENT_BYTES`] for both `.md` and the host's atomic
/// temp suffix.
const MAX_STEM_BYTES: usize = MAX_FILE_NAME_BYTES - NODE_FILE_SUFFIX.len();

/// The label-key rule's one carrier table (ADR-0806): identity —
/// `(label fold, name fold)`, the vault's one identity relation
/// (ADR-0647) — → the first carrier's designation. The load's table
/// holds the enforced extra-label claims (the claimer's path; the link
/// pass's stub refusal consults it); the link pass's stub record holds
/// its stubs' identities (the stub node's id; the second load stage's
/// duplicate refusal names it); the checkpoint's holds every
/// carrier (the first node id; the duplicate refusal names it).
pub(super) type ClaimTable<V> = BTreeMap<(String, String), V>;

/// One carrier identity under the vault's one identity relation: the
/// `(label fold, name fold)` pair every carrier table keys on and
/// every duplicate refusal judges — constructed here, never re-spelled
/// as a bare pair of folds at a call site.
pub(super) fn claim_identity(label: &str, name: &str) -> (String, String) {
    (md::fold_case(label), md::fold_case(name))
}

/// The claim-candidate iteration both carrier passes run over a
/// carrier's extra labels (ADR-0806): each label, distinct under the
/// vault's one identity fold — the carrier's own label skipped (its
/// own identity is the directory arm's, never a claim) and
/// fold-variants within one carrier deduped (`Spec` and `SPEC` are one
/// claim, never a duplicate a file carries with itself). The carrier's
/// own fold seeds the seen set, so one membership test covers both
/// skips; a forward declaration consumes a slot without yielding,
/// which no claim ever reads. Each surviving label leaves with its
/// fold — the key-resolution lookup, computed once here — and its
/// claim joins the carrier table through [`claim_identity`].
pub(super) fn distinct_extra_labels<'a>(
    own_label: &str,
    labels: impl IntoIterator<Item = &'a str>,
) -> impl Iterator<Item = (&'a str, String)> {
    let mut seen = BTreeSet::from([md::fold_case(own_label)]);
    labels.into_iter().filter_map(move |label| {
        let folded = md::fold_case(label);
        seen.insert(folded.clone()).then_some((label, folded))
    })
}

/// The one carrier designation the refusals name (ADR-0806): the
/// load's file path or stub, or the checkpoint's node id — the mirror
/// refusals, the shared sanitize crossing, and the duplicate
/// refusal's both ends render it, once here, never re-spelled at a
/// refusal site.
#[derive(Clone, Copy)]
pub(super) enum Carrier<'a> {
    /// The load's carrier: the file's vault path, as walked.
    File(&'a str),
    /// The checkpoint's carrier: the planned node's id.
    Node(i64),
    /// A stub the load's link pass materialized, by its vault key.
    Stub(&'a str),
}

impl Carrier<'_> {
    /// The refusal a carrier's label-key failure raises, by the side
    /// the carrier belongs to (ADR-0877's two kinds): a file or stub the
    /// load cannot read is `malformed`, a node the checkpoint cannot
    /// write `unsupported`.
    fn refusal(self, message: String) -> Error {
        match self {
            Carrier::File(_) | Carrier::Stub(_) => md::vault_error(message),
            Carrier::Node(_) => md::vault_unsupported(message),
        }
    }
}

impl std::fmt::Display for Carrier<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Carrier::File(path) => write!(f, "{path}"),
            Carrier::Node(id) => write!(f, "node {id}"),
            Carrier::Stub(key) => write!(f, "the stub of the link [[{key}]]"),
        }
    }
}

/// The key-choice refusals' one remedy suffix (REL8-1997): a
/// learned-or-inferred key property is not the only spelling — the
/// vault's committed ontology file (ADR-0649) declares per-label key
/// properties, and its declarations bind the load and the checkpoint
/// alike. Every refusal that fires on the *choice* of key property
/// carries this suffix through the one helper, never a hand-spelled
/// copy per message; the file-name spellings come from the ontology
/// module's one table.
pub fn key_property_remedy(label: &str) -> String {
    format!(
        "pin another property by declaring key: true on the :{label} node type \
         in the vault's committed ontology file ({} or {} at the vault root, or \
         the file {}'s ontology locator names)",
        relate_core::ONTOLOGY_YAML_FILE,
        relate_core::ONTOLOGY_JSON_FILE,
        relate_core::STORE_CONFIG_FILE
    )
}

/// The one constructor of the key-choice refusals (REL8-1997, shared
/// by both halves of the label-key rule and the sanitize crossing
/// alike): `message` is the refusal's complete lead text (its own
/// prefix included); the vault prefix, the shared remedy suffix and
/// the separator are owned here, never per message; the carrier
/// decides the refusal's kind ([`Carrier::refusal`]).
fn key_choice_refusal(carrier: Carrier<'_>, message: String, label: &str) -> Error {
    carrier.refusal(format!("{message}; {}", key_property_remedy(label)))
}

/// The one sanitize-with-remedy crossing (REL8-1997): the name
/// sanitizer applied to a key value, its refusal rendered once
/// through the one key-choice constructor [`key_choice_refusal`] —
/// naming the carrier, carrying the one remedy suffix. The primary
/// key choice crosses it through [`derive_key_name`]; the mirror check
/// ([`check_key_mirror`]) crosses it against the carrier's planned name.
fn sanitize_key_name(carrier: Carrier<'_>, label: &str, value: &str) -> Result<String> {
    md::sanitize_name_path(value)
        .map_err(|e| key_choice_refusal(carrier, format!("{carrier}: {}", refusal_text(&e)), label))
}

/// The checkpoint's one derive crossing (ADR-0875): sanitizes the key
/// value and ensures the final segment stays within [`MAX_STEM_BYTES`]
/// so the written file and its atomic temp name fit inside
/// [`MAX_COMPONENT_BYTES`].
pub(super) fn derive_key_name(carrier: Carrier<'_>, label: &str, value: &str) -> Result<String> {
    let name = sanitize_key_name(carrier, label, value)?;
    let stem_len = name
        .rsplit('/')
        .next()
        .expect("a split of a non-empty name yields a final segment")
        .len();
    if stem_len > MAX_STEM_BYTES {
        return Err(key_choice_refusal(
            carrier,
            format!(
                "{carrier}: the sanitized key value of :{label} is a {stem_len}-byte file stem, \
                 over the {MAX_STEM_BYTES}-byte stem budget the {MAX_COMPONENT_BYTES}-byte \
                 filesystem component cap leaves for the file and its temp name"
            ),
            label,
        ));
    }
    Ok(name)
}

/// The body-property key refusal's one constructor (ADR-0875): both
/// codec sides refuse a key property that belongs to the label's
/// resolved body list through this helper.
pub(super) fn refuse_body_property_key(carrier: Carrier<'_>, label: &str, key_name: &str) -> Error {
    key_choice_refusal(
        carrier,
        format!(
            "{carrier}: the key property '{key_name}' of label :{label} is a body property of \
             that label; body properties are prose sections, never identity"
        ),
        label,
    )
}

fn rename_key_refusal(
    carrier: Carrier<'_>,
    label: &str,
    key_name: &str,
    reason: impl std::fmt::Display,
) -> Error {
    key_choice_refusal(
        carrier,
        format!("{carrier} of label {label} {reason}; rename its '{key_name}' value"),
        label,
    )
}

/// The plan's one path-budget refusal (ADR-0875): refuses a composed
/// vault path past [`MAX_FOLDER_PATH_BYTES`] before the apply runs.
pub(super) fn path_budget_refusal(
    carrier: Carrier<'_>,
    label: &str,
    key_name: &str,
    path_len: usize,
) -> Error {
    rename_key_refusal(
        carrier,
        label,
        key_name,
        format_args!(
            "plans a {path_len}-byte vault path, over the {MAX_FOLDER_PATH_BYTES}-byte vault \
             path budget"
        ),
    )
}

/// The plan's one reserved-view refusal (ADR-0406 §4, ADR-0875):
/// refuses a key value that would render onto a regenerated view file.
pub(super) fn view_name_refusal(
    carrier: Carrier<'_>,
    label: &str,
    key_name: &str,
    path: &str,
) -> Error {
    rename_key_refusal(
        carrier,
        label,
        key_name,
        format_args!("would render to the reserved view file '{path}'"),
    )
}

/// The one label-less refusal shared by commit checks and the
/// checkpoint plan (ADR-0875).
pub(super) fn labelless_node_refusal(node_id: i64) -> Error {
    md::vault_unsupported(format!(
        "node {node_id} has no label; the markdown vault requires at least one label per node"
    ))
}

/// Whether a sanitized key value and a filename stem name the same
/// vault identity under the codec's one case fold (ADR-0647).
fn names_fold_equal(sanitized: &str, name: &str) -> bool {
    md::fold_case(sanitized) == md::fold_case(name)
}

/// Whether a raw property value sanitizes to a fold-equal spelling of
/// `name` — the boolean twin of [`check_key_mirror`] shared with
/// load-side key inference so the identity rule has one spelling.
pub(super) fn value_matches_name(value: &str, name: &str) -> bool {
    md::sanitize_name_path(value).is_ok_and(|sanitized| names_fold_equal(&sanitized, name))
}

/// The one key-mirror check every carrier of a keyed label crosses
/// (ADR-0806, ADR-0406 §2's identity rule over every label a carrier
/// holds): a present string key value must sanitize to a fold-equal
/// spelling of the carrier's name — the same case-insensitivity the
/// identity model uses everywhere (Unicode-aware `fold_case`, never
/// ASCII) — and both refusals render here once, through the carrier's
/// own designation: the mismatch through [`key_choice_refusal`] with
/// the one key-choice remedy, the sanitize refusal through
/// [`sanitize_key_name`]. The absent key is each side's own policy
/// (the load fills the name segment, the checkpoint refuses — a
/// committed graph must reopen).
fn check_key_mirror(
    carrier: Carrier<'_>,
    label: &str,
    key_name: &str,
    name: &str,
    value: &str,
) -> Result<()> {
    let sanitized = sanitize_key_name(carrier, label, value)?;
    if !names_fold_equal(&sanitized, name) {
        return Err(key_choice_refusal(
            carrier,
            format!(
                "{carrier}: key property '{key_name}' of label :{label} value '{value}' does \
                 not match its filename '{name}'"
            ),
            label,
        ));
    }
    Ok(())
}

/// The load's fill policy over the shared mirror check
/// ([`check_key_mirror`], ADR-0806 and ADR-0406 §2's identity rule): a
/// present key value crosses the check — its refusals rendered naming
/// the file (the load's carrier designation), with the one key-choice
/// remedy — and stays as the file wrote it, with one canonicalization:
/// composed to the engine's NFC spelling (ADR-0647 — normalization is
/// canonically equivalent, carries no information, and the vault heals
/// to the composed form). Every other character the filename's
/// sanitizer replaces stays as written: the sanitizer's output is the
/// filename's spelling, never the property's (REL8-3416: replacing a
/// passing value with the name segment lost every character the
/// filename cannot carry — `:` in a title — and the next checkpoint
/// baked the loss into the file). A missing key takes the name
/// segment, the segment's canonical spelling: the file is the identity
/// (OKF Concept ID), one insert, spelled once. `label` is the label
/// whose key mirrors here — the file's directory label or the walked
/// spelling of the label it claims.
pub(super) fn mirror_key_property(
    properties: &mut BTreeMap<String, Json>,
    label: &str,
    key_name: &str,
    name: &str,
    path: &str,
) -> Result<()> {
    let value = match properties.get(key_name) {
        None => name.to_string(),
        Some(Json::String(written)) => {
            check_key_mirror(Carrier::File(path), label, key_name, name, written)?;
            md::compose(written)
        }
        Some(other) => {
            return Err(key_choice_refusal(
                Carrier::File(path),
                format!("{path}: key property '{key_name}' must be a string, found {other}"),
                label,
            ))
        }
    };
    properties.insert(key_name.to_string(), Json::String(value));
    Ok(())
}

/// The checkpoint's one key-property extraction (the primary key
/// choice of ADR-0406 §2 and the extra-label enforcement of ADR-0806
/// alike): the present key property as a string — the missing and
/// non-string refusals firing here, once, with the one remedy
/// decoration, never re-spelled at either caller. The sanitize step is
/// the one shared crossing ([`sanitize_key_name`]): an extra-label
/// carrier crosses it inside the mirror check ([`check_key_mirror`]),
/// comparing against the planned name; the primary key choice crosses
/// it to *derive* its name — the one crossing without a mirror to
/// compare against.
pub(super) fn extract_key_value<'a>(
    node: &'a EncodeNode,
    label: &str,
    key_name: &str,
) -> Result<&'a str> {
    match node.props.get(key_name) {
        Some(CypherValue::Str(value)) => Ok(value.as_str()),
        None => Err(key_choice_refusal(
            Carrier::Node(node.id),
            format!(
                "node {} has no '{key_name}' property for the :{label} it carries; the \
                 markdown vault requires a non-null unique '{key_name}' on every node \
                 carrying :{label}",
                node.id
            ),
            label,
        )),
        Some(_) => Err(key_choice_refusal(
            Carrier::Node(node.id),
            format!(
                "node {} of label {label}: key property '{key_name}' must be a string",
                node.id
            ),
            label,
        )),
    }
}

/// The duplicate-carrier refusal's one constructor (ADR-0806): a
/// label's key value is unique across the carriers that carry it —
/// the load's files and claims, the checkpoint's planned nodes — and
/// the refusal names both carriers through the one designation.
pub(super) fn duplicate_carrier(
    carrier: Carrier<'_>,
    label: &str,
    name: &str,
    first: Carrier<'_>,
) -> Error {
    carrier.refusal(format!(
        "{carrier}: label '{label}' with key value '{name}' is already carried by {first}; a \
         label's key value is unique across the carriers that carry it"
    ))
}

/// The label-key rule's checkpoint half (ADR-0806), the write-side
/// wrapper: the fold-resolved key table (label fold → the key property
/// every carrier of that label must mirror — the learned keys resolved
/// through the vault's one identity relation, because the graph may
/// carry a label under a fold-variant spelling) and the claim set
/// (`(label fold, name fold)` → the first node id). A label no node
/// carries as primary has no key entry: a claim on it is a forward
/// declaration — its identity namespace has no directory yet — and
/// stays unenforced, exactly as the load leaves it.
pub(super) struct LabelKeyPlan {
    keyed: BTreeMap<String, String>,
    claims: ClaimTable<i64>,
}

impl LabelKeyPlan {
    pub(super) fn of(learned: &LearnedSchema) -> Self {
        // The learned keys are keyed by the primary labels nodes carry,
        // so the fold view is a pure re-keying; two fold-equal
        // spellings of one label keep the first in sorted order —
        // first-wins through the entry API, never a bare collect's
        // silent last-wins — so one key serves the namespace,
        // deterministic whatever the sidecar recorded, and reachable
        // only through a drifted sidecar holding two fold-equal
        // labels.
        let mut keyed = BTreeMap::new();
        for (label, key) in &learned.keys {
            keyed
                .entry(md::fold_case(label))
                .or_insert_with(|| key.clone());
        }
        Self {
            keyed,
            claims: BTreeMap::new(),
        }
    }

    /// The one key lookup over the fold view — the primary key choice
    /// resolves a label's key through it (no second learned table
    /// rides the plan beside it), and the extra-label arm of
    /// [`Self::enforce`] keys the same view with the fold the dedup
    /// step yields: one table, one resolution rule for primary and
    /// extra labels alike. A label the graph carries under a
    /// fold-variant spelling resolves to the one key its namespace
    /// holds.
    pub(super) fn key_for(&self, label: &str) -> Option<&str> {
        self.keyed.get(&md::fold_case(label)).map(String::as_str)
    }

    /// One registration through the claim table's entry API — the
    /// node's directory identity and every enforced claim cross it:
    /// the identity's first carrier recorded, or the duplicate
    /// refusal naming both.
    fn try_claim(&mut self, node: &EncodeNode, label: &str, name: &str) -> Result<()> {
        match self.claims.entry(claim_identity(label, name)) {
            Entry::Occupied(first) => Err(duplicate_carrier(
                Carrier::Node(node.id),
                label,
                name,
                Carrier::Node(*first.get()),
            )),
            Entry::Vacant(slot) => {
                slot.insert(node.id);
                Ok(())
            }
        }
    }

    /// One node's registrations and validations — the load's
    /// label-key pass mirrored over the graph: the node's directory
    /// identity joins the claim set, then every extra label that folds
    /// to a keyed label is validated (the claimed key must exist as a
    /// string sanitizing to the planned name — the primary precedent:
    /// the load fills a missing key, the checkpoint refuses, because a
    /// committed graph must reopen) and claimed. `extra_labels` is the
    /// node's sorted label slice past the primary; the claim iteration
    /// seeds its seen set with the primary's fold, so a fold-variant
    /// of the primary among the extras is skipped exactly like the
    /// primary itself — fold-deduped per node (two spellings of one
    /// label are one claim), forward declarations left alone.
    pub(super) fn enforce(
        &mut self,
        node: &EncodeNode,
        primary: &str,
        name: &str,
        extra_labels: &[String],
    ) -> Result<()> {
        self.try_claim(node, primary, name)?;
        for (label, folded) in
            distinct_extra_labels(primary, extra_labels.iter().map(String::as_str))
        {
            let Some(key_name) = self.keyed.get(&folded) else {
                continue;
            };
            let key_value = extract_key_value(node, label, key_name)?;
            check_key_mirror(Carrier::Node(node.id), label, key_name, name, key_value)?;
            self.try_claim(node, label, name)?;
        }
        Ok(())
    }
}
