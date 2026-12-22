use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::*;

fn lock(on_panic: OnPanic) -> Arc<CancellableLock> {
    Arc::new(CancellableLock::new(on_panic))
}

#[test]
fn a_waiter_stops_on_its_cancellation() {
    let lock = lock(OnPanic::Release);
    let held = CancellableLock::acquire(Arc::clone(&lock), None).unwrap();
    let token = CancelToken::new();
    let waiter = {
        let lock = Arc::clone(&lock);
        let token = token.clone();
        std::thread::spawn(move || CancellableLock::acquire(lock, Some(&token)).map(drop))
    };
    token.cancel();
    assert!(matches!(waiter.join().unwrap(), Err(Error::Cancelled)));
    drop(held);
    assert!(!lock.is_held());
    drop(CancellableLock::acquire(&*lock, Some(&CancelToken::new())).unwrap());
}

/// A released lock wakes every waiter: a cancelled one that stops
/// cannot swallow the wakeup a waiter without a token needs.
#[test]
fn a_cancelled_waiter_never_swallows_a_blocking_waiters_wakeup() {
    for _ in 0..50 {
        let lock = lock(OnPanic::Release);
        let held = CancellableLock::acquire(Arc::clone(&lock), None).unwrap();
        let token = CancelToken::new();
        let cancelled = {
            let lock = Arc::clone(&lock);
            let token = token.clone();
            std::thread::spawn(move || CancellableLock::acquire(lock, Some(&token)).map(drop))
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let blocking = {
            let lock = Arc::clone(&lock);
            std::thread::spawn(move || {
                let acquired = CancellableLock::acquire(lock, None).map(drop);
                tx.send(acquired.is_ok()).unwrap();
            })
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while lock.parked_waiters() < 2 && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert_eq!(
            lock.parked_waiters(),
            2,
            "both waiters must be parked before the wakeup"
        );
        token.cancel();
        drop(held);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(10)),
            Ok(true),
            "the blocking waiter took the released lock"
        );
        blocking.join().unwrap();
        assert!(matches!(cancelled.join().unwrap(), Err(Error::Cancelled)));
    }
}

#[test]
fn a_released_lock_wakes_its_waiter() {
    let lock = lock(OnPanic::Release);
    let held = CancellableLock::acquire(Arc::clone(&lock), None).unwrap();
    let waiter = {
        let lock = Arc::clone(&lock);
        std::thread::spawn(move || CancellableLock::acquire(lock, None).map(drop))
    };
    drop(held);
    waiter.join().unwrap().unwrap();
    assert!(!lock.is_held());
}

#[test]
fn a_panicking_holder_releases_or_poisons_by_policy() {
    for (on_panic, refuses) in [(OnPanic::Release, false), (OnPanic::Poison, true)] {
        let lock = lock(on_panic);
        let holder = Arc::clone(&lock);
        let _ = std::thread::spawn(move || {
            let _held = CancellableLock::acquire(holder, None).unwrap();
            panic!("the holder panics");
        })
        .join()
        .expect_err("the holder thread must panic");
        assert!(!lock.is_held(), "{on_panic:?}: the panic released the lock");
        let next = CancellableLock::acquire(&*lock, Some(&CancelToken::new()));
        assert_eq!(next.is_err(), refuses, "{on_panic:?}");
    }
}

/// A guard a drop-time cleanup takes while its thread already unwinds
/// — a persist-on-drop checkpoint — finishes its work under the lock:
/// that unwinding started before the lock was held, so it poisons
/// nothing.
#[test]
fn a_guard_taken_while_unwinding_does_not_poison() {
    struct TakesOnDrop {
        lock: Arc<CancellableLock>,
        saw_panicking: Arc<AtomicBool>,
    }
    impl Drop for TakesOnDrop {
        fn drop(&mut self) {
            self.saw_panicking
                .store(std::thread::panicking(), Ordering::Release);
            drop(CancellableLock::acquire(&*self.lock, None).unwrap());
        }
    }
    let lock = lock(OnPanic::Poison);
    let saw_panicking = Arc::new(AtomicBool::new(false));
    let held = Arc::clone(&lock);
    let observed = Arc::clone(&saw_panicking);
    let _ = std::thread::spawn(move || {
        let _cleanup = TakesOnDrop {
            lock: held,
            saw_panicking: observed,
        };
        panic!("unwind through the cleanup");
    })
    .join()
    .expect_err("the cleanup thread must panic");
    assert!(saw_panicking.load(Ordering::Acquire));
    assert!(
        CancellableLock::acquire(&*lock, None).is_ok(),
        "the cleanup's guard poisoned nothing"
    );
}

#[test]
fn a_poisoned_state_mutex_still_grants_the_lock() {
    let lock = lock(OnPanic::Release);
    let poisoner = Arc::clone(&lock);
    let _ = std::thread::spawn(move || {
        let _state = poisoner.state.lock().unwrap();
        panic!("poison the state mutex");
    })
    .join()
    .expect_err("the poisoner thread must panic");
    assert!(lock.state.is_poisoned());
    let held = CancellableLock::acquire(&*lock, None).unwrap();
    assert!(lock.is_held());
    drop(held);
    assert!(!lock.is_held());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum WorkerPhase {
    Idle,
    Waiting { cancellable: bool },
    CancelledWaiting,
    Holding { taken_unwinding: bool },
    DoneOk,
    DoneCancelled,
    DonePoisoned,
}

impl WorkerPhase {
    fn is_done(self) -> bool {
        matches!(
            self,
            Self::DoneOk | Self::DoneCancelled | Self::DonePoisoned
        )
    }
}

const WORKERS: usize = 2;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct LockModel {
    lock: LockState,
    on_panic: OnPanic,
    workers: [WorkerPhase; WORKERS],
}

impl LockModel {
    fn new(on_panic: OnPanic) -> Self {
        Self {
            lock: LockState::Free,
            on_panic,
            workers: [WorkerPhase::Idle; WORKERS],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum LockEvent {
    Request { tid: usize, cancellable: bool },
    Cancel { tid: usize },
    Acquire { tid: usize, unwinding: bool },
    Release { tid: usize },
    PanicDrop { tid: usize },
}

impl kla::Machine for LockModel {
    type Event = LockEvent;
    type Output = ();

    fn step(
        &mut self,
        event: LockEvent,
        _out: &mut Vec<()>,
    ) -> std::result::Result<(), kla::Disabled> {
        use kla::Disabled;

        match event {
            LockEvent::Request { tid, cancellable } => match self.workers[tid] {
                WorkerPhase::Idle => {
                    self.workers[tid] = WorkerPhase::Waiting { cancellable };
                    Ok(())
                }
                _ => Err(Disabled),
            },
            LockEvent::Cancel { tid } => match self.workers[tid] {
                WorkerPhase::Waiting { cancellable: true } => {
                    self.workers[tid] = WorkerPhase::CancelledWaiting;
                    Ok(())
                }
                _ => Err(Disabled),
            },
            LockEvent::Acquire { tid, unwinding } => {
                let cancelled = match self.workers[tid] {
                    WorkerPhase::Waiting { .. } => false,
                    WorkerPhase::CancelledWaiting => true,
                    _ => return Err(Disabled),
                };
                if cancelled && unwinding {
                    return Err(Disabled);
                }
                match self.lock {
                    LockState::Poisoned => {
                        if unwinding {
                            return Err(Disabled);
                        }
                        self.workers[tid] = WorkerPhase::DonePoisoned;
                        Ok(())
                    }
                    LockState::Free => {
                        if cancelled {
                            self.workers[tid] = WorkerPhase::DoneCancelled;
                        } else {
                            self.lock.acquire();
                            self.workers[tid] = WorkerPhase::Holding {
                                taken_unwinding: unwinding,
                            };
                        }
                        Ok(())
                    }
                    LockState::Held => {
                        if cancelled {
                            self.workers[tid] = WorkerPhase::DoneCancelled;
                            Ok(())
                        } else {
                            Err(Disabled)
                        }
                    }
                }
            }
            LockEvent::Release { tid } => match self.workers[tid] {
                WorkerPhase::Holding { .. } => {
                    self.lock.release(false);
                    self.workers[tid] = WorkerPhase::DoneOk;
                    Ok(())
                }
                _ => Err(Disabled),
            },
            LockEvent::PanicDrop { tid } => match self.workers[tid] {
                WorkerPhase::Holding { taken_unwinding } => {
                    let poison = self.on_panic.poisons(true, taken_unwinding);
                    self.lock.release(poison);
                    self.workers[tid] = WorkerPhase::DoneOk;
                    Ok(())
                }
                _ => Err(Disabled),
            },
        }
    }

    fn invariant(&self) -> std::result::Result<(), &'static str> {
        let holders = self
            .workers
            .iter()
            .filter(|w| matches!(w, WorkerPhase::Holding { .. }))
            .count();
        if holders > 1 {
            return Err("MutualExclusionViolated");
        }
        if (holders == 1) != self.lock.is_held() {
            return Err("LockStateHolderMismatch");
        }
        Ok(())
    }
}

impl kla::Explore for LockModel {
    fn events(&self, out: &mut Vec<LockEvent>) {
        for tid in 0..WORKERS {
            out.extend([
                LockEvent::Request {
                    tid,
                    cancellable: false,
                },
                LockEvent::Request {
                    tid,
                    cancellable: true,
                },
                LockEvent::Cancel { tid },
                LockEvent::Acquire {
                    tid,
                    unwinding: false,
                },
                LockEvent::Acquire {
                    tid,
                    unwinding: true,
                },
                LockEvent::Release { tid },
                LockEvent::PanicDrop { tid },
            ]);
        }
    }

    fn transition(
        &self,
        _event: &LockEvent,
        next: &Self,
        _out: &[()],
    ) -> std::result::Result<(), &'static str> {
        if self.lock == LockState::Poisoned {
            if next.lock != LockState::Poisoned {
                return Err("PoisonedLockRecovered");
            }
            if next
                .workers
                .iter()
                .any(|w| matches!(w, WorkerPhase::Holding { .. }))
            {
                return Err("PoisonedLockReacquired");
            }
        }
        Ok(())
    }

    fn quiet(&self) -> std::result::Result<(), &'static str> {
        if self.workers.iter().all(|w| w.is_done()) && !self.lock.is_held() {
            Ok(())
        } else {
            Err("WaiterDeadlock")
        }
    }
}

impl kla::Fair for LockModel {
    type Class = LockEvent;

    fn fairness(&self, event: &LockEvent) -> Option<LockEvent> {
        match *event {
            LockEvent::Cancel { .. } | LockEvent::PanicDrop { .. } => None,
            fair_event => Some(fair_event),
        }
    }

    fn strong(_class: &LockEvent) -> bool {
        false
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CyclicLock(LockModel);

impl kla::Machine for CyclicLock {
    type Event = LockEvent;
    type Output = ();

    fn step(
        &mut self,
        event: LockEvent,
        out: &mut Vec<()>,
    ) -> std::result::Result<(), kla::Disabled> {
        self.0.step(event, out)?;
        if let LockEvent::Release { tid } = event {
            self.0.workers[tid] = WorkerPhase::Idle;
        }
        Ok(())
    }

    fn invariant(&self) -> std::result::Result<(), &'static str> {
        self.0.invariant()
    }
}

impl kla::Explore for CyclicLock {
    fn events(&self, out: &mut Vec<LockEvent>) {
        for tid in 0..WORKERS {
            out.extend([
                LockEvent::Request {
                    tid,
                    cancellable: false,
                },
                LockEvent::Acquire {
                    tid,
                    unwinding: false,
                },
                LockEvent::Release { tid },
            ]);
        }
    }
}

impl kla::Fair for CyclicLock {
    type Class = LockEvent;

    fn fairness(&self, event: &LockEvent) -> Option<LockEvent> {
        Some(*event)
    }

    fn strong(class: &LockEvent) -> bool {
        matches!(class, LockEvent::Acquire { .. })
    }
}

#[test]
fn kla_lock_state_machine_safety_reachability_and_liveness() {
    use kla::Property;

    for on_panic in [OnPanic::Poison, OnPanic::Release] {
        let init = LockModel::new(on_panic);
        let stats = kla::checker(init.clone()).exact().check().unwrap();
        assert!(stats.distinct > 10);

        let properties = [
            Property::eventually("AllWorkersFinish", |m: &LockModel| {
                m.workers.iter().all(|w| w.is_done())
            }),
            Property::leads_to(
                "HeldAlwaysReleases",
                |m: &LockModel| m.lock == LockState::Held,
                |m: &LockModel| m.lock != LockState::Held,
            ),
            Property::steps_settle("PoisonIsAbsorbing", |a: &LockModel, b: &LockModel| {
                a.lock != LockState::Poisoned || b.lock == LockState::Poisoned
            }),
        ];
        kla::checker(init).exact().live(&properties).unwrap();
    }

    let poison_init = LockModel::new(OnPanic::Poison);
    kla::checker(poison_init.clone())
        .exact()
        .find(|m, _| {
            m.lock == LockState::Poisoned && m.workers.contains(&WorkerPhase::DonePoisoned)
        })
        .unwrap()
        .expect("poisoned lock refusing waiter must be reachable");
    kla::checker(poison_init.clone())
        .exact()
        .find(|m, _| {
            m.workers.contains(&WorkerPhase::DoneCancelled)
                && m.workers.contains(&WorkerPhase::DoneOk)
        })
        .unwrap()
        .expect("cancelled waiter alongside completed holder must be reachable");
    kla::checker(poison_init)
        .exact()
        .find(|m, _| m.lock == LockState::Free && m.workers == [WorkerPhase::DoneOk; WORKERS])
        .unwrap()
        .expect("both workers completing without poisoning must be reachable");
}

#[test]
fn kla_lock_state_cyclic_free_held_free_liveness_under_wf_and_sf() {
    use kla::Property;

    let init = CyclicLock(LockModel::new(OnPanic::Release));
    let properties = [
        Property::leads_to(
            "FreeEventuallyHeld",
            |m: &CyclicLock| m.0.lock == LockState::Free,
            |m: &CyclicLock| m.0.lock == LockState::Held,
        ),
        Property::leads_to(
            "HeldEventuallyFree",
            |m: &CyclicLock| m.0.lock == LockState::Held,
            |m: &CyclicLock| m.0.lock == LockState::Free,
        ),
        Property::leads_to(
            "WaiterZeroAcquiresUnderSF",
            |m: &CyclicLock| matches!(m.0.workers[0], WorkerPhase::Waiting { .. }),
            |m: &CyclicLock| matches!(m.0.workers[0], WorkerPhase::Holding { .. }),
        ),
    ];
    kla::checker(init).exact().live(&properties).unwrap();
}
