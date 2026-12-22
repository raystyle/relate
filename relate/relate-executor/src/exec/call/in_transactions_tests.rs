use kla::{Disabled, Explore, Fair, Machine, Property};

use super::{BatchTransition, TxPhase};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ErrorPolicy {
    Fail,
    Continue,
    Break,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum TxEvent {
    NextOkBatch { out_rows: u8 },
    NextHandledErr { out_rows: u8 },
    NextFatalErr,
    NextOptionErr,
    NextDrainErr,
    PullAfterDone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TxOut {
    Row,
    Eof,
    Err,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BatchPosition {
    First,
    Running(usize),
}

impl BatchPosition {
    fn next_batch_index(self) -> usize {
        match self {
            Self::First => 1,
            Self::Running(index) => index + 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TxModel {
    phase: TxPhase<u8, ()>,
    remaining_input: u8,
    batch_size: u8,
    policy: ErrorPolicy,
    batches_run: u8,
    extra_pulls_after_done: u8,
    had_error: bool,
}

impl TxModel {
    fn new(remaining_input: u8, batch_size: u8, policy: ErrorPolicy) -> Self {
        Self {
            phase: TxPhase::Unstarted,
            remaining_input,
            batch_size,
            policy,
            batches_run: 0,
            extra_pulls_after_done: 0,
            had_error: false,
        }
    }

    fn is_done(&self) -> bool {
        matches!(self.phase, TxPhase::Done)
    }

    fn has_pending_rows(&self) -> bool {
        matches!(
            self.phase,
            TxPhase::Running {
                pending: Some(n),
                ..
            } | TxPhase::Breaking {
                pending: Some(n),
                ..
            } if n > 0
        )
    }

    fn consume_batch(&mut self) {
        let take = self.batch_size.min(self.remaining_input);
        self.remaining_input -= take;
        self.batches_run += 1;
    }

    fn push_batch_events(&self, out: &mut Vec<TxEvent>) {
        out.extend([
            TxEvent::NextOkBatch { out_rows: 0 },
            TxEvent::NextOkBatch { out_rows: 1 },
            TxEvent::NextHandledErr { out_rows: 1 },
            TxEvent::NextFatalErr,
        ]);
    }

    fn finish_exhausted(&mut self, event: TxEvent, out: &mut Vec<TxOut>) -> Result<(), Disabled> {
        if event != (TxEvent::NextOkBatch { out_rows: 0 }) {
            return Err(Disabled);
        }
        self.phase = TxPhase::Done;
        out.push(TxOut::Eof);
        Ok(())
    }

    fn step_batch_event(
        &mut self,
        event: TxEvent,
        position: BatchPosition,
        out: &mut Vec<TxOut>,
    ) -> Result<(), Disabled> {
        if self.remaining_input == 0 {
            return self.finish_exhausted(event, out);
        }
        let next_batch_index = position.next_batch_index();
        match event {
            TxEvent::NextOptionErr => match position {
                BatchPosition::First => {
                    self.remaining_input -= 1;
                    self.phase = TxPhase::Done;
                    self.had_error = true;
                    out.push(TxOut::Err);
                    Ok(())
                }
                BatchPosition::Running(_) => Err(Disabled),
            },
            TxEvent::NextOkBatch { out_rows } => {
                self.consume_batch();
                let pending = (out_rows > 0).then_some(out_rows);
                self.phase = TxPhase::after_batch(
                    usize::from(self.batch_size),
                    7,
                    next_batch_index,
                    BatchTransition::Continue(pending),
                );
                out.push(TxOut::Row);
                Ok(())
            }
            TxEvent::NextHandledErr { out_rows } => {
                self.consume_batch();
                let pending = (out_rows > 0).then_some(out_rows);
                let step = match self.policy {
                    ErrorPolicy::Fail => {
                        self.phase = TxPhase::Done;
                        self.had_error = true;
                        out.push(TxOut::Err);
                        return Ok(());
                    }
                    ErrorPolicy::Continue => BatchTransition::Continue(pending),
                    ErrorPolicy::Break => BatchTransition::Break { pending, drain: () },
                };
                self.phase =
                    TxPhase::after_batch(usize::from(self.batch_size), 7, next_batch_index, step);
                out.push(TxOut::Row);
                Ok(())
            }
            TxEvent::NextFatalErr => {
                self.consume_batch();
                self.phase = TxPhase::Done;
                self.had_error = true;
                out.push(TxOut::Err);
                Ok(())
            }
            TxEvent::NextDrainErr | TxEvent::PullAfterDone => Err(Disabled),
        }
    }
}

impl Machine for TxModel {
    type Event = TxEvent;
    type Output = TxOut;

    fn step(&mut self, event: Self::Event, out: &mut Vec<Self::Output>) -> Result<(), Disabled> {
        if let Some(()) = self.phase.next_pending_row(|rem| {
            if *rem > 0 {
                *rem -= 1;
                Some(())
            } else {
                None
            }
        }) {
            if event != (TxEvent::NextOkBatch { out_rows: 1 }) {
                return Err(Disabled);
            }
            out.push(TxOut::Row);
            return Ok(());
        }

        match self.phase {
            TxPhase::Done => {
                if event != TxEvent::PullAfterDone || self.extra_pulls_after_done >= 1 {
                    return Err(Disabled);
                }
                self.extra_pulls_after_done += 1;
                out.push(TxOut::Eof);
                Ok(())
            }
            TxPhase::Unstarted => self.step_batch_event(event, BatchPosition::First, out),
            TxPhase::Running { batch_index, .. } => {
                self.step_batch_event(event, BatchPosition::Running(batch_index), out)
            }
            TxPhase::Breaking { .. } => {
                if self.remaining_input == 0 {
                    return self.finish_exhausted(event, out);
                }
                match event {
                    TxEvent::NextOkBatch { out_rows: 1 } => {
                        let take = self.remaining_input.min(2);
                        self.remaining_input -= take;
                        self.phase = TxPhase::Breaking {
                            pending: Some(take),
                            drain: (),
                        };
                        out.push(TxOut::Row);
                        Ok(())
                    }
                    TxEvent::NextDrainErr => {
                        self.phase = TxPhase::Done;
                        self.had_error = true;
                        out.push(TxOut::Err);
                        Ok(())
                    }
                    _ => Err(Disabled),
                }
            }
        }
    }

    fn invariant(&self) -> Result<(), &'static str> {
        match &self.phase {
            TxPhase::Unstarted => {
                if self.batches_run != 0 {
                    return Err("UnstartedWithBatchesRun");
                }
            }
            TxPhase::Running {
                batch_size,
                batch_index,
                ..
            } => {
                if *batch_size == 0 || *batch_index == 0 {
                    return Err("InvalidRunningCounters");
                }
                if *batch_index != usize::from(self.batches_run) {
                    return Err("BatchIndexDrift");
                }
            }
            TxPhase::Breaking { .. } => {
                if self.batches_run == 0 {
                    return Err("BreakingBeforeFirstBatch");
                }
                if self.policy != ErrorPolicy::Break {
                    return Err("BreakingUnderNonBreakPolicy");
                }
            }
            TxPhase::Done => {}
        }
        Ok(())
    }
}

impl Explore for TxModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        if self.is_done() {
            out.push(TxEvent::PullAfterDone);
            return;
        }
        if self.has_pending_rows() {
            out.push(TxEvent::NextOkBatch { out_rows: 1 });
            return;
        }
        if self.remaining_input == 0 {
            out.push(TxEvent::NextOkBatch { out_rows: 0 });
            return;
        }
        match self.phase {
            TxPhase::Unstarted => {
                self.push_batch_events(out);
                out.push(TxEvent::NextOptionErr);
            }
            TxPhase::Running { .. } => self.push_batch_events(out),
            TxPhase::Breaking { .. } => {
                out.push(TxEvent::NextOkBatch { out_rows: 1 });
                out.push(TxEvent::NextDrainErr);
            }
            TxPhase::Done => {}
        }
    }

    fn transition(
        &self,
        _event: &Self::Event,
        next: &Self,
        out: &[Self::Output],
    ) -> Result<(), &'static str> {
        if self.is_done() && !next.is_done() {
            return Err("LeftDoneState");
        }
        if matches!(self.phase, TxPhase::Breaking { .. })
            && matches!(next.phase, TxPhase::Running { .. } | TxPhase::Unstarted)
        {
            return Err("BreakingReturnedToRunning");
        }
        if out == [TxOut::Eof] && !next.is_done() {
            return Err("EofDidNotSetDone");
        }
        if out == [TxOut::Err] && !next.is_done() {
            return Err("ErrDidNotSetDone");
        }
        Ok(())
    }

    fn quiet(&self) -> Result<(), &'static str> {
        if self.is_done() && self.extra_pulls_after_done == 1 {
            Ok(())
        } else {
            Err("UnexpectedDeadlock")
        }
    }
}

impl Fair for TxModel {
    type Class = TxEvent;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        Some(*event)
    }

    fn strong(_class: &Self::Class) -> bool {
        false
    }
}

#[test]
fn kla_tx_phase_safety_reachability_and_liveness() {
    let props = [
        Property::eventually("EventuallyDone", |m: &TxModel| m.is_done()),
        Property::settles("DoneSettles", |m: &TxModel| m.is_done()),
        Property::steps_settle("DoneIsAbsorbing", |a: &TxModel, b: &TxModel| {
            !a.is_done() || b.is_done()
        }),
        Property::steps_settle(
            "BreakingNeverReturnsToRunning",
            |a: &TxModel, b: &TxModel| {
                !matches!(a.phase, TxPhase::Breaking { .. })
                    || matches!(b.phase, TxPhase::Breaking { .. } | TxPhase::Done)
            },
        ),
    ];

    for policy in [ErrorPolicy::Fail, ErrorPolicy::Continue, ErrorPolicy::Break] {
        let empty = TxModel::new(0, 2, policy);
        let stats = kla::checker(empty.clone()).exact().check().unwrap();
        assert!(stats.distinct >= 2);
        kla::checker(empty).exact().live(&props).unwrap();

        let multi = TxModel::new(4, 2, policy);
        let stats = kla::checker(multi.clone()).exact().check().unwrap();
        assert!(stats.distinct > 5);
        kla::checker(multi.clone()).exact().live(&props).unwrap();

        assert!(
            kla::checker(multi.clone())
                .exact()
                .find(|m, _| m.is_done() && !m.had_error && m.batches_run == 2)
                .unwrap()
                .is_some(),
            "clean multi-batch completion must be reachable"
        );
        assert!(
            kla::checker(multi.clone())
                .exact()
                .find(|m, _| m.is_done() && m.had_error && m.batches_run == 0)
                .unwrap()
                .is_some(),
            "first-row option error must reach Done"
        );
    }

    let brk = TxModel::new(5, 2, ErrorPolicy::Break);
    assert!(
        kla::checker(brk.clone())
            .exact()
            .find(|m, _| matches!(m.phase, TxPhase::Breaking { .. }) && m.batches_run == 1)
            .unwrap()
            .is_some(),
        "break on first batch must be reachable"
    );
    assert!(
        kla::checker(brk.clone())
            .exact()
            .find(|m, _| matches!(m.phase, TxPhase::Breaking { .. }) && m.batches_run == 2)
            .unwrap()
            .is_some(),
        "break on second batch must be reachable"
    );
    assert!(
        kla::checker(brk)
            .exact()
            .find(|m, _| {
                m.is_done() && !m.had_error && m.batches_run == 1 && m.remaining_input == 0
            })
            .unwrap()
            .is_some(),
        "break followed by full residual drain to Done must be reachable"
    );
}

#[test]
fn in_transactions_exhaustion_sets_done_and_does_not_repoll_input() {
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::rc::Rc;

    use relate_core::Value;

    use super::{InTransactionsRows, SubquerySpec};
    use crate::ctx::QueryCtx;
    use crate::exec::stream::RowStream;
    use crate::exec::test_support::exec_autocommit;
    use crate::graph::Graph;
    use crate::overlay::ExecGraph;
    use crate::row::Row;

    let graph = Graph::default();
    let res = exec_autocommit(
        &graph,
        "UNWIND [1, 2, 3] AS i CALL (i) { RETURN i * 10 AS v } IN TRANSACTIONS OF 2 ROWS RETURN v ORDER BY v",
    )
    .expect("in transactions query succeeds");
    assert_eq!(
        res.rows,
        vec![
            vec![Value::Int(10)],
            vec![Value::Int(20)],
            vec![Value::Int(30)],
        ]
    );

    let break_res = exec_autocommit(
        &graph,
        "UNWIND [1, 0, 2, 3] AS i CALL (i) { RETURN 10 / i AS q } IN TRANSACTIONS OF 1 ROW ON ERROR BREAK REPORT STATUS AS s RETURN i, q, s.started AS started, s.committed AS committed ORDER BY i",
    )
    .expect("on error break query succeeds");
    assert_eq!(break_res.rows.len(), 4);

    let view = ExecGraph::read(&graph);
    let params = BTreeMap::new();
    let query = relate_ir::Query {
        value_defs: Vec::new(),
        parts: Vec::new(),
        union_all: Vec::new(),
        next: None,
        authored_alias_calls: Vec::new(),
    };
    let scope = relate_ir::CallScope::Vars(Vec::new());
    let tx = relate_ir::InTransactions {
        batch_size: None,
        concurrency: relate_ir::Concurrency::Sequential,
        on_error: relate_ir::OnError::Fail,
        report_status: None,
        disjoint: relate_ir::DisjointBy::Absent,
    };
    let polls = Rc::new(Cell::new(0usize));
    let polls_ref = Rc::clone(&polls);
    let input = RowStream::emitting(std::iter::from_fn(move || {
        polls_ref.set(polls_ref.get() + 1);
        None::<relate_core::Result<Row>>
    }));
    let mut rows = InTransactionsRows {
        graph: &view,
        params: &params,
        qctx: QueryCtx::new(""),
        spec: SubquerySpec {
            query: &query,
            optional: false,
            scope: &scope,
            origin: &relate_ir::CallOrigin::Written,
            typed_imports: &[],
            braced_block: false,
        },
        batch_pass: false,
        tx: &tx,
        input,
        status_name: None,
        profile: None,
        phase: TxPhase::Unstarted,
    };
    assert!(rows.next().is_none());
    assert!(matches!(rows.phase, TxPhase::Done));
    assert_eq!(polls.get(), 1);
    assert!(rows.next().is_none());
    assert_eq!(
        polls.get(),
        1,
        "exhausted InTransactionsRows must not repoll input"
    );
}
