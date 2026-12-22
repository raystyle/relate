//! The capacity-refusal vocabulary [`Error::Capacity`](super::Error::Capacity)
//! renders through: which contract was crossed ([`CapacityKind`]), the one
//! rendering per contract ([`capacity_detail`]), and the shared byte
//! formatter both employ (stellar F-5-1: kept out of `error.rs` so the enum,
//! its five message bodies, and their one shared helper don't compete with
//! that file's `Error` variants and constructors for headroom), and the
//! family's constructors on [`Error`](super::Error).

/// Which capacity contract a [`Error::Capacity`](super::Error::Capacity)
/// refusal belongs to (ADR-0042/ADR-0307 vs ADR-0463 vs ADR-0494). Public so
/// a consumer can render the class without parsing the message; the Display
/// already differs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapacityKind {
    /// The live graph + index cap (`--logical-graph-size-limit`, ADR-0042).
    /// `requested` is the refusable share of the refused write — the bytes
    /// admission charges against the cap, excluding GC-reclaimed spill — so
    /// `used + requested` is the size admission priced the store at.
    Graph { requested: u64 },
    /// One expression-built allocation over the per-value cap (ADR-0463).
    Expression,
    /// The per-record WAL payload cap (ADR-0650, ADR-0494): one commit
    /// record whose serialized payload crosses the store's resolved cap
    /// (`OpenOptions::wal_payload_limit`, defaulting to
    /// [`Error::WAL_PAYLOAD_CAP_BYTES`](super::Error::WAL_PAYLOAD_CAP_BYTES)),
    /// refused mid-serialization before any frame is written. `used` is the
    /// counted byte total at which the bounded serializer stopped — a lower
    /// bound of the record the statement tried to commit, never its final
    /// size.
    WalPayload,
    /// A shortest-path endpoint pattern matched more nodes than the route
    /// will list to pick its search side (ADR-0556, ADR-0567). `used` is
    /// the match count at which the bounded scan stopped — a lower bound,
    /// never the full match count — and `limit` the cap it consulted.
    SeekCandidates,
    /// The sealed adjacency tier's per-node type cap (ADR-0599): one node
    /// holds at most `u16::MAX` distinct relationship types in one
    /// direction — the span-length field's structural bound, refused at
    /// admission before the redo is logged. `used` is the distinct-type
    /// count the node would reach, `limit` the bound.
    AdjacencyTypes,
    /// The sealed adjacency tier's stream cap (ADR-0599): one direction's
    /// arena holds at most `u32::MAX` bytes of encoded hop streams — the
    /// entry-offset field's structural bound, refused at admission.
    /// `used` is the arena-plus-live-charge bound at which the batch was
    /// refused, `limit` the bound.
    SealedArena,
    /// The plan-wire budget (ADR-0628, the rust round's refinement): an
    /// EXPLAIN/PROFILE plan tree nested past
    /// [`crate::MAX_PLAN_WIRE_DEPTH`](crate::convert::MAX_PLAN_WIRE_DEPTH)
    /// container levels, refused at the plan-wire crossing before any
    /// consumer walk recurses. `used` is the level the crossing stopped at
    /// — a lower bound of the plan's true depth — and `limit` the budget.
    PlanWire,
    /// A fulltext field's token positions (ADR-0805, ADR-0938) outgrew the `u32`
    /// position the postings store: one field — every element of a list
    /// value, the inter-element gaps included — would reach a position past
    /// [`u32::MAX`]. `used` is the position the analysis stopped at (a
    /// lower bound of the field's true extent), `limit` the bound.
    FulltextPositions,
}

/// The one rendering of the capacity contracts: the graph line keeps the
/// historical `capacity exceeded: used=… limit=…` prefix (ADR-0042/ADR-0307)
/// and appends the refused size and the flag (ADR-0817); the
/// expression and WAL payload lines are the plain-language user messages
/// naming what hit the limit, the bound, and the one action.
pub(super) fn capacity_detail(kind: CapacityKind, used: u64, limit: u64) -> String {
    match kind {
        CapacityKind::Graph { requested } => format!(
            "capacity exceeded: used={used} limit={limit} requested={requested} \
             (raise --logical-graph-size-limit)"
        ),
        CapacityKind::Expression => format!(
            "This statement tried to build a single value of {}. This is a \
             safety limit protecting against memory exhaustion (not a \
             database limit) — build the value in smaller pieces, or raise \
             it with --expression-memory-limit.",
            human_bytes(used)
        ),
        // The cap is named in the binary unit ADR-0650 states it in, as
        // rendered from the `limit` the check consulted (the resolved cap,
        // not a re-spelled constant), so the message and the spec agree;
        // the remedy names the batching forms that stay under it.
        CapacityKind::WalPayload => format!(
            "This statement tried to commit a single WAL record of at \
             least {}. This is a safety limit protecting against memory \
             exhaustion — the per-commit WAL payload cap is {} (ADR-0650); \
             commit the data in smaller transactions (CALL {{ … }} IN \
             TRANSACTIONS OF n ROWS, or client-side batches).",
            human_bytes(used),
            human_bytes(limit)
        ),
        CapacityKind::SeekCandidates => format!(
            "A shortest-path endpoint pattern matches at least {used} nodes; \
             the search lists at most {limit} to choose its side. This is a \
             safety limit protecting against memory exhaustion — bind the \
             endpoint or narrow it with an indexed property."
        ),
        CapacityKind::AdjacencyTypes => format!(
            "One node would hold {used} distinct relationship types in a \
             single direction; the in-memory adjacency arena addresses at \
             most {limit}. This is a structural bound of the store, not a \
             tunable limit — reduce the distinct relationship types on the \
             node."
        ),
        CapacityKind::SealedArena => format!(
            "One direction's in-memory adjacency arena holds at most {} of \
             encoded relationship streams; this write would take it to {}. \
             This embedded store is not built for that scale — keep the \
             graph's adjacency under the bound.",
            human_bytes(limit),
            human_bytes(used)
        ),
        CapacityKind::PlanWire => format!(
            "This statement's query plan nests at least {used} container \
             levels; the plan-wire budget is {limit}. This is a safety limit \
             protecting against stack exhaustion — the statement itself \
             executed; only its plan document is refused. Split the \
             statement into shorter clause chains to see the plan."
        ),
        CapacityKind::FulltextPositions => format!(
            "A fulltext field holds at least {used} token positions; the \
             index addresses at most {limit} per field. This is a \
             structural bound of the index, not a tunable limit — split the \
             text across several properties."
        ),
    }
}

/// A user-facing byte size: MB/GB at whole units, never the raw byte count.
fn human_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    const GB: u64 = 1024 * 1024 * 1024;
    if bytes >= GB {
        format!("{:.0} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.0} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.0} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} bytes")
    }
}

/// The capacity family's constructors: one per [`CapacityKind`], each
/// naming the contract its refusal crossed.
impl super::Error {
    /// The live graph + index refusal: the batch's refusable share,
    /// `requested` bytes (GC-reclaimed spill excluded), on top of `used`
    /// would cross `limit` (ADR-0817).
    pub fn capacity(used: u64, limit: u64, requested: u64) -> Self {
        Self::Capacity {
            used,
            limit,
            kind: CapacityKind::Graph { requested },
        }
    }

    /// The ADR-0463 expression refusal: one allocation of `bytes` exceeds
    /// `limit`. The Display is the plain-language line the user sees — what
    /// was built, in MB/GB, and the one action — never the internal
    /// bytes/slots vocabulary.
    pub fn capacity_expression(bytes: u64, limit: u64) -> Self {
        Self::Capacity {
            used: bytes,
            limit,
            kind: CapacityKind::Expression,
        }
    }

    /// The ADR-0494 per-record WAL payload cap refusal: the bounded
    /// serializer stopped at `counted` bytes — a lower bound of the record
    /// the statement tried to commit — against the `limit` the check
    /// consulted (the store's resolved `wal_payload_limit`, defaulting to
    /// [`Self::WAL_PAYLOAD_CAP_BYTES`], ADR-0650).
    pub fn capacity_wal_payload(counted: u64, limit: u64) -> Self {
        Self::Capacity {
            used: counted,
            limit,
            kind: CapacityKind::WalPayload,
        }
    }

    /// The shortest-path endpoint refusal: the bounded candidate scan
    /// stopped at `counted` matches (a lower bound) against the `limit` it
    /// consulted.
    pub fn capacity_seek_candidates(counted: u64, limit: u64) -> Self {
        Self::Capacity {
            used: counted,
            limit,
            kind: CapacityKind::SeekCandidates,
        }
    }

    /// The ADR-0599 per-node type refusal: one node would reach `counted`
    /// distinct relationship types in a single direction, over the span
    /// length's structural `limit`.
    pub fn capacity_adjacency_types(counted: u64, limit: u64) -> Self {
        Self::Capacity {
            used: counted,
            limit,
            kind: CapacityKind::AdjacencyTypes,
        }
    }

    /// The ADR-0599 sealed-arena refusal: one direction's arena streams
    /// plus the batch's growth stand at `counted`, over the entry offset's
    /// structural `limit`.
    pub fn capacity_sealed_arena(counted: u64, limit: u64) -> Self {
        Self::Capacity {
            used: counted,
            limit,
            kind: CapacityKind::SealedArena,
        }
    }

    /// The ADR-0628 plan-wire budget refusal: a plan tree nesting past
    /// [`MAX_PLAN_WIRE_DEPTH`](crate::convert::MAX_PLAN_WIRE_DEPTH)
    /// container levels, refused at the plan-wire crossing. `used` is the
    /// level the crossing stopped at (a lower bound of the plan's true
    /// depth), `limit` the budget.
    pub fn capacity_plan_wire(used: u64, limit: u64) -> Self {
        Self::Capacity {
            used,
            limit,
            kind: CapacityKind::PlanWire,
        }
    }

    /// The ADR-0938 fulltext position refusal: one field's token positions
    /// reached `counted`, over the `u32` position's structural `limit`.
    pub fn capacity_fulltext_positions(counted: u64, limit: u64) -> Self {
        Self::Capacity {
            used: counted,
            limit,
            kind: CapacityKind::FulltextPositions,
        }
    }
}
