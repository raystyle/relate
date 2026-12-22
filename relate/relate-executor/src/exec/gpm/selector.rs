//! Path selectors (`ANY`/`SHORTEST`, per-endpoint partitioning and
//! groups) and path-count resolution.

use std::borrow::Borrow;
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use super::*;
use relate_core::Error;
use relate_ir::{PathCount, PathSelector};

pub(crate) fn resolve_gpm_count(
    count: Option<&PathCount>,
    default: u32,
    params: &BTreeMap<String, Value>,
) -> Result<usize> {
    match count {
        None => Ok(default as usize),
        Some(PathCount::Literal(value)) => Ok(*value as usize),
        Some(PathCount::Parameter(name)) => match params.get(name) {
            Some(Value::Int(value)) if *value > 0 => Ok(*value as usize),
            Some(Value::Int(_)) => Err(Error::ty(
                "NegativeIntegerArgument: path selector count must be positive",
            )),
            Some(_) => Err(Error::invalid_argument_type(
                "path selector count must be an integer",
            )),
            None => Err(Error::parameter_missing(format!(
                "path selector parameter {} was not supplied",
                relate_model::identifier::parameter_reference(name)
            ))),
        },
    }
}

/// Validate `selector`'s count parameter (when present) against `params`.
pub(in crate::exec) fn validate_selector_count(
    selector: Option<&PathSelector>,
    params: &BTreeMap<String, Value>,
) -> Result<()> {
    Plan::resolve(selector, params).map(|_| ())
}

/// One partitioned state (F-1-1: the selector's member tuple grew a
/// fourth positional field; a named struct keeps the fields honest).
#[derive(Clone)]
struct Member {
    /// Position in the input walk list (the enumeration order).
    index: usize,
    /// Walk length (rel count) — the primary selector key.
    rels_len: usize,
    /// The rel-type sequence as interned indices, for the same-length
    /// same-type tie. The interner assigns indices in sorted name order,
    /// so a `Vec<u32>` compares lexicographically exactly as the rel-type
    /// name sequence would (and the old NUL-joined key did), without
    /// cloning a `String` per relationship of every enumerated walk.
    type_key: Vec<u32>,
    /// The walk's node-id sequence, for the (cost, node-id) tie-break.
    node_seq: Vec<NodeId>,
}

/// The per-partition action, resolved once before the partition loop
/// (count parameters resolve once, and `All` — handled by the early
/// return in `apply_gpm_selector` — is unrepresentable here).
enum Plan {
    /// Keep the `count` shortest members.
    ShortestPaths(usize),
    /// Keep every member of the `count` shortest distinct lengths.
    ShortestGroups(usize),
}

impl Plan {
    /// Resolve `selector` against `params` once; `None` and `PathSelector::All`
    /// need no partitioning plan and return `Ok(None)`.
    fn resolve(
        selector: Option<&PathSelector>,
        params: &BTreeMap<String, Value>,
    ) -> Result<Option<Self>> {
        let Some(selector) = selector else {
            return Ok(None);
        };
        Ok(match selector {
            PathSelector::All => None,
            // `ANY` chooses arbitrarily, and the reference's arbitrary choice is
            // its breadth-first enumeration order — so the `count` paths it keeps
            // are the `count` shortest, sharing `SHORTEST`'s tie-break. The
            // conformance suite pins exactly that: every `ANY k` expectation is
            // its `SHORTEST k` row (`ANY` == `ANY SHORTEST`, `ANY 2` == `SHORTEST
            // 2`), and a DFS enumeration's first `count` paths are the deepest,
            // which no reference result matches.
            PathSelector::Any(count) => Some(Self::ShortestPaths(resolve_gpm_count(
                count.as_ref(),
                1,
                params,
            )?)),
            PathSelector::AnyShortest => Some(Self::ShortestPaths(1)),
            PathSelector::AllShortest => Some(Self::ShortestGroups(1)),
            PathSelector::Shortest { count, group } => {
                let count = resolve_gpm_count(count.as_ref(), 1, params)?;
                Some(if *group {
                    Self::ShortestGroups(count)
                } else {
                    Self::ShortestPaths(count)
                })
            }
        })
    }
}

/// Keep the members `selector` chooses from the complete `states`.
/// The walk's states carry rel ids (`GpmState`), so the rel-type
/// tie-break reads each walked rel's type through `rel_type` — the
/// caller's type read (the walk's graph view), consulted only once a
/// partitioning selector runs.
pub(crate) fn apply_gpm_selector(
    states: Vec<GpmState>,
    selector: Option<&PathSelector>,
    params: &BTreeMap<String, Value>,
    rel_type: impl Fn(RelId) -> Arc<str>,
) -> Result<Vec<GpmState>> {
    // `None` and `All` keep every state — no partition map at all (F-1-2: it
    // used to build the whole map, clone every state's node sequence, and then
    // return the input unchanged).
    let Some(plan) = Plan::resolve(selector, params)? else {
        return Ok(states);
    };
    // Each walk's rel-type sequence, read once per walked rel; then the
    // names are interned once per select call: a BTreeSet yields them
    // sorted, so the index order matches the name order and the per-walk
    // key is a cheap-to-copy Vec<u32> instead of cloned Strings.
    let types: Vec<Vec<Arc<str>>> = states
        .iter()
        .map(|state| state.rels.iter().map(|&rid| rel_type(rid)).collect())
        .collect();
    let names: BTreeSet<&str> = types.iter().flatten().map(|name| name.as_ref()).collect();
    let interner: HashMap<&str, u32> = names
        .iter()
        .enumerate()
        .map(|(index, name)| (*name, index as u32))
        .collect();
    let mut partitions = BTreeMap::<(Option<NodeId>, Option<NodeId>), Vec<Member>>::new();
    for (index, (state, types)) in states.iter().zip(&types).enumerate() {
        // The honest shape: an empty slice entry (an invisible endpoint)
        // is `None`, not a fabricated id 0 — the `GpmState` doc's
        // visible-entries-only contract, keyed as it is stated.
        let key = (state.nodes.first().copied(), state.nodes.last().copied());
        partitions.entry(key).or_default().push(Member {
            index,
            rels_len: state.rels.len(),
            type_key: types.iter().map(|name| interner[name.as_ref()]).collect(),
            node_seq: state.nodes.clone(),
        });
    }
    let mut keep = vec![false; states.len()];
    // Every plan only marks members into the shared flat `keep` vector, so
    // cross-partition iteration order cannot affect the result — plain
    // `values()` (BTreeMap key order) is fine.
    for members in partitions.values() {
        match plan {
            Plan::ShortestPaths(count) => select_shortest_paths(members, count, &mut keep),
            Plan::ShortestGroups(count) => {
                select_shortest_length_groups(members, count, &mut keep);
            }
        }
    }
    let mut selected: Vec<GpmState> = states
        .into_iter()
        .zip(keep)
        .filter_map(|(state, keep)| keep.then_some(state))
        .collect();
    // The reference emits a selector's kept paths grouped by start node and,
    // within one start, in ascending cost — the order its breadth-first
    // search pops them. A stable sort keeps the enumeration order for
    // equal-length ties (the reference's discovery order); an empty node
    // slice (an invisible endpoint) sorts first, as the partition key does.
    selected.sort_by_key(|state| (state.nodes.first().copied(), state.rels.len()));
    Ok(selected)
}

/// The materializing head of a selector's tail: complete each walked state
/// through the one per-candidate pipeline, then let the selector choose
/// across them. A selector's choice is cross-candidate, so the walk cannot
/// halt mid-enumeration and no rider may ride it — the chosen rows are
/// pushed through the one sink by the caller, which is where a probe
/// answers from them and a cap charges (LABS-1301).
pub(super) fn complete_and_select_candidates(
    gctx: &GpmCtx<'_>,
    path: &PathPattern,
    states: Vec<GpmState>,
) -> Result<Vec<GpmState>> {
    let mut candidates = Vec::new();
    for mut state in states {
        // the one per-candidate completion pipeline (see complete_state) —
        // the same spelling the rider's offer runs, so the candidates the
        // selector chooses among are the rows the rider would emit
        if !complete_state(gctx, path, &mut state)? {
            continue;
        }
        candidates.push(state);
    }
    apply_gpm_selector(candidates, path.selector.as_ref(), gctx.params, |rid| {
        expect_enumerated_candidate(gctx.graph.rel_type_shared(rid), rid)
    })
}

/// The selector's one tie-break (ADR-0203) between two equal-length walks:
/// the rel-type sequence, then the node-id sequence, lexicographically (a
/// prefix sorts first). The type items are interned indices here and type
/// names in the length-class route's retained candidates
/// ([`super::shortest_route`]) — each side may hold its own borrowed form
/// of the key `K` — and both order through this one function, so the two
/// cannot drift.
pub(super) fn tie_break<K, A, B>(
    mut types: impl Iterator<Item = A>,
    nodes: &[NodeId],
    mut other_types: impl Iterator<Item = B>,
    other_nodes: &[NodeId],
) -> Ordering
where
    K: Ord + ?Sized,
    A: Borrow<K>,
    B: Borrow<K>,
{
    let by_types = loop {
        match (types.next(), other_types.next()) {
            (None, None) => break Ordering::Equal,
            (None, Some(_)) => break Ordering::Less,
            (Some(_), None) => break Ordering::Greater,
            (Some(mine), Some(held)) => {
                let order = mine.borrow().cmp(held.borrow());
                if order.is_ne() {
                    break order;
                }
            }
        }
    };
    by_types.then_with(|| nodes.cmp(other_nodes))
}

/// The shared ordering for both selectors: by rel count, then the rel-type
/// tiebreak, then the walk's node-id sequence, then the stable position.
/// The node-sequence key reproduces the reference's equal-length tie order
/// (ADR-0203): Neo4j's stateful shortest path pops its priority queue by
/// cost and then by node id, so among equal-length, equal-type walks it is
/// the lexicographically smallest node-id sequence that is selected — e.g.
/// a `SHORTEST 1 WALK` closed walk returns `[1, 2, 1]`, not the
/// walk the (newest-first) expansion enumerated first. Expansion order
/// still decides fully tied members (parallel relationships share the node
/// sequence).
fn sorted_members(members: &[Member]) -> Vec<&Member> {
    let mut sorted: Vec<&Member> = members.iter().collect();
    sorted.sort_by(|left, right| {
        left.rels_len
            .cmp(&right.rels_len)
            .then_with(|| {
                tie_break::<u32, _, _>(
                    left.type_key.iter(),
                    &left.node_seq,
                    right.type_key.iter(),
                    &right.node_seq,
                )
            })
            .then_with(|| left.index.cmp(&right.index))
    });
    sorted
}

/// Keep the `count` shortest members.
fn select_shortest_paths(members: &[Member], count: usize, keep: &mut [bool]) {
    for member in sorted_members(members).into_iter().take(count) {
        keep[member.index] = true;
    }
}

/// Keep every member of the `count` shortest distinct lengths.
fn select_shortest_length_groups(members: &[Member], count: usize, keep: &mut [bool]) {
    // sorted_members orders by rels_len, so the `count` shortest distinct
    // lengths are exactly the first `count` equal-length chunks; a zero
    // count or an empty input marks nothing.
    let sorted = sorted_members(members);
    for chunk in sorted
        .chunk_by(|left, right| left.rels_len == right.rels_len)
        .take(count)
    {
        for member in chunk {
            keep[member.index] = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(index: usize, len: usize, type_index: u32, nodes: &[NodeId]) -> Member {
        Member {
            index,
            rels_len: len,
            type_key: vec![type_index; len],
            node_seq: nodes.to_vec(),
        }
    }

    /// (@neo4j-verified): equal-length, equal-type closed walks
    /// `[1,2,1]` / `[1,3,1]` / `[1,4,1]` — the reference selects the
    /// lexicographically smallest node-id sequence regardless of the
    /// (newest-first) enumeration order (ADR-0203, LABS-255/LABS-258).
    #[test]
    fn equal_length_ties_follow_the_node_id_sequence() {
        let members = vec![
            member(0, 2, 0, &[0, 3, 0]), // [1,4,1], enumerated first
            member(1, 2, 0, &[0, 2, 0]), // [1,3,1]
            member(2, 2, 0, &[0, 1, 0]), // [1,2,1]
        ];
        let mut keep = vec![false; 3];
        select_shortest_paths(&members, 1, &mut keep);
        assert_eq!(keep, vec![false, false, true]);

        // Length still leads: a longer path never wins the tie-break, and
        // fully tied members (parallel relationships: same nodes) keep
        // enumeration order, which is the newest-first expansion order.
        let members = vec![
            member(0, 2, 0, &[0, 1, 0]),
            member(1, 3, 0, &[0, 0, 0, 0]),
            member(2, 2, 0, &[0, 1, 0]),
        ];
        let mut keep = vec![false; 3];
        select_shortest_paths(&members, 1, &mut keep);
        assert_eq!(keep, vec![true, false, false]);
    }
}
