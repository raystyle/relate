#[cfg(test)]
use std::collections::BTreeMap;
use std::fmt;
use std::ops::ControlFlow;
use std::sync::Arc;

pub use relate_model::value::PointValue;
pub use relate_model::VectorCoordKind;
pub use relate_model::{Coord, VectorCoords};

use relate_model::identifier::quote_identifier_shaped;

use crate::temporal::Temporal;
use crate::NodeId;

mod depth;
mod entity;
mod json;
pub(crate) mod map;
mod ordering;
mod point;
mod pretty;
mod props;
pub use depth::{
    crosses_bytes, crosses_uuid, next_depth, shared_payload_key, value_depth_exceeded,
    SharedDepthScope, MAX_VALUE_DEPTH,
};
pub(crate) use depth::{descends, DEPTH_LIMIT_MARKER};
pub use entity::{Node, Path, Relationship};
pub use json::{pack_decoded_values, tagged_str, TaggedStr};
pub use map::ValueMap;
use point::point_display;
pub use point::{point_component, point_to_string_text};
pub use props::PropertyMap;

/// OpenCypher runtime value.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Value {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(Arc<str>),
    List(Arc<Vec<Value>>),
    Map(Arc<ValueMap>),
    Node(Arc<Node>),
    Relationship(Arc<Relationship>),
    Path(Arc<Path>),
    /// Boxed so `Value` does not pay `Temporal`'s 48-byte footprint in
    /// every property slot, row slot and relationship payload (ADR-0904;
    /// the `CivilZoned` boxing inside `Temporal` is the ADR-0683
    /// precedent). Temporal values are a small share of stored
    /// properties, so the one allocation and indirection are cheaper than
    /// the 8 bytes every slot would otherwise reserve.
    Temporal(Box<Temporal>),
    /// Boxed like `Temporal` (ADR-0904): `PointValue`'s 40 bytes would
    /// otherwise pin `Value` at 40; boxed, `Vector` (32) is the pinning
    /// variant and `Value` is 32 bytes.
    Point(Box<PointValue>),
    /// CIP-246 UUID: 128-bit value, rendered as the canonical lowercase
    /// hyphenated string (`to_display_string`/`iso`-style bare form) and
    /// constructible from a string or two 64-bit halves.
    Uuid(u128),
    /// CIP-200 VECTOR runtime value, its coordinates packed per family
    /// (ADR-0706): one `Arc`-ed slice — `f32` for the reduced float kinds,
    /// `f64` for FLOAT, `i64` for the integer kinds — 4/8/8 bytes per
    /// coordinate where `Arc<Vec<Value>>` paid 48. Homogeneous and
    /// kind-exact by construction: the canonical [`Value::vector`]
    /// constructor is the only way to produce one. A rewrite swaps the
    /// `Arc`; the MVCC version chain is the invalidation, so nothing
    /// scan-side copies or tracks vector coordinates.
    Vector {
        coord: VectorCoordKind,
        coords: VectorCoords,
    },
    /// A byte array (ADR-0327). Statement-scoped: it enters only as a query
    /// parameter (Bolt PackStream Bytes) and flows through expressions,
    /// lists and maps into results; storing it as a property fails with a
    /// typed `TypeError`. Shared payload like `String` (ADR-0170).
    Bytes(Arc<[u8]>),
}

// Query results cross worker threads, so the shared payloads must keep
// `Value: Send + Sync` (ADR-0170).
const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Value>();
};

/// Whether the summed logical bytes (ADR-0042, as
/// [`Value::logical_bytes`]) of `values` stay within `limit`, or `None`
/// once the running total exceeds it. The one early-stopping logical-bytes
/// walk (ADR-0341): the total stops being computed as soon as it exceeds
/// `limit` instead of walking every value.
///
/// Shared payloads (ADR-0170) still count once per reference: many rows
/// holding one large list are small in memory but large in logical bytes,
/// and an unbounded sum over them does work proportional to the product.
/// The Bolt server sums its open results against one connection-wide cap
/// with it (ADR-0311).
pub fn logical_bytes_within<'a>(
    values: impl IntoIterator<Item = &'a Value>,
    limit: u64,
) -> Option<u64> {
    logical_bytes_within_memo(values, limit, &mut ExpansionMemo::off())
}

/// [`logical_bytes_within`] with the container payloads it measures
/// remembered in `memo` (ADR-0691): a payload met again, under another row
/// or wrapped by a fresh container, costs one lookup instead of a re-walk,
/// so the work is linear in the *distinct* payloads. The sizes are keyed by
/// allocation address: every value passed must stay alive while `memo`
/// does (a freed allocation's address may be reused), so a caller scopes
/// one memo to values it holds for the call.
pub fn logical_bytes_within_memo<'a>(
    values: impl IntoIterator<Item = &'a Value>,
    limit: u64,
    memo: &mut ExpansionMemo,
) -> Option<u64> {
    let mut total = 0;
    let over = values
        .into_iter()
        .try_for_each(|v| v.add_logical_bytes(&mut total, limit, 0, memo))
        .is_break();
    (!over).then_some(total)
}

/// The logical size of each container payload a [`logical_bytes_within_memo`]
/// walk finished measuring, keyed by [`depth::payload_key`] (the identity
/// ADR-0462's depth memo uses). A payload's size is its own contents',
/// independent of where it sits, so a hit adds the stored size; the depth
/// guard is unreachable behind the checked constructors, so the memo
/// ignores the level a payload was first met at. `Default` is the
/// remembering memo, like [`ExpansionMemo::new`]; the memo-free form is
/// private.
pub struct ExpansionMemo {
    /// `None` is the memo-free walk [`logical_bytes_within`] runs.
    sizes: Option<std::collections::HashMap<depth::PayloadKey, u64>>,
}

impl Default for ExpansionMemo {
    fn default() -> Self {
        Self::new()
    }
}

impl ExpansionMemo {
    /// A memo that remembers.
    pub fn new() -> Self {
        Self {
            sizes: Some(Default::default()),
        }
    }

    /// The memo [`logical_bytes_within`] walks with: remembers nothing.
    fn off() -> Self {
        Self { sizes: None }
    }

    /// Number of distinct payloads currently remembered by this memo.
    #[cfg(test)]
    pub(super) fn remembered(&self) -> usize {
        self.sizes
            .as_ref()
            .map_or(0, std::collections::HashMap::len)
    }

    /// Open the container `payload` met `enclosing` levels deep — the one
    /// place the ADR-0462 depth guard and the memo wrap meet — and add what
    /// it holds to `acc`: its remembered size when known, otherwise what
    /// `body` adds at the next level (remembered once `body` completes; a
    /// walk that broke at the budget measured nothing complete).
    fn open<T>(
        &mut self,
        enclosing: u32,
        payload: &Arc<T>,
        acc: &mut u64,
        budget: u64,
        body: impl FnOnce(&mut Self, &mut u64, u32) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        let Some(next) = next_depth(enclosing) else {
            return ControlFlow::Break(());
        };
        let Some((sizes, key)) = self.sizes.as_mut().zip(depth::shared_payload_key(payload)) else {
            return body(self, acc, next);
        };
        if let Some(size) = sizes.get(&key) {
            return add_bytes(acc, *size, budget);
        }
        let before = *acc;
        body(self, acc, next)?;
        if let Some(sizes) = self.sizes.as_mut() {
            sizes.insert(key, *acc - before);
        }
        ControlFlow::Continue(())
    }
}

/// Adds `bytes` to `acc` (saturating) and breaks once `acc` exceeds `budget`.
fn add_bytes(acc: &mut u64, bytes: u64, budget: u64) -> ControlFlow<()> {
    *acc = acc.saturating_add(bytes);
    if *acc > budget {
        ControlFlow::Break(())
    } else {
        ControlFlow::Continue(())
    }
}

/// Add one string's logical size — [`str_logical_bytes`] is the one
/// spelling of the size; this is only its budgeted accumulation.
fn add_str_bytes(s: &str, acc: &mut u64, budget: u64) -> ControlFlow<()> {
    add_bytes(acc, str_logical_bytes(s), budget)
}

/// Add one byte payload's logical size (`Value::Bytes`): header 16 plus
/// its length — the same shape [`str_logical_bytes`] spells for a
/// string's UTF-8 bytes.
fn add_payload_bytes(payload: &[u8], acc: &mut u64, budget: u64) -> ControlFlow<()> {
    add_bytes(acc, bytes_logical_bytes(payload), budget)
}

fn add_property_bytes<'a>(
    props: impl IntoIterator<Item = (&'a String, &'a Value)>,
    acc: &mut u64,
    budget: u64,
    depth: u32,
    memo: &mut ExpansionMemo,
) -> ControlFlow<()> {
    props.into_iter().try_for_each(|(k, v)| {
        add_str_bytes(k, acc, budget)?;
        v.add_logical_bytes(acc, budget, depth, memo)
    })
}

fn add_node_bytes(
    n: &Node,
    acc: &mut u64,
    budget: u64,
    depth: u32,
    memo: &mut ExpansionMemo,
) -> ControlFlow<()> {
    n.labels
        .iter()
        .try_for_each(|l| add_str_bytes(l, acc, budget))?;
    add_property_bytes(n.properties.iter(), acc, budget, depth, memo)
}

fn add_rel_bytes(
    r: &Relationship,
    acc: &mut u64,
    budget: u64,
    depth: u32,
    memo: &mut ExpansionMemo,
) -> ControlFlow<()> {
    add_str_bytes(&r.rel_type, acc, budget)?;
    add_property_bytes(r.properties.iter(), acc, budget, depth, memo)
}

/// A string's documented logical size (ADR-0042): the 16-byte header
/// plus its UTF-8 bytes — the one spelling every string-size sum reads
/// (row keys, node and relationship property keys), beside
/// [`Value::logical_bytes`].
#[inline]
pub fn str_logical_bytes(s: &str) -> u64 {
    payload_logical_bytes(s.len() as u64)
}

/// A byte payload's documented logical size (ADR-0042): the 16-byte header
/// plus its bytes — the one spelling every payload-size site reads, beside
/// [`str_logical_bytes`] and [`Value::logical_bytes`].
#[inline]
pub fn bytes_logical_bytes(payload: &[u8]) -> u64 {
    payload_logical_bytes(payload.len() as u64)
}

/// A length-prefixed payload's documented logical size (ADR-0042): the
/// 16-byte header plus `len` bytes — the one place the header lives, read
/// by strings, byte payloads and a vector's packed buffer.
#[inline]
pub(crate) fn payload_logical_bytes(len: u64) -> u64 {
    16 + len
}

impl Value {
    /// The one constructor for a map value: wraps `entries` (a
    /// [`ValueMap`] or a `BTreeMap`) in its shared, fitted payload.
    pub fn map(entries: impl Into<ValueMap>) -> Value {
        Value::Map(Arc::new(entries.into()))
    }

    /// The one constructor for a temporal value: boxes the payload
    /// (ADR-0904), so the allocation layout stays inside `Value` and no
    /// call site spells the `Box`.
    pub fn temporal(t: Temporal) -> Value {
        Value::Temporal(Box::new(t))
    }

    /// The one constructor for a point value: boxes the payload
    /// (ADR-0904), like [`Value::temporal`].
    pub fn point(p: PointValue) -> Value {
        Value::Point(Box::new(p))
    }

    /// Construct a `Value::Vector`, checking the family/kind pairing and
    /// per-coordinate invariant once. Returns `Err` for untrusted inputs
    /// (such as durable storage decode) rather than panicking.
    pub fn try_vector(
        coord: VectorCoordKind,
        coords: VectorCoords,
    ) -> std::result::Result<Self, String> {
        coords.invariant_violation(coord)?;
        Ok(Value::Vector { coord, coords })
    }

    /// The one way a `Vector` is built (ADR-0706) — the core twin of
    /// `CypherValue::vector`. No site constructs the variant by hand.
    pub fn vector(coord: VectorCoordKind, coords: VectorCoords) -> Self {
        Self::try_vector(coord, coords).unwrap_or_else(|message| panic!("{message}"))
    }

    /// Share one node across every row that clones this value.
    pub fn from_node(node: Node) -> Self {
        Value::Node(Arc::new(node))
    }

    /// Share one relationship across every row that clones this value.
    pub fn from_relationship(rel: Relationship) -> Self {
        Value::Relationship(Arc::new(rel))
    }

    /// Share one path across every row that clones this value.
    pub fn from_path(path: Path) -> Self {
        Value::Path(Arc::new(path))
    }

    /// Documented logical payload size (ADR-0042) — the per-variant
    /// accumulation of the sizes [`str_logical_bytes`] spells for
    /// strings.
    pub fn logical_bytes(&self) -> u64 {
        let mut total = 0;
        let flow = self.add_logical_bytes(&mut total, u64::MAX, 0, &mut ExpansionMemo::off());
        // The byte budget is `u64::MAX`, so the only reachable `Break` is
        // the ADR-0462 depth guard: were it to fire (unreachable behind the
        // checked constructors) the result would be the partial sum counted
        // down to the cap rather than a panic, since this walk has no error
        // channel.
        debug_assert!(
            flow.is_continue(),
            "logical_bytes broke on the ADR-0462 depth guard at the cap"
        );
        total
    }

    /// The single implementation of the ADR-0042 formula, shared by
    /// [`Value::logical_bytes`] (budget `u64::MAX`, never breaks) and
    /// [`logical_bytes_within`]: adds this value's logical bytes to `acc`
    /// and breaks as soon as `acc` exceeds `budget`.
    ///
    /// `depth` is the level of the container whose contents are being
    /// added; past [`MAX_VALUE_DEPTH`] the walk breaks (ADR-0462). The
    /// guard is unreachable behind the checked constructors and only keeps
    /// an over-deep value from recursing without a byte budget to stop it.
    fn add_logical_bytes(
        &self,
        acc: &mut u64,
        budget: u64,
        depth: u32,
        memo: &mut ExpansionMemo,
    ) -> ControlFlow<()> {
        match self {
            Value::Null | Value::Bool(_) => add_bytes(acc, 1, budget),
            Value::Int(_) | Value::Float(_) => add_bytes(acc, 8, budget),
            Value::String(s) => add_str_bytes(s, acc, budget),
            Value::Bytes(b) => add_payload_bytes(b, acc, budget),
            Value::List(xs) => memo.open(depth, xs, acc, budget, |memo, acc, next| {
                add_bytes(acc, 16, budget)?;
                xs.iter()
                    .try_for_each(|x| x.add_logical_bytes(acc, budget, next, memo))
            }),
            // The packed coordinates are not child Values (ADR-0706):
            // nothing descends and the charge is a pure function of the
            // buffer's length, so it goes straight to `add_bytes` — a memo
            // entry could not change it. The figure is the buffer's real
            // footprint (`byte_len`, the one width table), so a FLOAT32
            // vector charges 4 bytes per coordinate, not the 8 the
            // `Vec<Value>` walk charged.
            Value::Vector { coords, .. } => {
                add_bytes(acc, payload_logical_bytes(coords.byte_len()), budget)
            }
            Value::Map(m) => memo.open(depth, m, acc, budget, |memo, acc, next| {
                add_bytes(acc, 16, budget)?;
                add_property_bytes(m.iter(), acc, budget, next, memo)
            }),
            Value::Node(n) => memo.open(depth, n, acc, budget, |memo, acc, next| {
                add_node_bytes(n, acc, budget, next, memo)
            }),
            Value::Relationship(r) => memo.open(depth, r, acc, budget, |memo, acc, next| {
                add_rel_bytes(r, acc, budget, next, memo)
            }),
            Value::Path(p) => memo.open(depth, p, acc, budget, |memo, acc, next| {
                p.nodes
                    .iter()
                    .try_for_each(|n| add_node_bytes(n, acc, budget, next, memo))?;
                p.rels
                    .iter()
                    .try_for_each(|r| add_rel_bytes(r, acc, budget, next, memo))
            }),
            Value::Temporal(_) => add_bytes(acc, 24, budget),
            Value::Point(_) => add_bytes(acc, 32, budget),
            Value::Uuid(_) => add_bytes(acc, 16, budget),
        }
    }

    pub fn as_temporal(&self) -> Option<&Temporal> {
        match self {
            Value::Temporal(t) => Some(t),
            _ => None,
        }
    }

    pub fn as_string(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(&**s),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Cypher toBoolean-ish: true/false stay, null stays none.
    pub fn truthy(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            Value::Null => None,
            _ => None,
        }
    }

    pub fn as_number(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            Value::Int(i) => Some(*i),
            Value::Float(f)
                if f.fract() == 0.0 && *f >= i64::MIN as f64 && *f <= i64::MAX as f64 =>
            {
                Some(*f as i64)
            }
            _ => None,
        }
    }

    pub fn to_cypher_literal(&self) -> String {
        self.to_cypher_literal_at(0)
    }

    /// [`Value::to_cypher_literal`] with the ADR-0462 depth guard: a
    /// container past [`MAX_VALUE_DEPTH`] renders
    /// [`DEPTH_LIMIT_MARKER`] instead of recursing. `depth` is the number of
    /// containers enclosing `self`, so a root is 0 and its children 1.
    fn to_cypher_literal_at(&self, depth: u32) -> String {
        match self {
            Value::Null => "null".into(),
            Value::Bool(true) => "true".into(),
            Value::Bool(false) => "false".into(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => relate_model::value::float_text(*f),
            Value::String(s) => format!("'{}'", escape_cypher_string(s)),
            Value::Bytes(b) => bytes_as_int_list(b),
            Value::List(xs) => guarded_container(
                depth,
                |joined| format!("[{joined}]"),
                |d| xs.iter().map(|v| v.to_cypher_literal_at(d)).collect(),
            ),
            Value::Map(m) => guarded_container(
                depth,
                |joined| format!("{{{joined}}}"),
                |d| map_to_cypher_literal(m.iter(), d),
            ),
            Value::Node(n) => n.to_cypher_literal_at(depth),
            Value::Relationship(r) => r.to_cypher_literal_at(depth),
            Value::Path(p) => p.to_cypher_literal_at(depth),
            Value::Temporal(t) => format!("'{}'", escape_cypher_string(&t.iso_string())),
            // Round-trippable form like VECTOR: uuid('...') (CIP-246).
            Value::Uuid(u) => format!("uuid('{}')", uuid_hyphenated(*u)),
            Value::Point(p) => p.to_string(),
            Value::Vector { coord, coords } => {
                // Packed coordinates render through the one vector
                // rendering (ADR-0706) — identical output, no child walk,
                // so no depth guard to thread.
                coords.value_text(*coord)
            }
        }
    }

    /// The CIP-271 `toString()` rendering: the cypher-shell display form
    /// rather than the round-trippable literal form — strings are unquoted,
    /// temporals are bare full-precision ISO strings (ADR-0448), and
    /// maps/lists render recursively with `, ` separators (verified
    /// against Neo4j 2026.09.0).
    pub fn to_display_string(&self) -> String {
        self.to_display_string_at(0)
    }

    /// [`Value::to_display_string`] with the ADR-0462 `depth` guard (the
    /// number of containers enclosing `self`); a container past
    /// [`MAX_VALUE_DEPTH`] renders [`DEPTH_LIMIT_MARKER`].
    fn to_display_string_at(&self, depth: u32) -> String {
        match self {
            Value::Null => "null".into(),
            Value::Bool(b) => b.to_string(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => relate_model::value::float_text(*f),
            // Unquoted: Neo4j 2026.09.0 renders toString({a:'x y'}) as
            // "{a: x y}".
            Value::String(s) => String::from(&**s),
            Value::Bytes(b) => bytes_as_int_list(b),
            Value::List(xs) => guarded_container(
                depth,
                |joined| format!("[{joined}]"),
                |d| xs.iter().map(|v| v.to_display_string_at(d)).collect(),
            ),
            // A key outside the plain identifier shape is backticked
            // (CIP-271: `{`123`: digit key, `a.b`: dot, `first name`:
            // Alice}`); the map's own iteration order is already the
            // sorted one.
            Value::Map(m) => guarded_container(
                depth,
                |joined| format!("{{{joined}}}"),
                |d| {
                    m.iter()
                        .map(|(k, v)| {
                            format!(
                                "{}: {}",
                                quote_identifier_shaped(k),
                                v.to_display_string_at(d)
                            )
                        })
                        .collect()
                },
            ),
            Value::Node(n) => node_display(n),
            Value::Relationship(r) => relationship_display(r),
            // No depth: the display walk renders no properties, so it never
            // recurses and has no ADR-0462 budget to thread.
            Value::Path(p) => p.display_string(),
            Value::Temporal(t) => t.full_seconds_string(),
            // Bare hyphenated string (verified on 2026.09.0).
            Value::Uuid(u) => uuid_hyphenated(*u),
            Value::Point(pt) => point_display(pt),
            Value::Vector { coord, coords } => {
                // No depth: like the Path arm above, a packed vector has
                // no child Values to render — nothing recurses.
                coords.value_text(*coord)
            }
        }
    }
}

/// The arrows around a traversed relationship — the one bit of the chain
/// that is always defined: which endpoint is the current node (`rels[i]`
/// connects `nodes[i]` and `nodes[i+1]`; a self-loop is outgoing). The
/// literal and display walks' direction policy.
fn direction_arrows(r: &Relationship, current: NodeId) -> (&'static str, &'static str) {
    if r.start == current {
        ("-", "->")
    } else {
        ("<-", "-")
    }
}

/// Glue a relationship's rendering between its direction arrows — the
/// composition the literal and display walks pass as `walk`'s `rel` seam.
fn directed((left, right): (&'static str, &'static str), rendered: String) -> String {
    format!("{left}{rendered}{right}")
}

/// Labels only, no properties, alphabetically (CIP-271): Neo4j 2026.09.0
/// renders `toString(node-with-props)` as `(:X)` and a multi-label node as
/// `(:A:B:C)` whatever the creation order.
fn node_display(n: &Node) -> String {
    let mut labels: Vec<&str> = n.labels.iter().map(String::as_str).collect();
    labels.sort_unstable();
    let labels: String = labels
        .iter()
        .map(|l| format!(":{}", quote_identifier_shaped(l)))
        .collect();
    format!("({labels})")
}

/// Type only, no properties (CIP-271), the relationship half of
/// [`node_display`].
fn relationship_display(r: &Relationship) -> String {
    format!("[:{}]", quote_identifier_shaped(&r.rel_type))
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_cypher_literal())
    }
}

/// Cypher has no byte-array literal: a [`Value::Bytes`] renders as the list
/// of its byte values 0-255 (`[0, 1, 255]`), the same shape it crosses the
/// `value_to_cypher` bridge in (ADR-0327).
fn bytes_as_int_list(bytes: &[u8]) -> String {
    format!("[{}]", bytes_int_list(bytes))
}

/// The comma-joined decimal byte list — `120, 121` — the one owner of the
/// byte-list rendering; the display (`[…]`) and pretty (`ByteArray[…]`)
/// brackets are its two thin wrappers.
fn bytes_int_list(bytes: &[u8]) -> String {
    let inner: Vec<_> = bytes.iter().map(u8::to_string).collect();
    inner.join(", ")
}

fn escape_cypher_string(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

/// The ` {…}` property suffix shared by the node and relationship literal
/// renderers (one owner for the policy and the ADR-0462 depth hand-off);
/// empty when the entity has no properties. `depth` is the property values'
/// enclosing-container count.
fn props_suffix(props: &PropertyMap, depth: u32) -> String {
    if props.is_empty() {
        String::new()
    } else {
        // The entity arms already guarded this depth once for labels and
        // properties together, so the pairs are joined directly — the one
        // pre-guarded join, beside the leading space of the props wrap.
        format!(
            " {{{}}}",
            map_to_cypher_literal(props.iter(), depth).join(", ")
        )
    }
}

/// The literal walk's map pairs — `k: v` with the literal-rendered value.
/// The Map arm collects them inside [`guarded_container`]'s guard;
/// `props_suffix` joins them under its caller's already-guarded depth.
fn map_to_cypher_literal<'a>(
    m: impl IntoIterator<Item = (&'a String, &'a Value)>,
    depth: u32,
) -> Vec<String> {
    m.into_iter()
        .map(|(k, v)| format!("{}: {}", k, v.to_cypher_literal_at(depth)))
        .collect()
}

/// The one guarded-container shape every render walk (the literal,
/// display and pretty walks' List/Map/Vector arms) routes through: the
/// ADR-0462 depth guard, the `, `-joined elements, and the walk's own
/// `wrap`. The item rendering is each walk's own — the thunk receives
/// the guarded depth; the guard and join are never re-spelled per walk.
fn guarded_container(
    depth: u32,
    wrap: impl FnOnce(String) -> String,
    items: impl FnOnce(u32) -> Vec<String>,
) -> String {
    let Some(next) = next_depth(depth) else {
        return DEPTH_LIMIT_MARKER.into();
    };
    wrap(items(next).join(", "))
}

/// Render a 128-bit UUID value as the canonical lowercase hyphenated
/// string. Moved to the model crate (ADR-0747) so the `CypherValue` arm,
/// the persistence codec and every surface share the one spelling; the
/// engine crate re-exports it to keep its public path
/// (`relate::uuid_hyphenated`) stable.
pub use relate_model::uuid::uuid_hyphenated;

/// Parse an RFC-9562-shaped UUID string (case-insensitive, hyphens
/// required, 8-4-4-4-12 groups) into its 128-bit value. `None` on any
/// non-conforming input, mirroring Java's `UUID.fromString` strictness.
/// Lives in the model crate (ADR-0747); re-exported for path stability.
pub use relate_model::uuid::uuid_parse;

#[cfg(test)]
mod depth_tests;
#[cfg(test)]
mod expansion_tests;
#[cfg(test)]
mod json_tests;
#[cfg(test)]
mod point_tests;
#[cfg(test)]
mod pretty_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod vector_tests;
