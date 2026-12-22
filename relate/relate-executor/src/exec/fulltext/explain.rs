//! Single-document score explanation: the per-(clause, field, term) parts of
//! the BM25 score the k-way merge ([`super::merge`]) gives one document
//! (ADR-0949).
//!
//! The probe reuses the ranking's own compiler, BM25 kernel, [`DocFold`]
//! and boolean evaluation, so the total is the merge's score to the bit. It
//! seeks the one document in each posting list instead of streaming them,
//! and touches no state the ranking loop reads.

use std::sync::Arc;

use relate_core::Result;

use super::bool_tree::{compile, LeafScores};
use super::merge::DocFold;
use super::query::QueryClause;
use super::scoring::{bm25_score, Source};
use crate::overlay::ExecGraph;

/// One matched (clause, field, term) of one document: the per-hit match
/// detail read at the document's ordinal in a posting list. The explanation
/// procedure is its first consumer; a snippet or highlight feature reads the
/// same record plus the positions at the same ordinal.
pub(crate) struct TermMatch {
    pub(crate) clause: usize,
    pub(crate) field: Arc<str>,
    pub(crate) term: Arc<str>,
    pub(crate) tf: usize,
    pub(crate) df: usize,
    pub(crate) boost: f64,
    pub(crate) field_score: f64,
    /// The unboosted field addend times the clause boost: this match's share
    /// of the total. Shares add up to the score only up to rounding, because
    /// the fold applies a boost after summing a clause's fields.
    pub(crate) contribution: f64,
}

/// A document's score and the parts it was folded from.
pub(crate) struct Explanation {
    /// The authoritative total: the fold's own evaluation, never a re-sum of
    /// `matches`.
    pub(crate) score: f64,
    pub(crate) matches: Vec<TermMatch>,
}

/// The analyzed term of a clause the explanation supports: an optional exact
/// term leaf, qualified or not.
fn exact_term(clause: &QueryClause) -> Option<&str> {
    clause.exact_term().map(|(term, _)| term)
}

/// Exact OR leaves have one weighted cursor per matching field. Probe just
/// the requested document, in compiler order, and let the ranking fold
/// apply each boost *after* its field sum, preserving score bits. `None`
/// when the document is outside the index population or no term matches.
pub(crate) fn explain_node(
    memo: &super::CorpusMemo,
    graph: &ExecGraph<'_>,
    scan: &super::FulltextScan,
    query: &str,
    id: i64,
) -> Result<Option<Explanation>> {
    let group = super::parse(query, scan.analyzers.query)?;
    // One term per clause, in clause order: leaves are numbered the same way.
    let Some(terms) = group
        .clauses
        .iter()
        .map(exact_term)
        .collect::<Option<Vec<&str>>>()
    else {
        return Err(relate_core::Error::argument_error(
            "db.index.fulltext.explainNode supports only exact terms joined by OR",
        ));
    };
    if terms.is_empty() {
        return Ok(None);
    }
    let corpus = memo.corpus(graph, &scan.detail, scan.analyzers.index)?;
    // Node populations are sorted and deduplicated by node_population_ids.
    let Ok(doc) = corpus.docs.binary_search(&id) else {
        return Ok(None);
    };
    let doc = u32::try_from(doc).expect("a corpus holds at most u32::MAX documents");
    let compiled = compile(
        graph,
        &corpus,
        None,
        &group,
        std::mem::size_of::<TermMatch>() as u64,
    )?;
    let mut scores = LeafScores::new(compiled.leaf_boosts.len());
    let mut fold = DocFold::new(&compiled.leaf_boosts, &mut scores);
    let mut matches = Vec::new();
    for cursor in compiled.cursors {
        let Source::Weighted {
            weight,
            idf,
            stat,
            avgdl,
            ..
        } = cursor.stream
        else {
            unreachable!("an exact-term leaf compiles to a weighted source only");
        };
        let term = terms[cursor.leaf];
        let postings = &stat.postings[term];
        let mut at = 0;
        if postings.seek(&mut at, doc) != Some(doc) {
            continue;
        }
        let tf = postings.positions_at(at).len();
        let field_score = bm25_score(weight, idf, tf as f64, stat.doc_len(doc), avgdl);
        fold.add(cursor.leaf, cursor.field, field_score);
        let boost = compiled.leaf_boosts[cursor.leaf];
        matches.push(TermMatch {
            clause: cursor.leaf + 1,
            field: Arc::clone(&corpus.fields[cursor.field].property),
            term: term.into(),
            tf,
            df: postings.df(),
            boost,
            field_score,
            contribution: field_score * boost,
        });
    }
    fold.finish();
    Ok(compiled
        .eval
        .eval(&scores)
        .map(|score| Explanation { score, matches }))
}
