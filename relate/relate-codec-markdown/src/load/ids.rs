//! The load path's identity resolution (ADR-0406 §4, ADR-0877): the
//! vault-key index the link pass resolves targets through, and the link
//! pass itself — materializing stub nodes for unresolved targets. The
//! codec speaks keys only; the host restores every key's id.

use std::collections::{BTreeMap, BTreeSet};

use relate_markdown as md;
use relate_markdown::fold_case;
use relate_model::folder_codec::{CodecNode, CodecRel};
use relate_model::CypherValue;

use super::super::label_keys::{claim_identity, ClaimTable};
use super::super::vault::file_name;
use super::super::{rel_identity, vault_key, DEFAULT_KEY_PROPERTY};
use super::exchange_props;
use relate_core::Result;

/// The two link-resolution indexes over the vault keys the load knows —
/// every walked file's, then every stub's as the link pass materializes
/// it: the short-form candidate index and the full-form fold index. The
/// two cannot desync by construction: every key enters through
/// [`KeyIndex::insert`].
pub(super) struct KeyIndex {
    short_links: ShortLinkIndex,
    /// fold(vault key) → the first-registered key of that fold — the
    /// full-form link pass resolves a case- or normalization-variant
    /// key spelling through it (the vault's one identity relation,
    /// ADR-0406 §2 + ADR-0647) instead of an exact match, so a variant
    /// link resolves to the existing node and never stubs a duplicate.
    by_fold: BTreeMap<String, String>,
}

impl KeyIndex {
    /// The index over the walked files' keys, in path order.
    pub(super) fn of(parsed: &[super::ParsedFile]) -> Self {
        let mut index = KeyIndex {
            short_links: ShortLinkIndex::default(),
            by_fold: BTreeMap::new(),
        };
        for file in parsed {
            index.insert(&file.key);
        }
        index
    }

    /// The one key insertion: the key enters both link indexes together
    /// — idempotent (a first-wins fold entry).
    fn insert(&mut self, key: &str) {
        self.short_links.insert(key);
        self.by_fold
            .entry(fold_case(key))
            .or_insert_with(|| key.to_string());
    }

    /// The canonical key registered under `key`'s fold, `None` when the
    /// name is novel.
    fn registered_under_fold(&self, key: &str) -> Option<String> {
        self.by_fold.get(&fold_case(key)).cloned()
    }
}

/// The walked-label index (ADR-0406 §2): the two distinct facts the
/// full-form target resolution consults — which label folds some node
/// carries as its **primary** label (with the canonical spelling: the
/// `Label/<key>` namespace that owns node identity), and which folds
/// are carried as **extra** labels (with the substituting primary of
/// the first file in walk order, the secondary-label mapping §2
/// defines). The two are never one map: a label that real nodes carry
/// as primary while other, earlier-sorted files carry it as extra must
/// resolve at its own namespace, never be hijacked by the substitution.
///
/// `primary` is the canonicalization pass's own fold→canonical-label
/// table, handed over by [`super::parse_and_canonicalize_files`] — the
/// walked-label fact's one home, never re-derived by re-folding the
/// files here; this index adds only `secondary`, the extra-label
/// claims the canonicalization pass does not see.
struct WalkedLabelIndex<'a> {
    primary: &'a BTreeMap<String, String>,
    secondary: BTreeMap<String, String>,
}

impl<'a> WalkedLabelIndex<'a> {
    fn of(canonical: &'a super::CanonicalVault) -> Self {
        let mut index = WalkedLabelIndex {
            primary: &canonical.label_folds,
            secondary: BTreeMap::new(),
        };
        for file in &canonical.files {
            for label in &file.doc.extra_labels {
                index
                    .secondary
                    .entry(fold_case(label))
                    .or_insert_with(|| file.label.clone());
            }
        }
        index
    }
}

/// The link pass's stub record (ADR-0806's enforced-set input): the
/// labels the pass materialized a stub under — each with the key
/// property its stub carries — and the stub identities under the
/// vault's one claim relation, each with the stub's vault key. The
/// label-key rule's second load stage
/// ([`super::label_keys::enforce_stub_label_keys`]) consults it once
/// the pass is done. The maps are private and [`StubCarriers::carried`]
/// the only writer, so the record cannot desync from the stub rows the
/// pass emits.
pub(super) struct StubCarriers {
    labels: BTreeMap<String, (String, String)>,
    identities: ClaimTable<String>,
}

impl StubCarriers {
    /// The stub-carried label under a fold: its spelling and the key
    /// property its stub carries.
    pub(super) fn label_carrier(&self, folded: &str) -> Option<(&str, &str)> {
        self.labels
            .get(folded)
            .map(|(label, key)| (label.as_str(), key.as_str()))
    }

    /// The stub holding an identity — the duplicate refusal's first
    /// carrier, by its vault key.
    pub(super) fn identity_of(&self, identity: &(String, String)) -> Option<&str> {
        self.identities.get(identity).map(String::as_str)
    }

    /// One materialized stub's registration — [`stub_row`] is the only
    /// call site.
    fn carried(&mut self, label: &str, key_name: &str, name: &str, key: &str) {
        self.labels
            .entry(fold_case(label))
            .or_insert_with(|| (label.to_string(), key_name.to_string()));
        let previous = self
            .identities
            .insert(claim_identity(label, name), key.to_string());
        debug_assert!(
            previous.is_none(),
            "the resolver stubs a novel identity once"
        );
    }
}

/// A resolved full-form target (ADR-0406 §4): the existing node's key,
/// or the not-yet-materialized stub — a real node with the link's label
/// and key value, ready to be filled in (Obsidian's click-to-create).
enum ResolvedTarget {
    Existing(String),
    Stub(CodecNode),
}

/// The target key under `namespace`, resolved through the vault's one
/// identity relation (the fold), as the registered canonical key when
/// the pass already holds that key — `None` when the name is novel.
fn resolve_at(keys: &KeyIndex, namespace: &str, key: &str) -> Option<String> {
    keys.registered_under_fold(&vault_key(namespace, key))
}

/// The resolve-or-stub step the two miss arms share: the target key
/// under `namespace` when the pass already holds it, else the §4 stub
/// materialized under that same label.
fn resolve_or_stub(
    learned: &BTreeMap<String, String>,
    keys: &mut KeyIndex,
    stubs: &mut StubCarriers,
    namespace: &str,
    key: &str,
) -> ResolvedTarget {
    resolve_at(keys, namespace, key).map_or_else(
        || stub_row(learned, keys, stubs, namespace, key),
        ResolvedTarget::Existing,
    )
}

/// Resolve a full-form link target (ADR-0406 §2/§4): the named label's
/// **own namespace** first — `[[Label/<key>]]` names the `Label/`
/// directory, which owns node identity; then, only for a label no node
/// carries as primary, §2's secondary substitution to the primary of
/// the first file carrying it as extra; the miss arms materialize a stub
/// under the **named** label, and only after [`resolve_at`] proved the
/// name novel: a repeated link to the same not-yet-existing target
/// resolves to the first stub instead of stubbing a second node.
fn resolve_full_target(
    learned: &BTreeMap<String, String>,
    keys: &mut KeyIndex,
    stubs: &mut StubCarriers,
    labels: &WalkedLabelIndex,
    label: &str,
    key: &str,
) -> ResolvedTarget {
    let folded = fold_case(label);
    if let Some(named) = labels.primary.get(&folded) {
        return resolve_or_stub(learned, keys, stubs, named, key);
    }
    if let Some(target) = labels
        .secondary
        .get(&folded)
        .and_then(|primary| resolve_at(keys, primary, key))
    {
        return ResolvedTarget::Existing(target);
    }
    resolve_or_stub(learned, keys, stubs, label, key)
}

/// The label-key rule's link half (ADR-0806): a full-form target onto an
/// identity a walked file claims as an extra label refuses, naming the
/// link's file and the claimer — never stubbing a second carrier over
/// the claim.
fn refuse_claimed_identity(
    claims: &ClaimTable<String>,
    path: &str,
    label: &str,
    key: &str,
) -> Result<()> {
    if let Some(claimer) = claims.get(&claim_identity(label, key)) {
        return Err(md::vault_error(format!(
            "{path}: link target [[{label}/{key}]] is already claimed by {claimer}, which \
             carries the label with that key value"
        )));
    }
    Ok(())
}

/// One stub row (the shared miss arm): the label's key property
/// mirroring the wikilink's key segment, both segments composed to the
/// canonical spelling (ADR-0647). The stub label's key property: the
/// learned schema's record for that exact spelling, else the default.
fn stub_row(
    learned: &BTreeMap<String, String>,
    keys: &mut KeyIndex,
    stubs: &mut StubCarriers,
    label: &str,
    key: &str,
) -> ResolvedTarget {
    let label = md::compose(label);
    let name = md::compose(key);
    let target_key = vault_key(&label, &name);
    let key_name = learned
        .get(&label)
        .cloned()
        .unwrap_or_else(|| DEFAULT_KEY_PROPERTY.to_string());
    keys.insert(&target_key);
    stubs.carried(&label, &key_name, &name, &target_key);
    ResolvedTarget::Stub(CodecNode {
        key: target_key,
        labels: vec![label],
        props: [(key_name, CypherValue::Str(name))].into_iter().collect(),
    })
}

/// Resolve a short-form link target (ADR-0406 §4): the unique
/// case-folded name match over the known keys. No match, or several,
/// fails closed with the authored errors naming the file.
fn resolve_short_target(keys: &KeyIndex, path: &str, name: &str) -> Result<String> {
    match keys.short_links.candidates(fold_case(name)) {
        Some(group) if group.len() == 1 => Ok(group
            .iter()
            .next()
            .expect("a one-element group holds its element")
            .clone()),
        None => Err(md::vault_error(format!(
            "{path}: short-form link [[{name}]] has no candidate; use the \
             full form [[Label/<key>]] or create the note"
        ))),
        Some(group) => {
            let listed = group
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            Err(md::vault_error(format!(
                "{path}: short-form link [[{name}]] is ambiguous between {listed}; \
                 use the full form"
            )))
        }
    }
}

/// The short-form link candidate index: every known key grouped by its
/// case-folded basename, so a `[[name]]` target resolves at one lookup.
#[derive(Default)]
struct ShortLinkIndex {
    by_folded_name: BTreeMap<String, BTreeSet<String>>,
}

impl ShortLinkIndex {
    fn insert(&mut self, key: &str) {
        self.by_folded_name
            .entry(fold_case(file_name(key)))
            .or_default()
            .insert(key.to_string());
    }

    fn candidates(&self, folded_name: String) -> Option<&BTreeSet<String>> {
        self.by_folded_name.get(&folded_name)
    }
}

/// What the link pass decoded: every relationship from the files'
/// outgoing links, the stub nodes it materialized for unresolved
/// full-form targets (in link order), and the stub record.
pub(super) struct Links {
    pub(super) rels: Vec<CodecRel>,
    pub(super) stubs: Vec<CodecNode>,
    pub(super) carriers: StubCarriers,
}

/// Load phase 3 (ADR-0406 §4): relationships from outgoing links, with
/// unresolved full-form targets materialized as stub nodes. `claims` is
/// the label-key rule's enforced set: a full-form target onto a claimed
/// identity refuses before the ladder could stub a second carrier over
/// it.
pub(super) fn resolve_links_and_stubs(
    canonical: &super::CanonicalVault,
    learned_keys: &BTreeMap<String, String>,
    claims: &ClaimTable<String>,
    keys: &mut KeyIndex,
    value_encoding: u64,
) -> Result<Links> {
    let labels = WalkedLabelIndex::of(canonical);
    let mut carriers = StubCarriers {
        labels: BTreeMap::new(),
        identities: BTreeMap::new(),
    };
    let mut rels = Vec::new();
    let mut stubs = Vec::new();
    // Set semantics (ADR-0406 §2): the crate already deduplicated exact
    // entries within each list, and two entries resolving to one
    // relationship identity — a case-variant spelling of the same
    // target — are one relationship.
    let mut seen = BTreeSet::new();
    for file in &canonical.files {
        for (rel_type, entries) in &file.doc.links {
            for entry in entries {
                let target = match &entry.target {
                    md::LinkTarget::Full { label, key } => {
                        refuse_claimed_identity(claims, &file.path, label, key)?;
                        match resolve_full_target(
                            learned_keys,
                            keys,
                            &mut carriers,
                            &labels,
                            label,
                            key,
                        ) {
                            ResolvedTarget::Existing(target) => target,
                            ResolvedTarget::Stub(node) => {
                                let target = node.key.clone();
                                stubs.push(node);
                                target
                            }
                        }
                    }
                    md::LinkTarget::Short(name) => resolve_short_target(keys, &file.path, name)?,
                };
                if !seen.insert(rel_identity(
                    &file.key,
                    rel_type,
                    &target,
                    &entry.properties,
                )) {
                    continue;
                }
                let props = exchange_props(&entry.properties, value_encoding, || {
                    format!("{}: relationship {rel_type}", file.path)
                })?;
                rels.push(CodecRel {
                    rel_type: rel_type.clone(),
                    start: file.key.clone(),
                    end: target,
                    props,
                });
            }
        }
    }
    Ok(Links {
        rels,
        stubs,
        carriers,
    })
}
