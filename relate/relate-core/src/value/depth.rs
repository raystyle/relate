//! ADR-0462 value-nesting depth: the fixed cap, the one iterative depth
//! walk and its two front ends, the typed guard, and the checked
//! constructors. Extracted from `value/mod.rs` for the file-size rule (the
//! `ordering.rs`/`json.rs` precedent); the methods stay inherent, so no
//! caller changes. The container vocabulary also serves the one
//! kind-presence fold ([`crosses_uuid`]): a value-walk over the same
//! children the depth walk enumerates, answering a kind question instead
//! of a depth one.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;
use std::sync::Arc;

use super::{Node, PropertyMap, Relationship, Value};

/// The deepest container nesting a [`Value`] may have (ADR-0462,
/// LABS-606).
///
/// Equal to the parser's static nesting limit (ADR-0257) so every
/// parse-legal literal is accepted, and low enough that the derived
/// recursive `Drop`, clone, and render walks over an at-cap value stay well
/// inside every surface's stack. Every dynamic container construction in
/// the evaluator goes through [`Value::checked_list`]/
/// [`Value::checked_map`]; a `reduce` accumulator can therefore grow one
/// level per iteration without ever exceeding this bound — the level-501
/// construction fails with a typed `ValueDepthExceeded` error instead of
/// building a value that later overflows a recursive walker.
///
/// Fixed constant, no knob (this is [`MAX_VALUE_DEPTH`] itself; the depth
/// walk's step bound, [`MAX_DEPTH_WALK_STEPS`], is likewise a fixed constant in
/// production, see [`DepthWalk`]): the same house rule as ADR-0257's 4 MiB/500 and
/// ADR-0395's fixed budget (1 000 000 passes since ADR-0670). Lifting it would require a
/// payload-newtype `Drop` for `Value` (never `impl Drop for Value`, which
/// makes the move-out matches E0509), so a recursive drop cannot overflow.
pub const MAX_VALUE_DEPTH: u32 = 500;

/// What the infallible renderers emit for a container nested past
/// [`MAX_VALUE_DEPTH`] instead of recursing (ADR-0462). Unreachable behind
/// the checked constructors: it is the depth safety valve for a caller that
/// bypassed them, never a documented rendering.
pub(crate) const DEPTH_LIMIT_MARKER: &str = "<depth limit exceeded>";

/// The one `ValueDepthExceeded` detail payload (ADR-0462), beside
/// [`MAX_VALUE_DEPTH`]. `what` names the value shape the walker rejected
/// (`"value"`, `"tagged value"`, `"coll.flatten() input"`). Every raiser —
/// [`Value::check_depth`], the tagged decoder and encoder, the collection
/// helpers — spells the message through here so the detail and the limit
/// cannot drift.
pub fn value_depth_exceeded(what: &str) -> String {
    format!(
        "ValueDepthExceeded: {what} nesting exceeds {MAX_VALUE_DEPTH} levels; \
         container nesting compounds per level (security limit)."
    )
}

/// The next container level below `depth`, or `None` once that level would
/// exceed [`MAX_VALUE_DEPTH`]. The canonical ADR-0462 guard for walkers that
/// saturate or throw at the cap (renderers, JSON decoders/encoders, the
/// model bridge, the logical-bytes walk); re-exported so the HTTP Query API
/// encoder spells it the same way. `depth` is the number of containers
/// enclosing the value, so a root is 0.
pub fn next_depth(depth: u32) -> Option<u32> {
    let next = child_level(depth);
    (next <= MAX_VALUE_DEPTH).then_some(next)
}

/// The most worklist steps one depth walk may take before it conservatively
/// refuses (ADR-0462, PR #547 round-5). The walk memoizes container payloads
/// by identity, so a DAG of N distinct payloads costs O(N) steps; this is the
/// belt-and-braces refusal for a sharing pattern the memo cannot collapse —
/// the walk gives up as over-cap instead of hanging. Symmetric with the fixed
/// pass budgets elsewhere (ADR-0395).
const MAX_DEPTH_WALK_STEPS: u64 = 10_000_000;

/// Identity of one container payload during a depth walk: its `Arc`
/// allocation address. Distinct live allocations never share an address, and
/// the walk's root keeps every visited payload alive for the walk's duration,
/// so a key can never alias a freed allocation. The variant kind is
/// redundant: the address already identifies the container, and the memo
/// stores a depth derived from that payload's own contents.
pub(super) type PayloadKey = usize;

/// The one derivation of a payload's identity from its `Arc` (ADR-0462's
/// depth memo and ADR-0691's expansion memo both key through it).
pub(super) fn payload_key<T: ?Sized>(payload: &Arc<T>) -> PayloadKey {
    Arc::as_ptr(payload) as *const () as usize
}

/// The payload's identity when another reference can meet it again
/// (`Arc::strong_count > 1`); `None` when the caller holds the sole reference,
/// so memoizing it would only retain an entry that can never hit.
pub fn shared_payload_key<T: ?Sized>(payload: &Arc<T>) -> Option<PayloadKey> {
    (Arc::strong_count(payload) > 1).then(|| payload_key(payload))
}

/// One container's lazily enumerated children. Every variant is O(1) to
/// build, so a memo hit drops it without touching the children — the walk
/// stays O(distinct payloads), never O(expanded edges).
enum Children<'a> {
    Values(std::slice::Iter<'a, Value>),
    MapValues(super::map::Values<'a>),
    PropValues(PropValues<'a>),
    Path {
        nodes: std::slice::Iter<'a, Node>,
        rels: std::slice::Iter<'a, Relationship>,
        current: Option<PropValues<'a>>,
    },
}

/// `PropertyMap` entry values: the depth walk only needs the value half.
type PropValues<'a> =
    std::iter::Map<std::slice::Iter<'a, (String, Value)>, fn(&'a (String, Value)) -> &'a Value>;

fn entry_value((_, value): &(String, Value)) -> &Value {
    value
}

fn prop_values(props: &PropertyMap) -> PropValues<'_> {
    props.entries().iter().map(entry_value)
}

impl<'a> Iterator for Children<'a> {
    type Item = &'a Value;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Children::Values(items) => items.next(),
            Children::MapValues(values) => values.next(),
            Children::PropValues(values) => values.next(),
            Children::Path {
                nodes,
                rels,
                current,
            } => loop {
                if let Some(values) = current.as_mut() {
                    if let Some(value) = values.next() {
                        return Some(value);
                    }
                    *current = None;
                }
                if let Some(node) = nodes.next() {
                    *current = Some(prop_values(&node.properties));
                    continue;
                }
                if let Some(rel) = rels.next() {
                    *current = Some(prop_values(&rel.properties));
                    continue;
                }
                return None;
            },
        }
    }
}

/// The one owner of the container vocabulary (ADR-0462): a container value's
/// memo identity and its children together, from one enumeration — so the
/// memo key, the child count and the child iteration cannot drift apart. The
/// scalar variants are spelled out on purpose: a future `Value` variant is a
/// non-exhaustive-match compile error at this one classification site.
fn container(value: &Value) -> Option<(PayloadKey, Children<'_>)> {
    match value {
        Value::List(xs) => Some((payload_key(xs), Children::Values(xs.iter()))),
        Value::Map(map) => Some((payload_key(map), Children::MapValues(map.values()))),
        Value::Node(node) => Some((
            payload_key(node),
            Children::PropValues(prop_values(&node.properties)),
        )),
        Value::Relationship(rel) => Some((
            payload_key(rel),
            Children::PropValues(prop_values(&rel.properties)),
        )),
        Value::Path(path) => Some((
            payload_key(path),
            Children::Path {
                nodes: path.nodes.iter(),
                rels: path.rels.iter(),
                current: None,
            },
        )),
        // A packed Vector (ADR-0706) has no child Values — its
        // coordinates are one homogeneous numeric slice — so it walks as
        // a scalar, not a container.
        Value::Null
        | Value::Bool(_)
        | Value::Int(_)
        | Value::Float(_)
        | Value::String(_)
        | Value::Temporal(_)
        | Value::Point(_)
        | Value::Uuid(_)
        | Value::Vector { .. }
        | Value::Bytes(_) => None,
    }
}

/// True when any value reachable from `value` — itself, or any leaf at
/// any container depth — is the UUID kind (ADR-0747): the one
/// uuid-crossing predicate the checkpoint marker derivation consults.
/// Derived from [`container`]'s own enumeration, so there is no second
/// vocabulary to keep in step: a container recurses through its children
/// (an entity through its properties, exactly as the depth walk does),
/// every other value answers the kind question itself.
pub fn crosses_uuid(value: &Value) -> bool {
    crosses_leaf(value, is_uuid)
}

/// True when any value reachable from `value` is a byte array (ADR-0915):
/// the bytes half of the checkpoint marker derivation, the same bounded
/// walk and the same fail-closed budget as [`crosses_uuid`].
pub fn crosses_bytes(value: &Value) -> bool {
    crosses_leaf(value, is_bytes)
}

/// The one bounded traversal both crossing predicates share: `is_kind`
/// answers the leaf question.
fn crosses_leaf(value: &Value, is_kind: fn(&Value) -> bool) -> bool {
    // One bounded traversal over `container`'s own enumeration — the same
    // memo the depth walk keeps (a shared subtree is visited once, so a
    // fan-out DAG costs distinct payloads, never expanded nodes) and the
    // same step budget, so the fold can refuse but never hang. The
    // refusal fails CLOSED: budget exhaustion answers "crossed", so the
    // checkpoint stamps the caller's kind marker (uuid, ADR-0747; bytes,
    // ADR-0915; an older binary is refused at the gate) rather than
    // silently under-declaring a value the walk did not finish scanning.
    // A scalar root answers the kind question directly — before the
    // worklist, the memo, or any heap allocation exists. The walk (and
    // its budget) is for values that actually carry children.
    if container(value).is_none() {
        return is_kind(value);
    }
    let mut visited: HashSet<PayloadKey> = HashSet::new();
    let mut stack: Vec<&Value> = vec![value];
    let mut steps = MAX_DEPTH_WALK_STEPS;
    while let Some(current) = stack.pop() {
        match container(current) {
            Some((key, children)) => {
                if visited.insert(key) {
                    stack.extend(children);
                }
            }
            None => {
                if is_kind(current) {
                    return true;
                }
            }
        }
        steps = match steps.checked_sub(1) {
            Some(next) => next,
            None => return true,
        };
    }
    false
}

/// The kind question every leaf of the uuid walk answers — the one
/// spelling of it, consulted by the scalar fast path and the walk's
/// leaf arm alike.
fn is_uuid(value: &Value) -> bool {
    matches!(value, Value::Uuid(_))
}

/// The byte-array leaf question (ADR-0915).
fn is_bytes(value: &Value) -> bool {
    matches!(value, Value::Bytes(_))
}

/// One frame of the iterative depth walk.
enum Frame<'a> {
    /// Visit a value: a scalar completes with depth 0, a container with its
    /// memoized relative depth, or — on its first visit — schedules its
    /// children and the matching [`Frame::Exit`]. The flag is whether the
    /// value may be remembered by a [`SharedDepthScope`] (false for the
    /// walk's root).
    Enter(&'a Value, bool),
    /// A container's children have each pushed exactly one result on top of
    /// `results`; fold those results (from `base`) into the container's
    /// relative depth and memoize it.
    Exit {
        key: PayloadKey,
        base: usize,
        /// A large non-root list whose depth the shared-depth scope may
        /// remember once folded.
        remember: Option<&'a Arc<Vec<Value>>>,
    },
}

/// A list this long is worth remembering across depth walks inside a
/// [`SharedDepthScope`]; shorter ones re-walk faster than they look up.
const SHARED_DEPTH_MIN_LEN: usize = 256;
/// Entries one scope keeps: the few large values a fold carries unchanged.
const SHARED_DEPTH_CAPACITY: usize = 4;

/// One remembered list: the strong clone that keeps its address meaningful,
/// and its depth.
struct Remembered {
    list: Arc<Vec<Value>>,
    depth: u32,
}

/// The thread's depth-scope state: inactive outside any [`SharedDepthScope`],
/// or active with its non-zero nesting count and remembered large lists.
#[derive(Default)]
enum ScopeState {
    #[default]
    Inactive,
    Active {
        nesting: NonZeroU32,
        remembered: Vec<Remembered>,
    },
}

impl ScopeState {
    fn enter(&mut self) {
        match self {
            Self::Inactive => {
                *self = Self::Active {
                    nesting: NonZeroU32::MIN,
                    remembered: Vec::new(),
                };
            }
            Self::Active { nesting, .. } => {
                *nesting = nesting
                    .checked_add(1)
                    .expect("depth scope nesting overflowed u32");
            }
        }
    }

    fn exit(&mut self) -> Option<Vec<Remembered>> {
        match std::mem::replace(self, Self::Inactive) {
            Self::Inactive => {
                unreachable!("a depth scope is dropped on the thread that entered it")
            }
            Self::Active {
                nesting,
                remembered,
            } => match NonZeroU32::new(nesting.get() - 1) {
                Some(next) => {
                    *self = Self::Active {
                        nesting: next,
                        remembered,
                    };
                    None
                }
                None => Some(remembered),
            },
        }
    }

    fn remembered_memo(&self) -> HashMap<PayloadKey, u32> {
        match self {
            Self::Inactive => HashMap::new(),
            Self::Active { remembered, .. } => remembered
                .iter()
                .map(|r| (payload_key(&r.list), r.depth))
                .collect(),
        }
    }

    fn remember(&mut self, list: &Arc<Vec<Value>>, depth: u32) -> Option<Remembered> {
        let Self::Active { remembered, .. } = self else {
            return None;
        };
        let evicted = (remembered.len() >= SHARED_DEPTH_CAPACITY).then(|| remembered.remove(0));
        remembered.push(Remembered {
            list: Arc::clone(list),
            depth,
        });
        evicted
    }
}

thread_local! {
    static SCOPE: RefCell<ScopeState> = const { RefCell::new(ScopeState::Inactive) };
}

/// A scope inside which the depth walk remembers the depth of large lists it
/// meets *below* the walk's root (REL8-2745): a `reduce` that carries a
/// big list unchanged in its state (`[st[0], st[1] + 1]`) builds a fresh
/// outer list each step, and the ADR-0462 depth check would otherwise
/// re-walk every element of the carried list each time. A remembered list
/// is immutable while shared, so its depth cannot go stale; the scope holds
/// at most [`SHARED_DEPTH_CAPACITY`] strong clones and drops them all when
/// the outermost scope ends. A walk's root is never remembered, so a fold's
/// own growing accumulator is never kept alive by it.
///
/// Thread-affine (the state is thread-local), so the guard is neither
/// `Send` nor `Sync`. Evaluator-internal: the accumulator fold owns one.
#[doc(hidden)]
pub struct SharedDepthScope(std::marker::PhantomData<*const ()>);

impl SharedDepthScope {
    #[doc(hidden)]
    pub fn enter() -> Self {
        with_scope(ScopeState::enter);
        Self(std::marker::PhantomData)
    }
}

/// A copy of a fold (a branching driver clones its folds) holds its own
/// scope, so either copy outliving the other keeps the memo alive.
impl Clone for SharedDepthScope {
    fn clone(&self) -> Self {
        Self::enter()
    }
}

impl Drop for SharedDepthScope {
    fn drop(&mut self) {
        let released = with_scope(ScopeState::exit);
        drop(released);
    }
}

/// Run `f` on the thread's scope state and return its result with the borrow
/// already released: a dropped payload runs arbitrary `Value` drops, which
/// must not re-enter the borrow, so callers drop what `f` hands back. The
/// one spelling of that policy.
fn with_scope<R>(f: impl FnOnce(&mut ScopeState) -> R) -> R {
    SCOPE.with(|s| f(&mut s.borrow_mut()))
}

/// The active scope's remembered depths, keyed like the walk's own memo, to
/// seed it — so a remembered list is an ordinary memo hit.
fn remembered_memo() -> HashMap<PayloadKey, u32> {
    SCOPE.with(|s| s.borrow().remembered_memo())
}

fn remember_depth(list: &Arc<Vec<Value>>, depth: u32) {
    let evicted = with_scope(|s| s.remember(list, depth));
    drop(evicted);
}

/// The one owner of the level arithmetic (ADR-0462): the level one container
/// deeper than `depth`, saturating at `u32::MAX` — a value that deep is
/// over the cap in every caller. Every walker and guard routes through here
/// so the three previous spellings cannot drift.
fn child_level(depth: u32) -> u32 {
    depth.saturating_add(1)
}

/// Whether a walker at `depth` (containers enclosing the value) may descend
/// into the value's contents — the boolean spelling of [`next_depth`] for
/// the comparison walkers, whose guards read naturally as a match-arm
/// condition. [`next_depth`] owns the boundary; this only answers its
/// `Some`/`None`.
pub(crate) fn descends(depth: u32) -> bool {
    next_depth(depth).is_some()
}

/// The outcome of one depth walk: it either completed with the exact depth
/// or ran out of its step budget. A saturated walk is read three ways, each
/// named: [`DepthWalk::fail_closed`] (a guard refuses), [`claim_holds_within`]
/// (a debug-only check skips the unmeasured element), and the depth tests,
/// which match the variants directly through the `#[cfg(test)]` seam
/// `Value::walk_with_budget`.
pub(super) enum DepthWalk {
    Complete(u32),
    Saturated,
}

impl DepthWalk {
    /// Fail closed (ADR-0462): a saturated walk answers [`u32::MAX`], over
    /// any cap, so a guard can refuse but never hang.
    fn fail_closed(self) -> u32 {
        match self {
            DepthWalk::Complete(depth) => depth,
            DepthWalk::Saturated => u32::MAX,
        }
    }
}

/// Fail-open counterpart of [`Value::depth_within`]: whether no element of
/// `values` is measurably deeper than `child_depth`. An element whose walk
/// saturates `budget` is unmeasured and skipped (a valid program can build a
/// list whose walk saturates); only a completed walk deeper than the claim
/// fails it.
#[cfg(any(debug_assertions, test))]
pub(super) fn claim_holds_within(values: &[Value], child_depth: u32, budget: u64) -> bool {
    values.iter().all(|v| match v.walk_within(budget) {
        DepthWalk::Complete(depth) => depth <= child_depth,
        DepthWalk::Saturated => true,
    })
}

impl Value {
    /// Whether every container in this value nests at most `limit` levels
    /// deep (ADR-0462). Iterative over an explicit worklist — never
    /// recursive — so an over-deep value is rejected without first growing
    /// the stack to its depth.
    ///
    /// A scalar has depth 0; a container's own level is one more than its
    /// parent's, so `[]` is depth 1 and `[[]]` depth 2. Node, relationship
    /// and path values count as containers, and their property values nest
    /// inside them.
    pub fn depth_within(&self, limit: u32) -> bool {
        // One iterative walker, two front ends (ADR-0462): the walk is on
        // capped values, so the exact depth is cheap to compute and there is
        // no separate early-exit spelling to drift.
        self.depth() <= limit
    }

    /// The typed depth guard: `Ok` when this value nests at most
    /// [`MAX_VALUE_DEPTH`] levels (ADR-0462), else a `ValueDepthExceeded`
    /// execution error. The `Kind:` prefix is the token the error channel
    /// classifies (`ErrorKind::ValueDepthExceeded`).
    pub fn check_depth(&self) -> crate::Result<()> {
        Self::check_known_depth(self.depth())
    }

    /// This value's exact container depth (scalar 0, `[]` 1, `[[]]` 2),
    /// walked iteratively once. For a value whose depth is already known,
    /// [`Value::checked_list_with_depth`] avoids this walk.
    ///
    /// The walk memoizes container payloads by identity: a shared subtree is
    /// measured once, so the cost is linear in **distinct payloads**, never in
    /// the expanded node count of a fan-out DAG (a `[acc, acc]` chain would
    /// otherwise expand exponentially). A walk that exceeds
    /// [`MAX_DEPTH_WALK_STEPS`] conservatively answers [`u32::MAX`] (over any
    /// cap), so it can refuse but never hang.
    pub fn depth(&self) -> u32 {
        self.walk_within(MAX_DEPTH_WALK_STEPS).fail_closed()
    }

    /// One depth walk bounded by `budget` steps (ADR-0462). Private: the
    /// production entry is [`Value::depth`], which always passes
    /// [`MAX_DEPTH_WALK_STEPS`]; only [`claim_holds_within`] and the test
    /// seam pass another budget.
    fn walk_within(&self, budget: u64) -> DepthWalk {
        // A scalar root is depth 0 and a container whose children are all
        // scalars is depth 1: the answer needs no worklist, memo or heap
        // allocation. The common small result (a one-element list, a flat
        // map) never reaches the walk below, which is for values that nest.
        match container(self) {
            None => return DepthWalk::Complete(0),
            Some((_, mut children)) => {
                if children.all(|child| container(child).is_none()) {
                    return DepthWalk::Complete(1);
                }
            }
        }
        let mut memo = remembered_memo();
        let mut results: Vec<u32> = Vec::new();
        let mut stack: Vec<Frame<'_>> = vec![Frame::Enter(self, false)];
        let mut steps: u64 = 0;
        while let Some(frame) = stack.pop() {
            steps += 1;
            if steps > budget {
                return DepthWalk::Saturated;
            }
            match frame {
                Frame::Enter(value, retainable) => {
                    let big_list = match value {
                        Value::List(xs) if retainable && xs.len() >= SHARED_DEPTH_MIN_LEN => {
                            Some(xs)
                        }
                        _ => None,
                    };
                    let Some((key, children)) = container(value) else {
                        results.push(0);
                        continue;
                    };
                    if let Some(rel) = memo.get(&key) {
                        // Memo hit: the lazily built `children` is dropped
                        // unused, so a shared payload costs O(1).
                        results.push(*rel);
                        continue;
                    }
                    // Record where this container's children's results begin,
                    // then push the children on top of the Exit frame.
                    let base = results.len();
                    stack.push(Frame::Exit {
                        key,
                        base,
                        remember: big_list,
                    });
                    stack.extend(children.map(|child| Frame::Enter(child, true)));
                }
                Frame::Exit {
                    key,
                    base,
                    remember,
                } => {
                    // Every child of this container pushed exactly one result
                    // after `base` was recorded; fold them into `1 + max`.
                    let max = results[base..].iter().copied().max().unwrap_or(0);
                    results.truncate(base);
                    let rel = child_level(max);
                    memo.insert(key, rel);
                    if let Some(xs) = remember {
                        remember_depth(xs, rel);
                    }
                    results.push(rel);
                }
            }
        }
        // A completed walk leaves exactly the root's result. Asserted in
        // debug only: an `expect` here would add a panic path to the release
        // `Value::depth` hot path.
        debug_assert_eq!(results.len(), 1, "a completed depth walk leaves one result");
        results
            .pop()
            .map_or(DepthWalk::Saturated, DepthWalk::Complete)
    }

    /// Test seam: [`Value::walk_within`] with a tiny budget, so a small
    /// value reaches the saturated walk. Not compiled into production.
    #[cfg(test)]
    pub(super) fn walk_with_budget(&self, budget: u64) -> DepthWalk {
        self.walk_within(budget)
    }

    /// The depth check for a caller that already knows the result's depth —
    /// the O(1) path behind [`Value::checked_list_with_depth`]. `depth` is
    /// the candidate value's own container level.
    fn check_known_depth(depth: u32) -> crate::Result<()> {
        if depth <= MAX_VALUE_DEPTH {
            Ok(())
        } else {
            Err(crate::Error::execution(value_depth_exceeded("value")))
        }
    }

    /// Build a list value, rejecting one that would nest deeper than
    /// [`MAX_VALUE_DEPTH`] (ADR-0462). The one constructor for a list the
    /// evaluator builds from dynamic expression results.
    pub fn checked_list(values: Vec<Value>) -> crate::Result<Value> {
        let value = Value::List(values.into());
        value.check_depth()?;
        Ok(value)
    }

    /// **Evaluator-internal O(1) seam** (ADR-0462): build a list when the
    /// caller already knows `child_depth` — the exact maximum container depth
    /// of `values` — instead of walking the subtree. The result's own level
    /// is `child_depth + 1`.
    ///
    /// Invariant: only the evaluator's depth-tracking loops (the
    /// `reduce`/`allReduce` wrap fast path) may call this, passing the depth
    /// they track per iteration. Every other caller must use
    /// [`Value::checked_list`]. Release builds trust the caller and stay
    /// O(1); debug builds assert every element whose depth walk completes is within
    /// the claimed depth (an element whose walk saturates is unmeasured and
    /// skipped, see [`claim_holds_within`]).
    #[doc(hidden)]
    pub fn checked_list_with_depth(values: Vec<Value>, child_depth: u32) -> crate::Result<Value> {
        #[cfg(any(debug_assertions, test))]
        debug_assert!(
            claim_holds_within(&values, child_depth, MAX_DEPTH_WALK_STEPS),
            "checked_list_with_depth: an element is deeper than the claimed child_depth"
        );
        Self::checked_list_at_level(values, child_level(child_depth))
    }

    /// **Evaluator-internal O(1) seam** (REL8-2699): build a list whose own
    /// container level `depth` the caller derived from already-measured
    /// parts (the running accumulator's tracked level and the appended
    /// operand's), so growing a list one element at a time never re-walks
    /// it. `depth` is the result's *own* container level — unlike
    /// [`Value::checked_list_with_depth`], which takes the *child* depth and
    /// delegates here. No debug walk of `values`: that walk is the O(n) the
    /// seam exists to avoid.
    ///
    /// Invariant: callers derive `depth` from measured parts; the reduce
    /// fold's append path (`append_acc_once` in the executor's
    /// `eval/quantifier.rs`) is the one non-delegating caller.
    #[doc(hidden)]
    pub fn checked_list_at_level(values: Vec<Value>, depth: u32) -> crate::Result<Value> {
        Self::check_known_depth(depth)?;
        Ok(Value::List(values.into()))
    }

    /// Build a map value, rejecting one that would nest deeper than
    /// [`MAX_VALUE_DEPTH`] (ADR-0462). The one constructor for a map the
    /// evaluator builds from dynamic expression results.
    pub fn checked_map(values: impl Into<super::ValueMap>) -> crate::Result<Value> {
        let value = Value::map(values);
        value.check_depth()?;
        Ok(value)
    }
}

#[cfg(test)]
mod scope_state_tests {
    use super::*;

    #[test]
    fn scope_state_transitions_and_eviction() {
        let mut state = ScopeState::default();
        assert!(matches!(state, ScopeState::Inactive));
        assert!(state.remembered_memo().is_empty());

        let list = |n: i64| Arc::new(vec![Value::Int(n); 4]);
        let l0 = list(0);
        assert!(state.remember(&l0, 2).is_none());
        assert!(state.remembered_memo().is_empty());

        state.enter();
        state.enter();
        let lists: Vec<_> = (0..=SHARED_DEPTH_CAPACITY)
            .map(|i| list(i as i64))
            .collect();
        for (i, item) in lists.iter().enumerate() {
            let evicted = state.remember(item, (i + 1) as u32);
            if i < SHARED_DEPTH_CAPACITY {
                assert!(evicted.is_none());
            } else {
                let evicted = evicted.expect("capacity overflow evicts oldest entry");
                assert_eq!(payload_key(&evicted.list), payload_key(&lists[0]));
            }
        }
        assert_eq!(state.remembered_memo().len(), SHARED_DEPTH_CAPACITY);

        assert!(state.exit().is_none());
        assert_eq!(state.remembered_memo().len(), SHARED_DEPTH_CAPACITY);

        let released = state
            .exit()
            .expect("outermost exit returns remembered entries");
        assert_eq!(released.len(), SHARED_DEPTH_CAPACITY);
        assert!(matches!(state, ScopeState::Inactive));
        assert!(state.remembered_memo().is_empty());
    }
}
