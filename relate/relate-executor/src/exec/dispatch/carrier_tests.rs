use kla::{Disabled, Explore, Fair, Machine, Property};

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum MockStream {
    Held,
    Live,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CarrierEvent {
    MatchPlain,
    MatchSinkProjected,
    MatchSinkLanded,
    MatchFolded,
    ProduceLive,
    WithMapping { downstream_limit: bool },
    WithBreaking,
    ReturnStreamed,
    NonProjection,
    SkipToBarrier,
    FinishLoop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CarrierOut {
    Streamed,
    Projected,
    Rejected,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[expect(clippy::struct_excessive_bools, reason = "predates the lint")]
struct CarrierModel {
    carrier: Carrier<MockStream, (), (), ()>,
    steps: u8,
    finished: bool,
    rejected_non_proj: bool,
    streamed_with_sink_proj: bool,
    return_fell_back_from_folded: bool,
    return_fell_back_from_landed: bool,
}

impl CarrierModel {
    fn new() -> Self {
        Self {
            carrier: Carrier::Stream(MockStream::Held),
            steps: 0,
            finished: false,
            rejected_non_proj: false,
            streamed_with_sink_proj: false,
            return_fell_back_from_folded: false,
            return_fell_back_from_landed: false,
        }
    }

    fn is_stream(&self) -> bool {
        matches!(self.carrier, Carrier::Stream(_))
    }
}

impl Machine for CarrierModel {
    type Event = CarrierEvent;
    type Output = CarrierOut;

    fn step(
        &mut self,
        event: Self::Event,
        out: &mut Vec<Self::Output>,
    ) -> std::result::Result<(), Disabled> {
        if self.finished {
            return Err(Disabled);
        }
        if event == CarrierEvent::FinishLoop {
            if !self.is_stream() {
                return Err(Disabled);
            }
            self.finished = true;
            out.push(CarrierOut::Done);
            return Ok(());
        }
        if self.steps >= 3 {
            return Err(Disabled);
        }
        self.steps += 1;
        let cur = self.carrier.clone();
        let produced = match event {
            CarrierEvent::MatchPlain | CarrierEvent::NonProjection => {
                Some(Carrier::Stream(MockStream::Held))
            }
            CarrierEvent::MatchSinkProjected => Some(Carrier::SinkProjected(())),
            CarrierEvent::MatchSinkLanded => Some(Carrier::SinkLanded(())),
            CarrierEvent::MatchFolded => Some(Carrier::Folded(())),
            CarrierEvent::ProduceLive => Some(Carrier::Stream(MockStream::Live)),
            CarrierEvent::WithMapping { .. }
            | CarrierEvent::WithBreaking
            | CarrierEvent::ReturnStreamed
            | CarrierEvent::SkipToBarrier
            | CarrierEvent::FinishLoop => None,
        };
        if let Some(next_carrier) = produced {
            if cur.into_stream().is_err() {
                self.rejected_non_proj = true;
                self.carrier = Carrier::Stream(MockStream::Held);
                self.finished = true;
                out.push(CarrierOut::Rejected);
                return Ok(());
            }
            self.carrier = next_carrier;
            out.push(CarrierOut::Streamed);
            return Ok(());
        }
        match event {
            CarrierEvent::WithMapping { downstream_limit } => {
                match cur.into_streaming_or_project(
                    StreamingProjection::MappingWith { downstream_limit },
                    |s| matches!(s, MockStream::Held),
                    |()| MockStream::Held,
                ) {
                    StreamOrProject::Stream { source, .. } => {
                        if matches!(source, RowSource::SinkProjected) {
                            self.streamed_with_sink_proj = true;
                        }
                        self.carrier = Carrier::Stream(MockStream::Live);
                        out.push(CarrierOut::Streamed);
                    }
                    StreamOrProject::Project(_) => {
                        self.carrier = Carrier::Stream(MockStream::Held);
                        out.push(CarrierOut::Projected);
                    }
                }
                Ok(())
            }
            CarrierEvent::WithBreaking => {
                match cur.into_streaming_or_project(
                    StreamingProjection::BreakingWith,
                    |s| matches!(s, MockStream::Held),
                    |()| MockStream::Held,
                ) {
                    StreamOrProject::Stream { .. } => {
                        unreachable!("breaking WITH never streams")
                    }
                    StreamOrProject::Project(_) => {
                        self.carrier = Carrier::Stream(MockStream::Held);
                        out.push(CarrierOut::Projected);
                    }
                }
                Ok(())
            }
            CarrierEvent::ReturnStreamed => {
                let was_folded = matches!(cur, Carrier::Folded(_));
                let was_landed = matches!(cur, Carrier::SinkLanded(_));
                match cur.into_streaming_or_project(
                    StreamingProjection::TerminalReturn,
                    |s| matches!(s, MockStream::Held),
                    |()| MockStream::Held,
                ) {
                    StreamOrProject::Stream { .. } => {
                        self.carrier = Carrier::Stream(MockStream::Held);
                        out.push(CarrierOut::Streamed);
                    }
                    StreamOrProject::Project(_) => {
                        self.return_fell_back_from_folded |= was_folded;
                        self.return_fell_back_from_landed |= was_landed;
                        self.carrier = Carrier::Stream(MockStream::Held);
                        out.push(CarrierOut::Projected);
                    }
                }
                Ok(())
            }
            CarrierEvent::SkipToBarrier => {
                self.carrier = Carrier::Stream(MockStream::Held);
                out.push(CarrierOut::Streamed);
                Ok(())
            }
            CarrierEvent::MatchPlain
            | CarrierEvent::MatchSinkProjected
            | CarrierEvent::MatchSinkLanded
            | CarrierEvent::MatchFolded
            | CarrierEvent::ProduceLive
            | CarrierEvent::NonProjection
            | CarrierEvent::FinishLoop => unreachable!("handled above"),
        }
    }

    fn invariant(&self) -> std::result::Result<(), &'static str> {
        if self.finished && !self.is_stream() {
            return Err("FinishedWithUnconsumedProjectionCarrier");
        }
        Ok(())
    }
}

impl Explore for CarrierModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        if self.finished {
            return;
        }
        if self.steps < 2 {
            out.extend([
                CarrierEvent::MatchPlain,
                CarrierEvent::MatchSinkProjected,
                CarrierEvent::MatchSinkLanded,
                CarrierEvent::MatchFolded,
                CarrierEvent::ProduceLive,
            ]);
        }
        if self.steps < 3 {
            out.extend([
                CarrierEvent::WithMapping {
                    downstream_limit: false,
                },
                CarrierEvent::WithMapping {
                    downstream_limit: true,
                },
                CarrierEvent::WithBreaking,
                CarrierEvent::ReturnStreamed,
                CarrierEvent::NonProjection,
                CarrierEvent::SkipToBarrier,
            ]);
        }
        if self.is_stream() {
            out.push(CarrierEvent::FinishLoop);
        }
    }

    fn transition(
        &self,
        event: &Self::Event,
        next: &Self,
        out: &[Self::Output],
    ) -> std::result::Result<(), &'static str> {
        if matches!(self.carrier, Carrier::Folded(_) | Carrier::SinkLanded(_)) {
            if matches!(
                event,
                CarrierEvent::WithMapping { .. } | CarrierEvent::ReturnStreamed
            ) && out == [CarrierOut::Streamed]
            {
                return Err("FoldedOrLandedEnteredStreamingPath");
            }
            if matches!(event, CarrierEvent::NonProjection) && out != [CarrierOut::Rejected] {
                return Err("NonProjectionAcceptedProjectionCarrier");
            }
        }
        if matches!(event, CarrierEvent::SkipToBarrier)
            && !matches!(next.carrier, Carrier::Stream(MockStream::Held))
        {
            return Err("BarrierDidNotResetToEmptyStream");
        }
        Ok(())
    }

    fn quiet(&self) -> std::result::Result<(), &'static str> {
        if self.finished && self.is_stream() {
            Ok(())
        } else {
            Err("UnexpectedDeadlock")
        }
    }
}

impl Fair for CarrierModel {
    type Class = CarrierEvent;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        Some(*event)
    }

    fn strong(_class: &Self::Class) -> bool {
        false
    }
}

#[test]
fn kla_clause_carrier_safety_reachability_and_liveness() {
    let init = CarrierModel::new();
    let stats = kla::checker(init.clone()).exact().check().unwrap();
    assert!(stats.distinct > 10);

    assert!(
        kla::checker(init.clone())
            .exact()
            .find(|m, _| m.rejected_non_proj)
            .unwrap()
            .is_some(),
        "non-projection rejecting unconsumed projection carrier must be reachable"
    );
    assert!(
        kla::checker(init.clone())
            .exact()
            .find(|m, _| m.streamed_with_sink_proj)
            .unwrap()
            .is_some(),
        "SinkProjected streaming into mapping WITH under downstream_limit must be reachable"
    );
    assert!(
        kla::checker(init.clone())
            .exact()
            .find(|m, _| m.return_fell_back_from_folded)
            .unwrap()
            .is_some(),
        "Folded falling back to projected RETURN must be reachable"
    );
    assert!(
        kla::checker(init.clone())
            .exact()
            .find(|m, _| m.return_fell_back_from_landed)
            .unwrap()
            .is_some(),
        "SinkLanded falling back to projected RETURN must be reachable"
    );

    let props = [
        Property::eventually("EventuallyFinished", |m: &CarrierModel| m.finished),
        Property::settles("FinishedSettles", |m: &CarrierModel| m.finished),
    ];
    kla::checker(init).exact().live(&props).unwrap();
}

#[test]
fn clause_carrier_rejects_unconsumed_sink_on_non_projection_and_loop_end() {
    let sink_proj = ClauseCarrier::SinkProjected(vec![Row::new()]);
    assert_eq!(sink_proj.probe().len(), 1);
    assert!(sink_proj.into_stream().is_err());

    let sink_landed = ClauseCarrier::SinkLanded(
        super::super::super::post_merge::LandedTail::untouched().into_landed(vec![Row::new()]),
    );
    assert_eq!(sink_landed.probe().len(), 1);
    assert!(sink_landed.into_stream().is_err());
}
