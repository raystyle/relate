//! Exhaustive model checking (`kla`) of the two-process follower/writer
//! handoff (ADR-0137, ADR-0440, ADR-0441): `WriteRoleModel` checks one
//! process's role, lease flag and drain guard; this checks what that model
//! leaves out — two nodes over one log, the writer lease as the one shared
//! resource, a follower applying frames the writer has not synced, a
//! promote that catches up before its first write, and the two ways a
//! writer dies (`kill -9`, which keeps the page cache; power loss, which
//! trims the log to its durable prefix).
//!
//! The follower's gap detection is modelled as `relate-storage`'s
//! `follow_walk` decides it, from the segment's length and the lsn of the
//! record at the cursor — never from frame content. That is the point of
//! the content rule below (`PromotedGraphMatchesLog`): it is checked in a
//! separate run, pinned as a known violation (see
//! [`a_delayed_follower_promotes_over_a_regrown_log`]).

use kla::{Disabled, Explore, Machine};

use super::assert_witness;
use crate::shared::WriteRole;

/// Frames the log can hold; index 0 is unused.
const MAX: usize = 3;
const NODES: usize = 2;
/// Role changes and restarts the search may take, keeping the space finite.
const MAX_EPOCH: u8 = 4;

/// One log frame: which writer epoch wrote it (0 = no frame) and its size
/// in bytes (the follower's cursor is a byte offset, not an lsn).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct Frame {
    epoch: u8,
    size: u8,
}

/// How far a follower may apply: through every frame in the file (what
/// the code does today, ADR-0137 s4), or only through the writer's durable
/// prefix (the owner's decision: a follower never shows a frame the writer
/// has not synced).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ApplyLimit {
    Tip,
    Durable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum GapPolicy {
    Reload,
    Yield,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Node {
    alive: bool,
    role: WriteRole,
    /// The writer epoch this node appends under; 0 while it is no writer.
    epoch: u8,
    /// Frames applied to the in-memory graph.
    applied: u8,
    /// The follower's byte cursor into the log.
    offset: u8,
    /// Which writer epoch wrote each frame this node's graph holds.
    graph: [u8; MAX + 1],
    /// The `follow-gap` latch (`needs_reopen`).
    failed: bool,
}

impl Node {
    fn dead() -> Self {
        Self {
            alive: false,
            role: WriteRole::ReadOnly,
            epoch: 0,
            applied: 0,
            offset: 0,
            graph: [0; MAX + 1],
            failed: false,
        }
    }

    fn is_writer(&self) -> bool {
        self.alive && self.role.is_writer()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Handoff {
    lease: Option<usize>,
    nodes: [Node; NODES],
    log: [Frame; MAX + 1],
    tip: u8,
    durable: u8,
    cp: u8,
    recycled: u8,
    acked: u8,
    next_epoch: u8,
    power_losses: u8,
    policy: GapPolicy,
    limit: ApplyLimit,
    /// Check the required invariants: `MonotonicReads` and
    /// `PromotedGraphMatchesLog` (and `FollowerNeverAheadOfDurable` under
    /// [`ApplyLimit::Durable`]).
    required: bool,
}

impl Handoff {
    fn new(policy: GapPolicy, limit: ApplyLimit, required: bool) -> Self {
        let mut writer = Node::dead();
        writer.alive = true;
        writer.role = WriteRole::Writable;
        writer.epoch = 1;
        let mut follower = Node::dead();
        follower.alive = true;
        Self {
            lease: Some(0),
            nodes: [writer, follower],
            log: [Frame::default(); MAX + 1],
            tip: 0,
            durable: 0,
            cp: 0,
            recycled: 0,
            acked: 0,
            next_epoch: 2,
            power_losses: 0,
            policy,
            limit,
            required,
        }
    }

    /// Bytes the log holds through frame `k`.
    fn bytes(&self, k: u8) -> u8 {
        self.log[1..=usize::from(k)].iter().map(|f| f.size).sum()
    }

    /// The frame count whose end is exactly byte `offset`, if any.
    fn boundary(&self, offset: u8) -> Option<u8> {
        (0..=self.tip).find(|k| self.bytes(*k) == offset)
    }

    /// The last frame a follower may apply.
    fn visible(&self) -> u8 {
        match self.limit {
            ApplyLimit::Tip => self.tip,
            ApplyLimit::Durable => self.durable,
        }
    }

    /// What a poll of node `n` concludes, as `follow_walk` does: the
    /// segment shrank under the cursor, or the segment the cursor needs
    /// was recycled, or the record at the cursor is not the next lsn, is a
    /// gap; a cursor that lands inside a frame reads as a torn tail and
    /// idles; a clean record is applied.
    fn poll_outcome(&self, n: usize, reach: u8) -> Poll {
        let node = &self.nodes[n];
        if self.bytes(self.tip) < node.offset || node.applied < self.recycled {
            return Poll::Gap;
        }
        match self.boundary(node.offset) {
            None => Poll::Idle,
            Some(k) if k >= reach => Poll::Idle,
            Some(k) if k != node.applied => Poll::Gap,
            Some(_) => Poll::Apply,
        }
    }

    fn apply_one(&mut self, n: usize) {
        let next = self.nodes[n].applied + 1;
        let frame = self.log[usize::from(next)];
        let node = &mut self.nodes[n];
        node.applied = next;
        node.graph[usize::from(next)] = frame.epoch;
        node.offset += frame.size;
    }

    /// Load the checkpoint and the surviving log tail beside the old graph.
    fn reload(&mut self, n: usize, reach: u8) {
        let log = self.log;
        let tip = reach;
        let offset = self.bytes(tip);
        let node = &mut self.nodes[n];
        node.applied = tip;
        node.offset = offset;
        node.graph = [0; MAX + 1];
        for (slot, frame) in node
            .graph
            .iter_mut()
            .zip(log)
            .take(usize::from(tip) + 1)
            .skip(1)
        {
            *slot = frame.epoch;
        }
        node.failed = false;
    }

    fn fresh_epoch(&mut self) -> Result<u8, Disabled> {
        if self.next_epoch > MAX_EPOCH {
            return Err(Disabled);
        }
        self.next_epoch += 1;
        Ok(self.next_epoch - 1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Poll {
    Idle,
    Apply,
    Gap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Event {
    Append(usize, u8),
    Sync,
    Ack,
    Checkpoint,
    Recycle,
    Poll(usize),
    Promote(usize),
    BeginDemote(usize),
    CompleteDemote(usize),
    Kill9(usize),
    PowerLoss,
    StorageFault,
    RestartFollower(usize),
    RestartWriter(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Effect {
    Applied,
    Reloaded,
    Yielded,
    Promoted,
}

impl Machine for Handoff {
    type Event = Event;
    type Output = Effect;

    fn step(&mut self, event: Event, out: &mut Vec<Effect>) -> Result<(), Disabled> {
        match event {
            Event::Append(n, size) => {
                if !self.nodes[n].is_writer()
                    || self.nodes[n].role != WriteRole::Writable
                    || usize::from(self.tip) >= MAX
                {
                    return Err(Disabled);
                }
                self.tip += 1;
                let epoch = self.nodes[n].epoch;
                self.log[usize::from(self.tip)] = Frame { epoch, size };
                let tip = self.tip;
                let offset = self.bytes(tip);
                let node = &mut self.nodes[n];
                node.applied = tip;
                node.graph[usize::from(tip)] = epoch;
                node.offset = offset;
            }
            Event::Sync => {
                if self.lease.is_none() || self.durable == self.tip {
                    return Err(Disabled);
                }
                self.durable = self.tip;
            }
            Event::Ack => {
                if self.lease.is_none() || self.acked == self.durable {
                    return Err(Disabled);
                }
                self.acked = self.durable;
            }
            Event::Checkpoint => {
                if self.lease.is_none() || self.cp == self.durable {
                    return Err(Disabled);
                }
                self.cp = self.durable;
            }
            Event::Recycle => {
                if self.recycled == self.cp {
                    return Err(Disabled);
                }
                self.recycled = self.cp;
            }
            Event::Poll(n) => {
                let node = &self.nodes[n];
                if !node.alive || node.role != WriteRole::ReadOnly || node.failed {
                    return Err(Disabled);
                }
                match self.poll_outcome(n, self.visible()) {
                    Poll::Idle => return Err(Disabled),
                    Poll::Apply => {
                        self.apply_one(n);
                        out.push(Effect::Applied);
                    }
                    Poll::Gap => match self.policy {
                        GapPolicy::Reload => {
                            self.reload(n, self.visible());
                            out.push(Effect::Reloaded);
                        }
                        GapPolicy::Yield => {
                            self.nodes[n].failed = true;
                            out.push(Effect::Yielded);
                        }
                    },
                }
            }
            Event::Promote(n) => {
                let node = &self.nodes[n];
                if !node.alive
                    || node.failed
                    || self.lease.is_some()
                    || node.role.try_promote().is_err()
                {
                    return Err(Disabled);
                }
                // Lease first, then catch up to idle (`adopt_writer`). Work
                // on a copy: a refused step must leave the machine as it was.
                let mut next = self.clone();
                loop {
                    // The lease is held, so no writer appends: the catch-up
                    // reaches the end of the file, durable or not.
                    match next.poll_outcome(n, next.tip) {
                        Poll::Idle => break,
                        Poll::Apply => next.apply_one(n),
                        Poll::Gap => match next.policy {
                            GapPolicy::Reload => next.reload(n, next.tip),
                            GapPolicy::Yield => {
                                next.nodes[n].failed = true;
                                out.push(Effect::Yielded);
                                *self = next;
                                return Ok(());
                            }
                        },
                    }
                }
                // `wal.lsn != applied` refuses the promote and leaves the
                // follower a follower; the catch-up it did stays.
                if next.nodes[n].applied != next.tip {
                    if next == *self {
                        return Err(Disabled);
                    }
                    *self = next;
                    return Ok(());
                }
                let epoch = next.fresh_epoch()?;
                if next.limit == ApplyLimit::Durable {
                    // The design: the new writer syncs the tail it adopted
                    // before it admits a write.
                    next.durable = next.tip;
                }
                next.lease = Some(n);
                next.nodes[n].role = WriteRole::Writable;
                next.nodes[n].epoch = epoch;
                *self = next;
                out.push(Effect::Promoted);
            }
            Event::BeginDemote(n) => {
                let node = &self.nodes[n];
                if !node.alive {
                    return Err(Disabled);
                }
                let Ok(next) = node.role.try_begin_drain() else {
                    return Err(Disabled);
                };
                self.nodes[n].role = next;
            }
            Event::CompleteDemote(n) => {
                let node = &self.nodes[n];
                if !node.alive {
                    return Err(Disabled);
                }
                let Ok(next) = node.role.try_complete_drain() else {
                    return Err(Disabled);
                };
                // The drain's full checkpoint, then the lease is released.
                self.durable = self.tip;
                self.cp = self.durable;
                self.lease = None;
                self.nodes[n].role = next;
                self.nodes[n].epoch = 0;
            }
            Event::Kill9(n) => {
                if !self.nodes[n].alive {
                    return Err(Disabled);
                }
                if self.lease == Some(n) {
                    self.lease = None;
                }
                self.nodes[n] = Node::dead();
            }
            Event::PowerLoss => {
                if self.power_losses > 0 || self.tip == self.durable {
                    return Err(Disabled);
                }
                self.power_losses += 1;
                self.lease = None;
                for node in &mut self.nodes {
                    *node = Node::dead();
                }
                for frame in &mut self.log[usize::from(self.durable) + 1..] {
                    *frame = Frame::default();
                }
                self.tip = self.durable;
            }
            Event::StorageFault => {
                // A storage-level fault that drops the unsynced pages and
                // takes only the writer with it (the lazyfs `clear-cache`
                // then `docker kill` of the writer's container): a follower
                // outside the fault survives and reads the shortened log.
                let Some(writer) = self.lease else {
                    return Err(Disabled);
                };
                if self.power_losses > 0 || self.tip == self.durable {
                    return Err(Disabled);
                }
                self.power_losses += 1;
                self.lease = None;
                self.nodes[writer] = Node::dead();
                for frame in &mut self.log[usize::from(self.durable) + 1..] {
                    *frame = Frame::default();
                }
                self.tip = self.durable;
            }
            Event::RestartFollower(n) => {
                if self.nodes[n].alive {
                    return Err(Disabled);
                }
                self.nodes[n] = Node::dead();
                self.nodes[n].alive = true;
                self.reload(n, self.visible());
            }
            Event::RestartWriter(n) => {
                if self.nodes[n].alive || self.lease.is_some() {
                    return Err(Disabled);
                }
                let epoch = self.fresh_epoch()?;
                self.nodes[n] = Node::dead();
                self.nodes[n].alive = true;
                self.nodes[n].role = WriteRole::Writable;
                self.nodes[n].epoch = epoch;
                self.reload(n, self.tip);
                self.lease = Some(n);
            }
        }
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        for (n, node) in self.nodes.iter().enumerate() {
            if node.is_writer() != (self.lease == Some(n)) {
                return Err("LeaseHeldIffLiveWriterOrDraining");
            }
            if node.is_writer() && node.applied != self.tip {
                return Err("WriterAppliedEqualsTip");
            }
        }
        if !(self.recycled <= self.cp && self.cp <= self.durable && self.durable <= self.tip) {
            return Err("LogPrefixOrder");
        }
        if self.acked > self.durable
            || self.log[1..=usize::from(self.acked)]
                .iter()
                .any(|f| f.epoch == 0)
        {
            return Err("AckedWritesDurableAndPresent");
        }
        if self.required {
            for node in self
                .nodes
                .iter()
                .filter(|node| node.alive && !node.is_writer())
            {
                if self.limit == ApplyLimit::Durable && node.applied > self.durable {
                    return Err("FollowerNeverAheadOfDurable");
                }
            }
            for node in self.nodes.iter().filter(|node| node.is_writer()) {
                let held = &node.graph[1..=usize::from(node.applied)];
                let logged = self.log[1..=usize::from(node.applied)]
                    .iter()
                    .map(|f| f.epoch);
                if held.iter().copied().ne(logged) {
                    return Err("PromotedGraphMatchesLog");
                }
            }
        }
        Ok(())
    }
}

impl Explore for Handoff {
    fn events(&self, out: &mut Vec<Event>) {
        for n in 0..NODES {
            out.extend([
                Event::Append(n, 1),
                Event::Append(n, 2),
                Event::Poll(n),
                Event::Promote(n),
                Event::BeginDemote(n),
                Event::CompleteDemote(n),
                Event::Kill9(n),
                Event::RestartFollower(n),
                Event::RestartWriter(n),
            ]);
        }
        out.extend([
            Event::Sync,
            Event::Ack,
            Event::Checkpoint,
            Event::Recycle,
            Event::PowerLoss,
            Event::StorageFault,
        ]);
    }

    fn transition(&self, event: &Event, next: &Self, _out: &[Effect]) -> Result<(), &'static str> {
        // A process's view only grows while it lives; a kill or a restart
        // ends the view, and `FollowerNeverAheadOfDurable` bounds the next.
        let ends_a_view = matches!(
            event,
            Event::Kill9(_)
                | Event::PowerLoss
                | Event::StorageFault
                | Event::RestartFollower(_)
                | Event::RestartWriter(_)
        );
        if self.required && !ends_a_view {
            for (before, after) in self.nodes.iter().zip(&next.nodes) {
                if before.alive && after.alive && after.applied < before.applied {
                    return Err("MonotonicReads");
                }
            }
        }
        Ok(())
    }

    fn quiet(&self) -> Result<(), &'static str> {
        Ok(())
    }
}

fn model(policy: GapPolicy, limit: ApplyLimit, required: bool) -> Handoff {
    Handoff::new(policy, limit, required)
}

/// The safety every design must hold, whatever a follower may apply: one
/// lease holder, a writer applied to the tip, an ordered log, and acked
/// frames present. Checked for today's code and for the owner's design.
#[test]
fn handoff_safety_holds_for_every_gap_policy_and_apply_limit() {
    for limit in [ApplyLimit::Tip, ApplyLimit::Durable] {
        for policy in [GapPolicy::Reload, GapPolicy::Yield] {
            let init = model(policy, limit, false);
            let stats = kla::checker(init.clone())
                .exact()
                .max_states(40_000_000)
                .check()
                .unwrap();
            eprintln!(
                "handoff {limit:?}/{policy:?}: {} distinct states",
                stats.distinct
            );
            assert!(stats.distinct > 1_000);
            assert_witness(&init, "a follower promotes after a clean handoff", |s| {
                s.nodes[1].role == WriteRole::Writable && s.nodes[1].epoch > 1
            });
            assert_witness(
                &init,
                "a follower promotes after the writer was killed",
                |s| s.nodes[1].role == WriteRole::Writable && !s.nodes[0].alive,
            );
            if limit == ApplyLimit::Tip {
                assert_witness(
                    &init,
                    "a storage fault trims the log under a live follower",
                    |s| s.power_losses == 1 && s.nodes.iter().any(|n| n.alive && n.applied > s.tip),
                );
            } else {
                assert_witness(
                    &init,
                    "a storage fault leaves the live follower inside the log",
                    |s| s.power_losses == 1 && s.nodes[1].alive && s.nodes[1].applied > 0,
                );
            }
        }
    }
    let design = model(GapPolicy::Reload, ApplyLimit::Tip, false);
    assert_witness(
        &design,
        "a follower applies a frame the writer has not synced",
        |s| s.nodes[1].applied > s.durable,
    );
}

/// The owner's decision: a follower never shows a frame the writer has not
/// synced. With the follower applying only through the durable prefix,
/// monotonic reads and "a promoted writer holds only what the log holds"
/// are required invariants, and they hold under both gap policies.
#[test]
fn a_follower_that_applies_only_durable_frames_is_monotonic_and_promotes_safely() {
    for policy in [GapPolicy::Reload, GapPolicy::Yield] {
        let stats = kla::checker(model(policy, ApplyLimit::Durable, true))
            .exact()
            .max_states(40_000_000)
            .check()
            .unwrap();
        eprintln!(
            "required, durable {policy:?}: {} distinct states",
            stats.distinct
        );
    }
}

/// Today's code (a follower applies whatever the file holds) violates both
/// required invariants. The shortest counterexamples are the evidence; each
/// test keeps failing as long as the code does, and fails the other way,
/// loudly, once it is fixed: then the rule moves into the durable run above.
fn todays_violation(rule: &'static str, policy: GapPolicy) -> Vec<Event> {
    let err = kla::checker(model(policy, ApplyLimit::Tip, true))
        .exact()
        .max_states(40_000_000)
        .check()
        .err()
        .unwrap_or_else(|| panic!("{rule} no longer fails: the follower was fixed"));
    let kla::Error::Violation(violation) = err else {
        panic!("the search outgrew its bound");
    };
    eprintln!("{violation:?}");
    assert_eq!(violation.rule, rule);
    violation.trace.events.clone()
}

/// A storage fault (the unsynced pages dropped, the writer killed) under a
/// live follower that had applied the unsynced frame: the follower finds the
/// segment shorter than its cursor, reloads, and its view goes backwards.
#[test]
fn a_follower_that_applies_unsynced_frames_reads_backwards_after_a_trim() {
    let events = todays_violation("MonotonicReads", GapPolicy::Reload);
    assert!(events.contains(&Event::StorageFault), "{events:?}");
    assert!(events.contains(&Event::Poll(1)), "{events:?}");
}

/// The same follower, delayed past the trim and the restarted writer's
/// regrowth of the log: it finds the segment no shorter than its cursor and
/// the next record's lsn as expected, never notices the frame it holds is
/// not the frame in the log, and promotes with a graph that differs from
/// it. Gap detection looks at length and lsn, never at content.
#[test]
fn a_delayed_follower_promotes_over_a_regrown_log() {
    let events = todays_violation("PromotedGraphMatchesLog", GapPolicy::Yield);
    assert!(events.contains(&Event::StorageFault), "{events:?}");
    assert!(events.contains(&Event::Promote(1)), "{events:?}");
}
