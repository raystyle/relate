//! The label-key rule's load stages (ADR-0806), mirroring how [`ids`]
//! holds the load's identity resolution beside the orchestrator: the
//! walked-label stage inside the parse phase, and the deferred-claim
//! stage once the link pass has materialized its stubs, with the
//! rule's state riding the named carrier ([`LabelKeyStage`]) the
//! orchestrator threads between them. The carrier-agnostic core — the
//! table vocabulary, the claim iteration, the carrier designation,
//! the mirror check and the refusals — lives in
//! [`super::super::label_keys`], shared with the checkpoint's plan;
//! this module owns the two pipeline orchestrations over the load's
//! own carrier type, the stage state, and the one claim registration
//! both stages share.

use std::collections::BTreeMap;

use relate_core::Result;

use super::super::label_keys::{
    claim_identity, distinct_extra_labels, duplicate_carrier, mirror_key_property,
    refuse_body_property_key, Carrier, ClaimTable,
};
use super::ids::StubCarriers;
use super::ParsedFile;

/// The label-key rule's stage state (ADR-0806): the enforced claims —
/// `(label fold, name fold)` → the claiming file's path, every
/// enforced extra-label claim — and the first stage's deferred
/// candidates ([`DeferredClaims`]), the second stage's whole input.
/// The walked-label stage fills it ahead of the link pass, whose stub
/// check consults the claims ([`Self::claims`]); the stub-carried
/// stage consumes it whole after the pass — nothing past that stage
/// reads the claims. Directory identities never ride it: the link
/// pass's stub check consults claims alone (a directory file's
/// identity is the primary namespace the resolution ladder resolves,
/// and every claim colliding with one was refused one pass earlier).
pub(super) struct LabelKeyStage {
    claims: ClaimTable<String>,
    deferred: DeferredClaims,
}

impl LabelKeyStage {
    /// The enforced claims' read view — the link pass's stub check
    /// consults it between the two stages.
    pub(super) fn claims(&self) -> &ClaimTable<String> {
        &self.claims
    }
}

/// The first stage's deferred-claim candidates (ADR-0806): the
/// `(claiming file vault key, label fold)` pairs whose extra label
/// folds to no walked directory — the second stage's whole input, so
/// the rule never walks the files twice. The claimer rides its vault
/// key — the file's stable identity, unique by the fold dedup the
/// canonicalization pass already ran — so the second stage resolves
/// it by identity over the files slice, never by position into a vec
/// it does not own. A fold the stub carriers do not hold either is a
/// forward declaration and stays unenforced.
type DeferredClaims = Vec<(String, String)>;

/// The one claim registration both load stages share (ADR-0806): the
/// identity — `(label fold, name fold)`, precomputed by the caller
/// through [`super::super::label_keys::claim_identity`] so each stage
/// folds it once per claim — with the first-carrier chain: the
/// identity's earlier carrier in the stage's own population (`prior`:
/// a directory file's path in the walked stage, a stub's vault key in
/// the stub-carried one), else the claim table's first claimant —
/// answers before the registration. A first carrier is the one
/// duplicate refusal, naming both carriers through the one
/// designation; a vacant identity registers the claimer.
fn register_claim(
    claims: &mut ClaimTable<String>,
    identity: (String, String),
    prior: Option<Carrier<'_>>,
    claimer: &str,
    carried: &str,
    name: &str,
) -> Result<()> {
    let first = prior.or_else(|| {
        claims
            .get(&identity)
            .map(|path| Carrier::File(path.as_str()))
    });
    match first {
        Some(first) => Err(duplicate_carrier(
            Carrier::File(claimer),
            carried,
            name,
            first,
        )),
        None => {
            claims.insert(identity, claimer.to_string());
            Ok(())
        }
    }
}

/// The label-key rule's first load stage (ADR-0806) — the walked
/// labels, run beside the parse phase: the directory label's key
/// mirrors first, so [`super::node_row`] decodes the properties as the
/// passes left them; an extra label folding to a walked directory
/// enforces through the same fill policy
/// ([`super::super::label_keys::mirror_key_property`]) and registers
/// its claim; an extra label folding to no walked directory defers as
/// a candidate — the ones the link pass's stubs carry enforce in the
/// second stage ([`enforce_stub_label_keys`]), the rest are forward
/// declarations. A second carrier of any identity — claim or directory
/// file — refuses naming both, through the one registration
/// ([`register_claim`]). Returns the rule's stage state
/// ([`LabelKeyStage`]) — the enforced claims for the link pass's stub
/// check, the deferred candidates for the second stage.
pub(super) fn enforce_label_keys(
    files: &mut [ParsedFile],
    keys: &BTreeMap<String, String>,
    label_folds: &BTreeMap<String, String>,
) -> Result<LabelKeyStage> {
    // The directory identities, local to this pass: the claim arms
    // judge every claim against them; nothing downstream reads them —
    // the stage's claim table carries claims alone.
    let mut directory: ClaimTable<String> = BTreeMap::new();
    for file in files.iter_mut() {
        let key_name = keys
            .get(&file.label)
            .expect("the inference keyed every walked label");
        mirror_key_property(
            &mut file.doc.properties,
            &file.label,
            key_name,
            &file.name,
            &file.path,
        )?;
        // `canonicalize_by_fold` drops every `(label fold, key fold)`
        // duplicate one pass earlier and `'/'` is fold-invariant, so a
        // directory identity is never re-carried — the assert pins the
        // invariant, never a second refusal here.
        let prev = directory.insert(claim_identity(&file.label, &file.name), file.path.clone());
        debug_assert!(
            prev.is_none(),
            "canonicalize_by_fold already deduplicated directory identities"
        );
    }
    let mut claims: ClaimTable<String> = BTreeMap::new();
    let mut deferred: DeferredClaims = Vec::new();
    for file in files.iter_mut() {
        for (_, folded) in distinct_extra_labels(
            &file.label,
            file.doc.extra_labels.iter().map(String::as_str),
        ) {
            // The walked spelling the claim resolves to — keyed by the
            // dedup's own fold; `None` is the forward declaration,
            // deferred as the second stage's candidate under the
            // claiming file's vault key.
            let Some(carried) = label_folds.get(&folded) else {
                deferred.push((file.key.clone(), folded));
                continue;
            };
            let key_name = keys
                .get(carried)
                .expect("the inference keyed every walked label");
            mirror_key_property(
                &mut file.doc.properties,
                carried,
                key_name,
                &file.name,
                &file.path,
            )?;
            let identity = claim_identity(carried, &file.name);
            let prior = directory
                .get(&identity)
                .map(|path| Carrier::File(path.as_str()));
            register_claim(
                &mut claims,
                identity,
                prior,
                &file.path,
                carried,
                &file.name,
            )?;
        }
    }
    Ok(LabelKeyStage { claims, deferred })
}

/// The label-key rule's second load stage (ADR-0806), run once the
/// link pass has materialized its stubs and ahead of the node install:
/// the enforced set mirrors the checkpoint's census rule (every graph
/// primary owns its directory after the checkpoint, and a
/// stub-carried label is one), so a candidate the first stage deferred
/// — its label folds to no walked directory — enforces here exactly
/// when the link pass stubbed a carrier under that label: the claim
/// carries the key property the stub itself carries (the record
/// [`StubCarriers`] holds, never a second resolution of it) through
/// the same fill policy, and registers through the one registration,
/// the stub's identity as the chain's prior. A label neither walked
/// nor stub-carried is a forward declaration and stays unenforced on
/// both sides of the codec. The stage installs no rows: it runs ahead
/// of the node pass, whose one batched install decodes the properties
/// as this stage left them. It consumes the stage state by value — the
/// deferred candidates are its whole input, and nothing past it reads
/// the claims — and resolves each claimer by its vault key over the
/// files slice it is handed, never by position.
pub(super) fn enforce_stub_label_keys(
    stage: LabelKeyStage,
    files: &mut [ParsedFile],
    stubs: &StubCarriers,
) -> Result<()> {
    let LabelKeyStage {
        mut claims,
        deferred,
    } = stage;
    if deferred.is_empty() {
        return Ok(());
    }
    let mut by_key: BTreeMap<String, &mut ParsedFile> = files
        .iter_mut()
        .map(|file| (file.key.clone(), file))
        .collect();
    for (claimer, folded) in deferred {
        let Some((carried, key_name)) = stubs.label_carrier(&folded) else {
            continue;
        };
        let file = by_key
            .get_mut(&claimer)
            .expect("the first stage deferred a walked file's vault key");
        mirror_key_property(
            &mut file.doc.properties,
            carried,
            key_name,
            &file.name,
            &file.path,
        )?;
        let identity = claim_identity(carried, &file.name);
        let prior = stubs.identity_of(&identity).map(Carrier::Stub);
        register_claim(
            &mut claims,
            identity,
            prior,
            &file.path,
            carried,
            &file.name,
        )?;
    }
    Ok(())
}

/// The body-property key resolution stage (ADR-0875): refuses when any
/// walked file's resolved key property is one of its label's body
/// properties. Walking `parsed` directly means stale sidecar keys for
/// absent labels are never visited and can never mask walked labels.
pub(super) fn refuse_body_property_keys(
    parsed: &[ParsedFile],
    keys: &BTreeMap<String, String>,
    bodies: &super::super::MarkdownBodyProperties,
) -> Result<()> {
    for file in parsed {
        let Some(key) = keys.get(&file.label) else {
            continue;
        };
        if bodies.is_body_property(&file.label, key) {
            return Err(refuse_body_property_key(
                Carrier::File(file.path.as_str()),
                &file.label,
                key,
            ));
        }
    }
    Ok(())
}
