//! Delta ranking (ADR-0973): hits served from a stale cached corpus plus the
//! slot's edit journal ([ADR-0954](../../../../../docs/adr/0954-fulltext-corpus-edit-journal.md)).
//!
//! After a few committed property edits the cached corpus differs from a
//! fresh build in exactly the journaled documents. [`CorpusDelta`] holds
//! those documents' statistics as a rebuild would post them (the builder's own
//! tokenization, [`super::corpus_build::tokenize_documents`]) and the
//! corrected per-field counts. The scan's exact-term sources read the stale
//! posting lists through that overlay ([`super::scoring::CorrectedList`]):
//! an edited document's stale entry is skipped, its fresh entry merged in, and
//! idf, average length and document length come from the corrected figures,
//! so every score is the one a fresh corpus gives, bit for bit, through the
//! ranking's one scoring path.
//!
//! Only trees of exact terms qualify; every other leaf (fuzzy, wildcard,
//! phrase) reads vocabulary or positions the overlay does not correct and
//! takes the rebuild.

use std::sync::Arc;

use relate_core::Error;

use super::corpus_build::tokenize_documents;
use super::query::Group;
use super::Analyzer;
use crate::fulltext_corpus::{Corpus, FieldStats, FulltextCorpusKey, TermPostings};
use crate::graph::StaleCorpus;
use crate::overlay::ExecGraph;
use crate::redo::IndexDetailSpec;

/// The most text one edited document's indexed properties may carry for the
/// overlay to retokenize it, in bytes (ADR-0973). A larger document makes the
/// query take the rebuild, whose cost it would otherwise approach on every
/// query until the next refresh.
pub(super) const DELTA_DOC_TEXT_BYTES: usize = 256 * 1024;

/// One field's corrected view: the edited documents beside their fresh
/// statistics, and the field's document count and total length with the
/// stale and fresh contributions of those documents swapped.
pub(super) struct FieldDelta {
    /// The edited documents (indices into the stale corpus), ascending; slot
    /// `i` of `edited` is `docs[i]`.
    docs: Vec<u32>,
    /// The documents a rebuild would count in the field.
    docs_count: usize,
    /// The field's total token count a rebuild would hold.
    total_len: usize,
    /// The edited documents' fresh statistics, built by the corpus builder.
    edited: FieldStats,
}

/// One edited document's fresh entry in a term's list.
#[derive(Clone, Copy)]
pub(super) struct AddedPosting {
    pub(super) doc: u32,
    pub(super) tf: u32,
    /// The document's fresh field length.
    pub(super) len: u32,
}

/// A term's corrected list in one field: the document frequency a rebuild
/// would hold and the edited documents' fresh entries, ascending.
pub(super) struct TermDelta {
    pub(super) df: usize,
    pub(super) added: Vec<AddedPosting>,
}

impl FieldDelta {
    /// The edited documents whose stale entries a corrected list skips.
    pub(super) fn docs(&self) -> &[u32] {
        &self.docs
    }

    /// The field's document count `N` as a rebuild would hold it.
    pub(super) fn n(&self) -> f64 {
        self.docs_count as f64
    }

    /// The field's average length as a rebuild would compute it.
    pub(super) fn avgdl(&self) -> f64 {
        self.total_len as f64 / self.n()
    }

    /// `term`'s corrected list over the `stale` one (`None` when the stale
    /// field has no such term).
    pub(super) fn term(&self, stale: Option<&TermPostings>, term: &str) -> TermDelta {
        let stale_df = stale.map_or(0, TermPostings::df);
        let removed = stale.map_or(0, |list| {
            self.docs
                .iter()
                .filter(|&&doc| {
                    list.postings()
                        .binary_search_by_key(&doc, |p| p.doc)
                        .is_ok()
                })
                .count()
        });
        let added: Vec<AddedPosting> = self
            .edited
            .postings
            .get(term)
            .into_iter()
            .flat_map(TermPostings::doc_tf_iter)
            .map(|(slot, tf)| AddedPosting {
                doc: self.docs[slot as usize],
                tf,
                len: self.edited.lengths[slot as usize],
            })
            .collect();
        TermDelta {
            df: stale_df - removed + added.len(),
            added,
        }
    }
}

/// The overlay over a stale corpus: one [`FieldDelta`] per corpus field.
pub(super) struct CorpusDelta {
    fields: Vec<FieldDelta>,
}

impl CorpusDelta {
    /// The overlay for `corpus` and the journaled `edited` nodes, `None` when
    /// the query must take the rebuild instead: an edited node is not in the
    /// corpus, a document is over the text cap, or the overlay is refused by
    /// the expression budget (ADR-0463).
    fn build(
        graph: &ExecGraph<'_>,
        detail: &IndexDetailSpec,
        index: Analyzer,
        corpus: &Corpus,
        edited: &[i64],
    ) -> relate_core::Result<Option<Self>> {
        let mut ids = edited.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let Some(docs) = ids
            .iter()
            .map(|&id| corpus.doc_index(id))
            .collect::<Option<Vec<u32>>>()
        else {
            return Ok(None);
        };
        if !text_fits(graph, detail, &ids)? {
            return Ok(None);
        }
        let fresh = tokenize_documents(graph, detail, index, &ids)?;
        let bytes: usize = fresh.iter().map(FieldStats::heap_bytes).sum();
        match graph.charge_expression(bytes as u64) {
            Ok(()) => {}
            Err(Error::Capacity { .. }) => return Ok(None),
            Err(other) => return Err(other),
        }
        relate_core::invariant_eq!(
            fresh.len(),
            corpus.fields.len(),
            "the tokenizer posts one statistics table per indexed field"
        );
        let fields = corpus
            .fields
            .iter()
            .zip(fresh)
            .map(|(field, edited)| {
                let stale = &field.stats;
                let stale_docs = docs.iter().filter(|&&doc| stale.lengths[doc as usize] > 0);
                let (old_docs, old_len) = stale_docs.fold((0, 0), |(n, len), &doc| {
                    (n + 1, len + stale.lengths[doc as usize] as usize)
                });
                FieldDelta {
                    docs: docs.clone(),
                    docs_count: stale.docs - old_docs + edited.docs,
                    total_len: stale.total_len - old_len + edited.total_len,
                    edited,
                }
            })
            .collect();
        Ok(Some(Self { fields }))
    }

    pub(super) fn field(&self, field: usize) -> &FieldDelta {
        &self.fields[field]
    }
}

/// A hit served from a stale corpus: the corpus beside its overlay.
pub(super) struct DeltaServe {
    pub(super) corpus: Arc<Corpus>,
    pub(super) delta: CorpusDelta,
}

/// Plan a delta serve for `group`, `None` when the query takes the rebuild:
/// a tree that is not all exact terms, a view that does not read exact
/// committed base state, a slot with no usable stale corpus and journal (cold,
/// clean, overflowed, past its refresh allowance), or an overlay the build
/// declines. The exact-base gate brackets the journal read: a write window that
/// opened meanwhile may not be in it. A proven miss (an absent term) is the
/// overlay with no source, answered empty.
pub(super) fn plan(
    graph: &ExecGraph<'_>,
    detail: &IndexDetailSpec,
    index: Analyzer,
    group: &Group,
) -> relate_core::Result<Option<DeltaServe>> {
    if !group.all_exact_terms() || !graph.sees_exact_base_stats() {
        return Ok(None);
    }
    let key = FulltextCorpusKey::from_detail(detail, index);
    let Some(StaleCorpus { corpus, edited }) = graph
        .base()
        .fulltext_delta_corpus(&key, graph.snapshot_ts())
    else {
        return Ok(None);
    };
    if !graph.sees_exact_base_stats() {
        return Ok(None);
    }
    Ok(CorpusDelta::build(graph, detail, index, &corpus, &edited)?
        .map(|delta| DeltaServe { corpus, delta }))
}

/// Whether every edited document's indexed text is within
/// [`DELTA_DOC_TEXT_BYTES`]: one batched read per indexed property, summed
/// per document through the tokenizer's own value-shape policy.
fn text_fits(
    graph: &ExecGraph<'_>,
    detail: &IndexDetailSpec,
    ids: &[i64],
) -> relate_core::Result<bool> {
    let mut bytes = vec![0usize; ids.len()];
    let mut values = vec![None; ids.len()];
    for property in &detail.properties {
        graph.cancel_tick()?;
        let named = relate_names::unresolved(relate_names::SmallName::from_name(property));
        graph.node_prop_batch(ids, &named, &mut values);
        for (total, value) in bytes.iter_mut().zip(values.iter_mut()) {
            *total += value.take().as_ref().map_or(0, Analyzer::value_text_bytes);
        }
    }
    Ok(bytes.iter().all(|&total| total <= DELTA_DOC_TEXT_BYTES))
}
