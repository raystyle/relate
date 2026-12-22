use super::*;
use kla::{Disabled, Explore, Fair, Machine, Property};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum PoolSnapshot {
    Open { count: usize, charged: usize },
    NonNumeric,
    Parked,
    FinishedValues(usize),
    FinishedNonNumeric,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PoolEvent {
    OfferNum,
    OfferNonNumeric,
    Park,
    Settle,
    Finish,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PoolModel {
    cap: usize,
    snapshot: PoolSnapshot,
}

impl PoolModel {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            snapshot: Self::snapshot_of(&PoolState::default()),
        }
    }

    fn snapshot_of(state: &PoolState) -> PoolSnapshot {
        match state {
            PoolState::Open { sample, charged } => PoolSnapshot::Open {
                count: sample.len(),
                charged: *charged,
            },
            PoolState::NonNumeric => PoolSnapshot::NonNumeric,
            PoolState::Parked => PoolSnapshot::Parked,
        }
    }

    fn materialize(&self) -> Option<PoolState> {
        match self.snapshot {
            PoolSnapshot::Open { count, charged } => {
                let mut state = PoolState::default();
                for i in 0..count {
                    state.offer_value(&Value::Int(i as i64));
                    if i + 1 == charged {
                        let _ = state.settle_with(|_, _| Ok(()));
                    }
                }
                Some(state)
            }
            PoolSnapshot::NonNumeric => Some(PoolState::NonNumeric),
            PoolSnapshot::Parked => Some(PoolState::Parked),
            PoolSnapshot::FinishedValues(_) | PoolSnapshot::FinishedNonNumeric => None,
        }
    }

    fn is_finished(&self) -> bool {
        self.materialize().is_none()
    }
}

impl Machine for PoolModel {
    type Event = PoolEvent;
    type Output = ();

    fn step(
        &mut self,
        event: Self::Event,
        _out: &mut Vec<Self::Output>,
    ) -> std::result::Result<(), Disabled> {
        let Some(mut real) = self.materialize() else {
            return Err(Disabled);
        };
        match event {
            PoolEvent::OfferNum => {
                if matches!(self.snapshot, PoolSnapshot::Open { count, .. } if count >= self.cap) {
                    return Err(Disabled);
                }
                real.offer_value(&Value::Int(1));
                self.snapshot = Self::snapshot_of(&real);
            }
            PoolEvent::OfferNonNumeric => {
                real.offer_value(&Value::String("bad".into()));
                self.snapshot = Self::snapshot_of(&real);
            }
            PoolEvent::Park => {
                real.park();
                self.snapshot = Self::snapshot_of(&real);
            }
            PoolEvent::Settle => {
                let _ = real.settle_with(|_, _| Ok(()));
                self.snapshot = Self::snapshot_of(&real);
            }
            PoolEvent::Finish => {
                self.snapshot = match real.finish() {
                    SortedPool::Values(v) => PoolSnapshot::FinishedValues(v.len()),
                    SortedPool::NonNumeric => PoolSnapshot::FinishedNonNumeric,
                };
            }
        }
        Ok(())
    }

    fn invariant(&self) -> std::result::Result<(), &'static str> {
        if let PoolSnapshot::Open { count, charged } = self.snapshot {
            if charged > count || count > self.cap {
                return Err("ChargeOrCountOutOfBounds");
            }
        }
        Ok(())
    }
}

impl Explore for PoolModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        match self.snapshot {
            PoolSnapshot::Open { count, charged } => {
                out.push(PoolEvent::OfferNonNumeric);
                out.push(PoolEvent::Park);
                out.push(PoolEvent::Finish);
                if count < self.cap {
                    out.push(PoolEvent::OfferNum);
                }
                if count > charged {
                    out.push(PoolEvent::Settle);
                }
            }
            PoolSnapshot::NonNumeric | PoolSnapshot::Parked => {
                out.push(PoolEvent::OfferNum);
                out.push(PoolEvent::Park);
                out.push(PoolEvent::Settle);
                out.push(PoolEvent::Finish);
            }
            PoolSnapshot::FinishedValues(_) | PoolSnapshot::FinishedNonNumeric => {}
        }
    }

    fn transition(
        &self,
        _event: &Self::Event,
        next: &Self,
        _out: &[Self::Output],
    ) -> std::result::Result<(), &'static str> {
        if matches!(self.snapshot, PoolSnapshot::NonNumeric)
            && !matches!(
                next.snapshot,
                PoolSnapshot::NonNumeric | PoolSnapshot::FinishedNonNumeric
            )
        {
            return Err("NonNumericCorrupted");
        }
        if matches!(self.snapshot, PoolSnapshot::Parked)
            && !matches!(
                next.snapshot,
                PoolSnapshot::Parked | PoolSnapshot::FinishedValues(0)
            )
        {
            return Err("ParkedCorrupted");
        }
        Ok(())
    }

    fn quiet(&self) -> std::result::Result<(), &'static str> {
        if self.is_finished() {
            Ok(())
        } else {
            Err("UnexpectedDeadlock")
        }
    }
}

impl Fair for PoolModel {
    type Class = PoolEvent;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        Some(*event)
    }

    fn strong(_class: &Self::Class) -> bool {
        false
    }
}

#[test]
fn kla_pool_state_safety_reachability_and_liveness() {
    let props = [
        Property::eventually("EventuallyFinished", |m: &PoolModel| m.is_finished()),
        Property::settles("FinishedSettles", |m: &PoolModel| m.is_finished()),
    ];

    let init = PoolModel::new(3);
    let stats = kla::checker(init.clone()).exact().check().unwrap();
    assert!(stats.distinct > 10);
    kla::checker(init.clone()).exact().live(&props).unwrap();

    assert!(kla::checker(init.clone())
        .exact()
        .find(|m, _| matches!(m.snapshot, PoolSnapshot::FinishedNonNumeric))
        .unwrap()
        .is_some());
    assert!(kla::checker(init)
        .exact()
        .find(|m, _| matches!(m.snapshot, PoolSnapshot::Parked))
        .unwrap()
        .is_some());
}

#[test]
fn pool_state_park_is_ignored_once_non_numeric() {
    let mut pool = PoolState::default();
    pool.offer_value(&Value::Int(4));
    assert_eq!(pool.held(), 1);
    pool.offer_value(&Value::String("x".into()));
    assert_eq!(pool.held(), 0);
    pool.park();
    assert!(matches!(pool.finish(), SortedPool::NonNumeric));
}
