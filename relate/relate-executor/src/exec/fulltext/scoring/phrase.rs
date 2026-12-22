//! Exact-phrase scheduling, shortest-df-first posting intersection, and
//! monotonic zero-alloc position verification (ADR-0805).

use super::super::analyzer::POSITION_INCREMENT_GAP;
use super::super::query::Phrase;
use super::{bm25_idf, bm25_score};
use crate::fulltext_corpus::{FieldStats, TermPostings};

/// One phrase term's posting list paired with its query-relative position
/// offset from the phrase's first term.
#[derive(Clone, Copy)]
struct PhrasePostings<'a> {
    postings: &'a TermPostings,
    offset: u32,
}

/// An exact phrase whose terms all exist in one field: `phrase_idf` summed
/// in query term order (bit-identical to the forward walk), beside the
/// shortest-df `lead` posting list and the remaining `followers` sorted by
/// df ascending so intersection skips non-matching documents in
/// `O(df_min log df_max)`.
pub(super) struct ScheduledPhrase<'a> {
    phrase_idf: f64,
    /// The phrase's widest term offset: only a phrase wider than the list
    /// gap can span two list elements.
    last_offset: u32,
    lead: PhrasePostings<'a>,
    followers: Vec<PhrasePostings<'a>>,
    stat: &'a FieldStats,
}

impl<'a> ScheduledPhrase<'a> {
    /// Resolve `phrase` against `stat`, returning `None` if any term is
    /// absent from the field.
    pub(super) fn schedule(phrase: &Phrase, stat: &'a FieldStats) -> Option<Self> {
        let n = stat.n();
        let mut phrase_idf = 0.0;
        let mut terms: Vec<PhrasePostings<'a>> = Vec::with_capacity(phrase.len());
        for pt in phrase.iter() {
            let postings = stat.postings.get(&pt.term)?;
            phrase_idf += bm25_idf(n, postings.df() as f64);
            terms.push(PhrasePostings {
                postings,
                offset: pt.offset,
            });
        }
        terms.sort_by_key(|term| term.postings.df());
        let mut iter = terms.into_iter();
        let lead = iter.next().expect("Phrase is non-empty by construction");
        Some(Self {
            phrase_idf,
            last_offset: phrase.rest.last().unwrap_or(&phrase.first).offset,
            lead,
            followers: iter.collect(),
            stat,
        })
    }

    /// The phrase's matching documents as a lazy ascending stream of
    /// `(document, BM25 score)`: the posting lists intersect shortest-first
    /// through monotonic seek cursors, `positions` are read only for
    /// documents carrying every phrase term, and one score is produced per
    /// matching document — nothing is materialized.
    pub(super) fn matches(&self) -> PhraseMatches<'a> {
        PhraseMatches {
            phrase_idf: self.phrase_idf,
            last_offset: self.last_offset,
            lead: self.lead,
            followers: self
                .followers
                .iter()
                .copied()
                .map(PhraseFollower::new)
                .collect(),
            lead_idx: 0,
            stat: self.stat,
            avgdl: self.stat.avgdl(),
        }
    }
}

/// The lazy intersection behind [`ScheduledPhrase::matches`].
pub(in crate::exec::fulltext) struct PhraseMatches<'a> {
    phrase_idf: f64,
    last_offset: u32,
    lead: PhrasePostings<'a>,
    followers: Vec<PhraseFollower<'a>>,
    lead_idx: usize,
    stat: &'a FieldStats,
    avgdl: f64,
}

impl PhraseMatches<'_> {
    /// Nothing further can match: park the lead past its list.
    fn exhaust(&mut self) -> Option<(u32, f64)> {
        self.lead_idx = self.lead.postings.df();
        None
    }
}

impl Iterator for PhraseMatches<'_> {
    type Item = (u32, f64);

    fn next(&mut self) -> Option<(u32, f64)> {
        'docs: while let Some(posting) = self.lead.postings.postings().get(self.lead_idx) {
            let doc = posting.doc;
            for follower in &mut self.followers {
                let Some(found_doc) = follower.seek_doc(doc) else {
                    return self.exhaust();
                };
                if found_doc != doc {
                    if self
                        .lead
                        .postings
                        .seek(&mut self.lead_idx, found_doc)
                        .is_none()
                    {
                        return self.exhaust();
                    }
                    continue 'docs;
                }
            }
            let (last_offset, stat) = (self.last_offset, self.stat);
            let freq =
                count_phrase_occurrences(self.lead, self.lead_idx, &mut self.followers, |start| {
                    last_offset <= POSITION_INCREMENT_GAP
                        || !stat.crosses_element_boundary(doc, start, start + last_offset)
                });
            self.lead_idx += 1;
            if freq > 0 {
                let score = bm25_score(
                    1.0,
                    self.phrase_idf,
                    f64::from(freq),
                    self.stat.doc_len(doc),
                    self.avgdl,
                );
                return Some((doc, score));
            }
        }
        None
    }
}

/// Outcome of seeking one follower's position cursor to a target position.
enum Seek {
    /// The follower carries `target` exactly.
    Exact,
    /// The follower skipped past `target` (a larger position remains).
    Past,
    /// The follower's position slice is exhausted — no later anchor can match.
    Exhausted,
}

/// Per-follower monotonic seek state across one phrase's candidate documents
/// and their position slices.
struct PhraseFollower<'a> {
    term: PhrasePostings<'a>,
    doc_cursor: usize,
    pos_cursor: usize,
}

impl<'a> PhraseFollower<'a> {
    fn new(term: PhrasePostings<'a>) -> Self {
        Self {
            term,
            doc_cursor: 0,
            pos_cursor: 0,
        }
    }

    /// Advance `doc_cursor` monotonically to the first posting with
    /// `posting.doc >= doc`, resetting `pos_cursor` so both cursors transition
    /// together, and returning its document id or `None` when exhausted.
    fn seek_doc(&mut self, doc: u32) -> Option<u32> {
        self.pos_cursor = 0;
        self.term.postings.seek(&mut self.doc_cursor, doc)
    }

    /// Advance `pos_cursor` monotonically to the first position `>= target`
    /// in the document currently addressed by `doc_cursor`. Callers must
    /// supply strictly increasing `target` values for one document, so each
    /// position slice is scanned at most once.
    fn seek_at(&mut self, target: u32) -> Seek {
        let positions = self.term.postings.positions_at(self.doc_cursor);
        let mut cur = self.pos_cursor;
        while cur < positions.len() && positions[cur] < target {
            cur += 1;
        }
        self.pos_cursor = cur;
        match positions.get(cur) {
            None => Seek::Exhausted,
            Some(&pos) if pos == target => Seek::Exact,
            Some(_) => Seek::Past,
        }
    }
}

/// Count exact adjacent occurrences of `(lead, followers)` in the candidate
/// document currently addressed by `lead_idx` and each follower's `doc_cursor`
/// (whose `pos_cursor` was reset by [`PhraseFollower::seek_doc`]).
///
/// Advances each follower's `pos_cursor` monotonically across its strictly
/// ascending position slice in `O(Σ tf_i)` with zero inner-loop allocation.
fn count_phrase_occurrences(
    lead: PhrasePostings<'_>,
    lead_idx: usize,
    followers: &mut [PhraseFollower<'_>],
    within_element: impl Fn(u32) -> bool,
) -> u32 {
    let mut freq = 0u32;
    'anchor: for &anchor_pos in lead.postings.positions_at(lead_idx) {
        let Some(base) = anchor_pos.checked_sub(lead.offset) else {
            continue;
        };
        for follower in followers.iter_mut() {
            let Some(target) = base.checked_add(follower.term.offset) else {
                return freq;
            };
            match follower.seek_at(target) {
                Seek::Exact => {}
                Seek::Past => continue 'anchor,
                Seek::Exhausted => return freq,
            }
        }
        if within_element(base) {
            freq += 1;
        }
    }
    freq
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::super::super::query::Phrase;
    use super::super::{bm25_idf, bm25_score};
    use super::ScheduledPhrase;
    use crate::fulltext_corpus::{FieldStats, TermPostings};

    #[test]
    fn phrase_matching_counts_exact_adjacent_and_gap_occurrences() {
        // Doc 0: "a a a" -> positions a:[0,1,2]
        // Doc 1: "a b a b a" -> positions a:[0,2,4], b:[1,3]
        // Doc 2: "b a" -> positions b:[0], a:[1]
        // Doc 3: "a _ _ b" (stop-word gap of 2) -> positions a:[0], b:[3]
        let mut a = TermPostings::default();
        a.push_doc(0, [0, 1, 2]);
        a.push_doc(1, [0, 2, 4]);
        a.push_doc(2, [1]);
        a.push_doc(3, [0]);
        let mut b = TermPostings::default();
        b.push_doc(1, [1, 3]);
        b.push_doc(2, [0]);
        b.push_doc(3, [3]);

        let stat = FieldStats {
            docs: 4,
            total_len: 12,
            postings: HashMap::from([("a".to_string(), a), ("b".to_string(), b)]),
            lengths: vec![3, 5, 2, 2],
            element_starts: Vec::new(),
        };

        let run = |terms: &[(&str, u32)]| -> Option<Vec<(u32, f64)>> {
            let phrase = Phrase::from_test_terms(terms);
            ScheduledPhrase::schedule(&phrase, &stat).map(|scheduled| scheduled.matches().collect())
        };

        // `"a a"` matches doc 0 twice (0..2, 1..3) and no other doc.
        let aa = run(&[("a", 0), ("a", 1)]).unwrap();
        let expected_aa = bm25_score(1.0, 2.0 * bm25_idf(4.0, 4.0), 2.0, 3.0, 3.0);
        assert_eq!(aa, [(0, expected_aa)]);

        // `"a b a"` matches doc 1 twice (0..3, 2..5), not doc 2 (wrong order) or doc 3 (gap).
        let aba = run(&[("a", 0), ("b", 1), ("a", 2)]).unwrap();
        let phrase_idf = bm25_idf(4.0, 4.0) + bm25_idf(4.0, 3.0) + bm25_idf(4.0, 4.0);
        let expected_aba = bm25_score(1.0, phrase_idf, 2.0, 5.0, 3.0);
        assert_eq!(aba, [(1, expected_aba)]);

        // `"a _ _ b"` (offset 3) matches doc 1 (`a@0`, `b@3`) and doc 3 (`a@0`, `b@3`).
        let gap = run(&[("a", 0), ("b", 3)]).unwrap();
        assert_eq!(gap.iter().map(|m| m.0).collect::<Vec<_>>(), [1, 3]);
        // `"a _ _ _ b"` (offset 4) matches no doc.
        assert!(run(&[("a", 0), ("b", 4)]).unwrap().is_empty());

        // Absent term: the phrase does not even schedule.
        assert!(run(&[("a", 0), ("missing", 1)]).is_none());
    }
}
