//! The pure enumeration over a trace: which persistence choices a stated
//! bound admits at a crash point.

use std::num::NonZeroUsize;

use super::image::{ImageError, Sim};
use super::trace::VfsEvent;
use super::{CrashPolicy, Persistence};

/// How a [`PersistenceBound`] covers [`Persistence::DirOrder`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirOrderBound {
    /// Only each pending rename alone, applied: an unsynced rename may or
    /// may not have happened at the crash, so it is never left out.
    RenamesOnly,
    /// Every subset of the pending entry operations of at most `max`
    /// elements (a rename alone is a one-element subset).
    Subsets {
        /// The largest subset a choice keeps.
        max: NonZeroUsize,
    },
}

/// The stated bound on which crash images count as reachable. The default is
/// the plan's bound: `Kill` and `PowerLoss` always; a torn write at offsets
/// `{1, len/2, len-1}` of each pending write; directory-order subsets of at
/// most two pending entry operations; no zero fill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PersistenceBound {
    /// Include [`Persistence::Torn`] choices.
    pub torn: bool,
    /// Which [`Persistence::DirOrder`] choices to include.
    pub dir_order: DirOrderBound,
    /// Include [`Persistence::ZeroFill`] choices (opt-in: whether such an
    /// image is crash-reachable is a trusted-base decision).
    pub zero_fill: bool,
}

impl Default for PersistenceBound {
    fn default() -> Self {
        Self {
            torn: true,
            dir_order: DirOrderBound::Subsets {
                max: NonZeroUsize::MIN.saturating_add(1),
            },
            zero_fill: false,
        }
    }
}

/// The persistence choices `bound` admits for a crash after the first `at`
/// events of `trace`, under `policy`. Always starts with `Kill` then
/// `PowerLoss`; the rest are in trace order, so the list is deterministic.
/// An unsynced rename may or may not have happened at the crash, so every
/// pending rename appears alone as a `DirOrder` choice (applied) beside
/// `PowerLoss` (not applied) under every [`DirOrderBound`]. A torn choice is
/// listed only for a write whose file is visible in the power-loss image (a
/// torn write of an unreachable file is vacuous), and a directory-order
/// subset only over entry operations still pending.
///
/// ```
/// use relate_test_support::crash_vfs::{
///     persistence_choices, CrashPolicy, EntryDurability, Persistence, PersistenceBound,
///     VfsEvent,
/// };
/// let trace = vec![
///     VfsEvent::Create { path: "f".into() },
///     VfsEvent::Write { path: "f".into(), off: 0, data: vec![7; 8] },
/// ];
/// let policy = CrashPolicy::pessimistic(EntryDurability::FileSyncPersists);
/// let choices =
///     persistence_choices(&trace, 2, &PersistenceBound::default(), &policy).unwrap();
/// // The create is unsynced, so no torn write is reachable; one dir-op subset.
/// assert_eq!(choices[0], Persistence::Kill);
/// assert_eq!(choices[1], Persistence::PowerLoss);
/// assert_eq!(choices[2], Persistence::DirOrder { keep: vec![0] });
/// ```
pub fn persistence_choices(
    trace: &[VfsEvent],
    at: usize,
    bound: &PersistenceBound,
    policy: &CrashPolicy,
) -> Result<Vec<Persistence>, ImageError> {
    let sim = Sim::replay(trace, at, policy)?;
    let mut choices = vec![Persistence::Kill, Persistence::PowerLoss];
    if bound.torn {
        for (index, len) in sim.reachable_pending_writes() {
            let mut offsets: Vec<u64> = [1, len / 2, len.saturating_sub(1)]
                .into_iter()
                .filter(|off| *off > 0 && *off < len)
                .collect();
            offsets.sort_unstable();
            offsets.dedup();
            choices.extend(
                offsets
                    .into_iter()
                    .map(|at| Persistence::Torn { write: index, at }),
            );
        }
    }
    match bound.dir_order {
        DirOrderBound::RenamesOnly => choices.extend(
            sim.pending_rename_ops()
                .into_iter()
                .map(|index| Persistence::DirOrder { keep: vec![index] }),
        ),
        DirOrderBound::Subsets { max } => {
            let pending = sim.pending_dir_ops();
            for size in 1..=max.get().min(pending.len()) {
                subsets(&pending, size, &mut |keep| {
                    choices.push(Persistence::DirOrder { keep });
                });
            }
        }
    }
    if bound.zero_fill {
        choices.extend(
            sim.zero_fill_candidates()
                .into_iter()
                .map(|path| Persistence::ZeroFill { path }),
        );
    }
    Ok(choices)
}

/// Call `emit` with every `size`-element subset of `items`, in
/// lexicographic order of position.
fn subsets(items: &[usize], size: usize, emit: &mut impl FnMut(Vec<usize>)) {
    fn go(
        items: &[usize],
        size: usize,
        from: usize,
        cur: &mut Vec<usize>,
        emit: &mut impl FnMut(Vec<usize>),
    ) {
        if cur.len() == size {
            emit(cur.clone());
            return;
        }
        for i in from..items.len() {
            cur.push(items[i]);
            go(items, size, i + 1, cur, emit);
            cur.pop();
        }
    }
    go(items, size, 0, &mut Vec::new(), emit);
}
