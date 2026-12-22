//! Exhaustive TLA+ model checking (`kla`) for the core state machines in
//! `relate`: query worker `SlotState`, store `WriteRole`, connection
//! `TxnSlot`/`OpenTxn`, `GroupCommit`/`WaiterSlot`, and the two-process
//! follower/writer handoff.

mod group_commit;
mod handoff;
#[cfg(not(target_arch = "wasm32"))]
mod slot_state;
mod txn_slot;
mod write_role;

pub(crate) fn assert_witness<M: kla::Explore + std::fmt::Debug>(
    init: &M,
    label: &str,
    found: impl Fn(&M) -> bool,
) {
    let _ = kla::checker(init.clone())
        .find(|s, _| found(s))
        .unwrap()
        .unwrap_or_else(|| panic!("missing reachability witness: {label}"));
}
