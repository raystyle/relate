//! Exhaustive `kla` model checking (safety, reachability, liveness) for
//! `DeadWrites`, `CreateOnlyState`, and `CheckState`.

use std::collections::HashMap;
use std::sync::OnceLock;

use kla::{Disabled, Explore, Fair, Machine, Property};
use relate_ir::Clause;

use crate::clause_kind::CreateOnlyRole;
use crate::clauses_of;
use crate::dead_write::{DeadWrites, Stream};
use crate::optional_degree_count::CheckState;
use crate::plan::CreateOnlyState;

fn assert_witness<M: Explore + std::fmt::Debug>(
    init: &M,
    label: &str,
    found: impl Fn(&M) -> bool,
) -> kla::Trace<M> {
    kla::checker(init.clone())
        .find(|s, _| found(s))
        .unwrap()
        .unwrap_or_else(|| panic!("missing reachability witness: {label}"))
}

// ---------------------------------------------------------------------------
// DeadWrites stream lattice
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum DeadWriteEvent {
    DroppableWrite,
    MatchPlain,
    MatchConstFalse,
    OptionalMatch,
    PassThroughWithPlain,
    PassThroughWithConstFalse,
    ProjectingWith,
    CallConstFalse,
    CallOther,
    TransparentReturn,
    ResettingUnwind,
}

impl DeadWriteEvent {
    const CASES: &[(Self, &str, usize)] = &[
        (Self::DroppableWrite, "CREATE (:Z)", 0),
        (Self::MatchPlain, "MATCH (n) RETURN n", 0),
        (Self::MatchConstFalse, "MATCH (n) WHERE false RETURN n", 0),
        (Self::OptionalMatch, "OPTIONAL MATCH (n) RETURN n", 0),
        (Self::PassThroughWithPlain, "MATCH (n) WITH n RETURN n", 1),
        (
            Self::PassThroughWithConstFalse,
            "MATCH (n) WITH n WHERE false RETURN n",
            1,
        ),
        (Self::ProjectingWith, "MATCH (n) WITH n AS m RETURN m", 1),
        (
            Self::CallConstFalse,
            "CALL db.labels() YIELD label WHERE false RETURN label",
            0,
        ),
        (
            Self::CallOther,
            "CALL db.labels() YIELD label RETURN label",
            0,
        ),
        (Self::TransparentReturn, "RETURN 1", 0),
        (Self::ResettingUnwind, "UNWIND [1] AS x RETURN x", 0),
    ];

    fn clause(self) -> &'static Clause {
        static TABLE: OnceLock<HashMap<DeadWriteEvent, Clause>> = OnceLock::new();
        let table = TABLE.get_or_init(|| {
            Self::CASES
                .iter()
                .map(|&(event, cypher, idx)| {
                    let clause = clauses_of(cypher)
                        .into_iter()
                        .nth(idx)
                        .unwrap_or_else(|| panic!("clause {idx} of {cypher}"));
                    (event, clause)
                })
                .collect()
        });
        &table[&self]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct DeadWritesModel {
    tracker: DeadWrites,
    saw_dead_write: bool,
}

impl Machine for DeadWritesModel {
    type Event = DeadWriteEvent;
    type Output = bool;

    fn step(&mut self, event: Self::Event, out: &mut Vec<bool>) -> Result<(), Disabled> {
        let dropped = self.tracker.step(event.clause());
        self.saw_dead_write |= dropped;
        out.push(dropped);
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        if self.tracker == DeadWrites::Disabled && self.saw_dead_write {
            return Err("DisabledNeverDropsWrite");
        }
        if self.tracker == DeadWrites::Enabled(Stream::DeadAfterWrite) && !self.saw_dead_write {
            return Err("DeadAfterWriteRequiresPriorDeadWrite");
        }
        Ok(())
    }
}

impl Explore for DeadWritesModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        out.extend(DeadWriteEvent::CASES.iter().map(|&(event, _, _)| event));
    }

    fn transition(
        &self,
        event: &Self::Event,
        next: &Self,
        out: &[bool],
    ) -> Result<(), &'static str> {
        let &[dropped] = out else {
            return Err("SingleBoolOutput");
        };
        if !matches!(event, DeadWriteEvent::DroppableWrite) && dropped {
            return Err("NonWriteNeverDropped");
        }
        match self.tracker {
            DeadWrites::Disabled => {
                if dropped || next.tracker != DeadWrites::Disabled {
                    return Err("DisabledNeverDropsOrMutates");
                }
            }
            DeadWrites::Enabled(before) => {
                let DeadWrites::Enabled(after) = next.tracker else {
                    return Err("EnabledNeverBecomesDisabled");
                };
                match event {
                    DeadWriteEvent::DroppableWrite => match before {
                        Stream::Live { .. } => {
                            if dropped || after != before {
                                return Err("LiveWriteNotDropped");
                            }
                        }
                        Stream::Dead { .. } | Stream::DeadAfterWrite => {
                            if !dropped || after != Stream::DeadAfterWrite {
                                return Err("DeadWriteDroppedAndMarksAfterWrite");
                            }
                        }
                    },
                    DeadWriteEvent::MatchPlain => {
                        let expected = match before {
                            Stream::Live { optional } => Stream::Live { optional },
                            Stream::Dead { optional } => Stream::Dead { optional },
                            Stream::DeadAfterWrite => Stream::LIVE,
                        };
                        if after != expected {
                            return Err("MatchPlainTransition");
                        }
                    }
                    DeadWriteEvent::MatchConstFalse => {
                        let expected = match before {
                            Stream::Live { optional } | Stream::Dead { optional } => {
                                Stream::Dead { optional }
                            }
                            Stream::DeadAfterWrite => Stream::DEAD,
                        };
                        if after != expected {
                            return Err("MatchConstFalseTransition");
                        }
                    }
                    DeadWriteEvent::OptionalMatch => {
                        let expected = match before {
                            Stream::Live { .. } | Stream::DeadAfterWrite => {
                                Stream::Live { optional: true }
                            }
                            Stream::Dead { .. } => Stream::Dead { optional: true },
                        };
                        if after != expected {
                            return Err("OptionalMatchTransition");
                        }
                    }
                    DeadWriteEvent::PassThroughWithPlain => {
                        let expected = match before {
                            Stream::Dead { optional: false } => Stream::DEAD,
                            _ => Stream::LIVE,
                        };
                        if after != expected {
                            return Err("PassThroughWithPlainTransition");
                        }
                    }
                    DeadWriteEvent::PassThroughWithConstFalse => {
                        let expected = match before {
                            Stream::Live { optional: true } | Stream::Dead { optional: true } => {
                                Stream::LIVE
                            }
                            Stream::Live { optional: false }
                            | Stream::Dead { optional: false }
                            | Stream::DeadAfterWrite => Stream::DEAD,
                        };
                        if after != expected {
                            return Err("PassThroughWithConstFalseTransition");
                        }
                    }
                    DeadWriteEvent::CallConstFalse => {
                        if after != Stream::DEAD {
                            return Err("CallConstFalseEmptiesStream");
                        }
                    }
                    DeadWriteEvent::TransparentReturn => {
                        if after != before {
                            return Err("TransparentPreservesStream");
                        }
                    }
                    DeadWriteEvent::ProjectingWith
                    | DeadWriteEvent::CallOther
                    | DeadWriteEvent::ResettingUnwind => {
                        if after != Stream::LIVE {
                            return Err("ResettingClauseRestoresLive");
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum DeadWriteFairClass {
    RestartFromDeadAfterWrite,
    ResetFromDead,
}

impl Fair for DeadWritesModel {
    type Class = DeadWriteFairClass;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        match (self.tracker, event) {
            (DeadWrites::Enabled(Stream::DeadAfterWrite), DeadWriteEvent::MatchPlain) => {
                Some(DeadWriteFairClass::RestartFromDeadAfterWrite)
            }
            (DeadWrites::Enabled(Stream::Dead { .. }), DeadWriteEvent::ResettingUnwind) => {
                Some(DeadWriteFairClass::ResetFromDead)
            }
            _ => None,
        }
    }

    fn strong(_: &Self::Class) -> bool {
        true
    }
}

#[test]
fn kla_dead_writes_safety_reachability_and_liveness() {
    let disabled = DeadWritesModel {
        tracker: DeadWrites::disabled(),
        saw_dead_write: false,
    };
    let stats_disabled = kla::checker(disabled)
        .exact()
        .max_states(1_000)
        .check()
        .unwrap();
    assert_eq!(stats_disabled.distinct, 1);

    let enabled = DeadWritesModel {
        tracker: DeadWrites::enabled(),
        saw_dead_write: false,
    };
    let stats_enabled = kla::checker(enabled)
        .exact()
        .max_states(1_000)
        .check()
        .unwrap();
    assert_eq!(stats_enabled.distinct, 9);

    for (label, target) in [
        ("Live(false)", Stream::Live { optional: false }),
        ("Live(true)", Stream::Live { optional: true }),
        ("Dead(false)", Stream::Dead { optional: false }),
        ("Dead(true)", Stream::Dead { optional: true }),
        ("DeadAfterWrite", Stream::DeadAfterWrite),
    ] {
        assert_witness(&enabled, label, |s| {
            s.tracker == DeadWrites::Enabled(target)
        });
    }

    kla::checker(enabled)
        .exact()
        .max_states(1_000)
        .live(&[
            Property::leads_to(
                "DeadAfterWriteRestartsOnFairMatch",
                |s: &DeadWritesModel| s.tracker == DeadWrites::Enabled(Stream::DeadAfterWrite),
                |s: &DeadWritesModel| matches!(s.tracker, DeadWrites::Enabled(Stream::Live { .. })),
            ),
            Property::leads_to(
                "DeadRecoversOnFairReset",
                |s: &DeadWritesModel| matches!(s.tracker, DeadWrites::Enabled(Stream::Dead { .. })),
                |s: &DeadWritesModel| matches!(s.tracker, DeadWrites::Enabled(Stream::Live { .. })),
            ),
        ])
        .unwrap();
}

// ---------------------------------------------------------------------------
// CreateOnlyState lattice
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct CreateOnlyModel {
    state: CreateOnlyState,
    saw_create: bool,
    saw_refuse: bool,
}

impl Machine for CreateOnlyModel {
    type Event = CreateOnlyRole;
    type Output = ();

    fn step(&mut self, event: Self::Event, _: &mut Vec<()>) -> Result<(), Disabled> {
        self.state = self.state.step(event);
        match event {
            CreateOnlyRole::Create => self.saw_create = true,
            CreateOnlyRole::Refuse => self.saw_refuse = true,
            CreateOnlyRole::Neutral => {}
        }
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        if self.state.is_eligible() != (self.saw_create && !self.saw_refuse) {
            return Err("EligibilityMatchesHistory");
        }
        if (self.state == CreateOnlyState::Refused) != self.saw_refuse {
            return Err("RefusedMatchesHistory");
        }
        if (self.state == CreateOnlyState::NoneSeen) != (!self.saw_create && !self.saw_refuse) {
            return Err("NoneSeenMatchesHistory");
        }
        Ok(())
    }
}

impl Explore for CreateOnlyModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        out.extend([
            CreateOnlyRole::Create,
            CreateOnlyRole::Neutral,
            CreateOnlyRole::Refuse,
        ]);
    }

    fn transition(&self, event: &Self::Event, next: &Self, _: &[()]) -> Result<(), &'static str> {
        if self.state == CreateOnlyState::Refused && next.state != CreateOnlyState::Refused {
            return Err("RefusedIsAbsorbing");
        }
        if *event == CreateOnlyRole::Refuse && next.state != CreateOnlyState::Refused {
            return Err("RefuseRoleAlwaysRefuses");
        }
        if *event == CreateOnlyRole::Neutral && next.state != self.state {
            return Err("NeutralPreservesState");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CreateOnlyFairClass {
    SawCreate,
    SawRefuse,
}

impl Fair for CreateOnlyModel {
    type Class = CreateOnlyFairClass;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        match (self.state, event) {
            (CreateOnlyState::NoneSeen, CreateOnlyRole::Create) => {
                Some(CreateOnlyFairClass::SawCreate)
            }
            (CreateOnlyState::HasCreate, CreateOnlyRole::Refuse) => {
                Some(CreateOnlyFairClass::SawRefuse)
            }
            _ => None,
        }
    }

    fn strong(_: &Self::Class) -> bool {
        true
    }
}

#[test]
fn kla_create_only_state_safety_reachability_and_liveness() {
    let init = CreateOnlyModel {
        state: CreateOnlyState::NoneSeen,
        saw_create: false,
        saw_refuse: false,
    };
    let stats = kla::checker(init)
        .exact()
        .max_states(1_000)
        .check()
        .unwrap();
    assert_eq!(stats.distinct, 4);

    for (label, target) in [
        ("NoneSeen", CreateOnlyState::NoneSeen),
        ("HasCreate", CreateOnlyState::HasCreate),
        ("Refused", CreateOnlyState::Refused),
    ] {
        assert_witness(&init, label, |s| s.state == target);
    }

    kla::checker(init)
        .exact()
        .max_states(1_000)
        .live(&[
            Property::leads_to(
                "NoneSeenLeavesOnFairCreate",
                |s: &CreateOnlyModel| s.state == CreateOnlyState::NoneSeen,
                |s: &CreateOnlyModel| s.state != CreateOnlyState::NoneSeen,
            ),
            Property::leads_to(
                "HasCreateAbsorbsOnFairRefuse",
                |s: &CreateOnlyModel| s.state == CreateOnlyState::HasCreate,
                |s: &CreateOnlyModel| s.state == CreateOnlyState::Refused,
            ),
        ])
        .unwrap();
}

// ---------------------------------------------------------------------------
// CheckState lattice
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct CheckStateModel {
    state: CheckState,
    saw_count: bool,
    saw_rejected: bool,
}

fn check_rank(state: CheckState) -> u8 {
    match state {
        CheckState::Clean => 0,
        CheckState::FoundCount => 1,
        CheckState::Rejected => 2,
    }
}

impl Machine for CheckStateModel {
    type Event = CheckState;
    type Output = ();

    fn step(&mut self, event: Self::Event, _: &mut Vec<()>) -> Result<(), Disabled> {
        self.state = self.state.combine(event);
        match event {
            CheckState::FoundCount => self.saw_count = true,
            CheckState::Rejected => self.saw_rejected = true,
            CheckState::Clean => {}
        }
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        if self.state.is_rejected() != self.saw_rejected {
            return Err("RejectedMatchesHistory");
        }
        if (self.state == CheckState::FoundCount) != (self.saw_count && !self.saw_rejected) {
            return Err("FoundCountMatchesHistory");
        }
        if (self.state == CheckState::Clean) != (!self.saw_count && !self.saw_rejected) {
            return Err("CleanMatchesHistory");
        }
        Ok(())
    }
}

impl Explore for CheckStateModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        out.extend([
            CheckState::Clean,
            CheckState::FoundCount,
            CheckState::Rejected,
        ]);
    }

    fn transition(&self, event: &Self::Event, next: &Self, _: &[()]) -> Result<(), &'static str> {
        if check_rank(next.state) < check_rank(self.state) {
            return Err("CheckStateIsMonotone");
        }
        if *event == CheckState::Clean && next.state != self.state {
            return Err("CleanIsIdentity");
        }
        if self.state == CheckState::Rejected && next.state != CheckState::Rejected {
            return Err("RejectedIsAbsorbing");
        }
        if *event == CheckState::Rejected && next.state != CheckState::Rejected {
            return Err("RejectedInputAbsorbs");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CheckFairClass {
    FindCount,
    Reject,
}

impl Fair for CheckStateModel {
    type Class = CheckFairClass;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        match (self.state, event) {
            (CheckState::Clean, CheckState::FoundCount) => Some(CheckFairClass::FindCount),
            (CheckState::FoundCount, CheckState::Rejected) => Some(CheckFairClass::Reject),
            _ => None,
        }
    }

    fn strong(_: &Self::Class) -> bool {
        true
    }
}

#[test]
fn kla_check_state_safety_reachability_and_liveness() {
    let init = CheckStateModel {
        state: CheckState::Clean,
        saw_count: false,
        saw_rejected: false,
    };
    let stats = kla::checker(init)
        .exact()
        .max_states(1_000)
        .check()
        .unwrap();
    assert_eq!(stats.distinct, 4);

    for (label, target) in [
        ("Clean", CheckState::Clean),
        ("FoundCount", CheckState::FoundCount),
        ("Rejected", CheckState::Rejected),
    ] {
        assert_witness(&init, label, |s| s.state == target);
    }

    kla::checker(init)
        .exact()
        .max_states(1_000)
        .live(&[
            Property::leads_to(
                "CleanAdvancesOnFairCount",
                |s: &CheckStateModel| s.state == CheckState::Clean,
                |s: &CheckStateModel| s.state != CheckState::Clean,
            ),
            Property::leads_to(
                "FoundCountAbsorbsOnFairReject",
                |s: &CheckStateModel| s.state == CheckState::FoundCount,
                |s: &CheckStateModel| s.state == CheckState::Rejected,
            ),
        ])
        .unwrap();
}
