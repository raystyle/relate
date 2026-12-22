//! Exhaustive TLA+ model checking (`kla`) for `framing::Scan`.

use kla::{Disabled, Explore, Fair, Machine, Property};

use crate::framing::Scan;
use crate::testutil::assert_witness;

const TEST_FRAME_CAP: usize = 4;
const TARGET_MESSAGES: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ScanModelPhase {
    Running { completed: usize },
    CapErrored,
    Complete,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ScanModel {
    pending: Vec<u8>,
    scan: Scan,
    in_flight: Vec<u8>,
    expected_complete: Vec<Vec<u8>>,
    phase: ScanModelPhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ScanEvent {
    PushNoop,
    PushChunk2,
    PushSplitChunkHead,
    PushSplitChunkTail,
    PushTerminator,
    PushOverCapHeader,
    Frame,
}

impl Machine for ScanModel {
    type Event = ScanEvent;
    type Output = Vec<Vec<u8>>;

    fn step(&mut self, event: Self::Event, out: &mut Vec<Self::Output>) -> Result<(), Disabled> {
        let ScanModelPhase::Running { completed } = self.phase else {
            return Err(Disabled);
        };
        match event {
            ScanEvent::PushNoop => {
                if !self.in_flight.is_empty() || !self.pending.is_empty() {
                    return Err(Disabled);
                }
                self.pending.extend_from_slice(&[0x00, 0x00]);
            }
            ScanEvent::PushChunk2 => {
                if self.in_flight.len() + 2 > TEST_FRAME_CAP
                    || !self.expected_complete.is_empty()
                    || self.pending.len() > 8
                {
                    return Err(Disabled);
                }
                self.pending.extend_from_slice(&[0x00, 0x02, 0xA1, 0xB2]);
                self.in_flight.extend_from_slice(&[0xA1, 0xB2]);
            }
            ScanEvent::PushSplitChunkHead => {
                if !self.in_flight.is_empty() || !self.pending.is_empty() {
                    return Err(Disabled);
                }
                self.pending.extend_from_slice(&[0x00, 0x02, 0xCC]);
                self.in_flight.push(0xCC);
            }
            ScanEvent::PushSplitChunkTail => {
                if self.in_flight != [0xCC] {
                    return Err(Disabled);
                }
                self.pending.push(0xDD);
                self.in_flight.push(0xDD);
            }
            ScanEvent::PushTerminator => {
                if self.in_flight.is_empty() || self.in_flight == [0xCC] {
                    return Err(Disabled);
                }
                self.pending.extend_from_slice(&[0x00, 0x00]);
                self.expected_complete
                    .push(std::mem::take(&mut self.in_flight));
            }
            ScanEvent::PushOverCapHeader => {
                let Scan::Partial {
                    payload_len: TEST_FRAME_CAP,
                    ..
                } = self.scan
                else {
                    return Err(Disabled);
                };
                if !self.expected_complete.is_empty()
                    || self.pending.len() != self.scan.header_offset(0)
                {
                    return Err(Disabled);
                }
                self.pending.extend_from_slice(&[0x00, 0x01]);
            }
            ScanEvent::Frame => {
                if self.pending.is_empty() {
                    return Err(Disabled);
                }
                match self
                    .scan
                    .frame_pending_with_cap(&mut self.pending, TEST_FRAME_CAP)
                {
                    Ok(framed) => {
                        self.expected_complete.clear();
                        let next_completed = completed + framed.messages.len();
                        self.phase = if next_completed >= TARGET_MESSAGES {
                            ScanModelPhase::Complete
                        } else {
                            ScanModelPhase::Running {
                                completed: next_completed,
                            }
                        };
                        out.push(framed.messages);
                    }
                    Err(_) => {
                        self.phase = ScanModelPhase::CapErrored;
                    }
                }
            }
        }
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        match &self.scan {
            Scan::Idle => Ok(()),
            Scan::Partial {
                payload_len,
                bodies,
            } => {
                if *payload_len == 0 || bodies.is_empty() {
                    return Err("PartialMustCarryNonEmptyChunk");
                }
                if *payload_len > TEST_FRAME_CAP {
                    return Err("PartialWithinCap");
                }
                let summed: usize = bodies.iter().map(|r| r.len()).sum();
                if summed != *payload_len {
                    return Err("PartialPayloadLenMatchesBodies");
                }
                let at = self.scan.header_offset(0);
                if at > self.pending.len() {
                    return Err("PartialCursorWithinPending");
                }
                if bodies.iter().any(|r| r.end > at) {
                    return Err("PartialBodiesBeforeCursor");
                }
                Ok(())
            }
        }
    }
}

impl Explore for ScanModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        out.extend([
            ScanEvent::PushNoop,
            ScanEvent::PushChunk2,
            ScanEvent::PushSplitChunkHead,
            ScanEvent::PushSplitChunkTail,
            ScanEvent::PushTerminator,
            ScanEvent::PushOverCapHeader,
            ScanEvent::Frame,
        ]);
    }

    fn transition(
        &self,
        event: &Self::Event,
        next: &Self,
        out: &[Self::Output],
    ) -> Result<(), &'static str> {
        if matches!(event, ScanEvent::Frame)
            && next.phase != ScanModelPhase::CapErrored
            && out != [self.expected_complete.clone()]
        {
            return Err("FramedMessagesMatchSentPayloads");
        }
        Ok(())
    }

    fn quiet(&self) -> Result<(), &'static str> {
        match self.phase {
            ScanModelPhase::CapErrored | ScanModelPhase::Complete => Ok(()),
            ScanModelPhase::Running { .. } => Err("FramerDeadlocked"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ScanFairClass {
    FinishTail,
    Terminate,
    Frame,
}

impl Fair for ScanModel {
    type Class = ScanFairClass;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        match event {
            ScanEvent::PushSplitChunkTail => Some(ScanFairClass::FinishTail),
            ScanEvent::PushTerminator => Some(ScanFairClass::Terminate),
            ScanEvent::Frame => Some(ScanFairClass::Frame),
            _ => None,
        }
    }

    fn strong(_: &Self::Class) -> bool {
        false
    }
}

#[test]
fn kla_framing_scan_safety_witnesses_and_liveness() {
    let init = ScanModel {
        pending: Vec::new(),
        scan: Scan::Idle,
        in_flight: Vec::new(),
        expected_complete: Vec::new(),
        phase: ScanModelPhase::Running { completed: 0 },
    };
    let stats = kla::checker(init.clone())
        .exact()
        .max_states(50_000)
        .check()
        .unwrap();
    assert!(stats.distinct > 10);

    assert_witness(&init, "Scan::Partial", |s| {
        matches!(s.scan, Scan::Partial { payload_len: 2, .. })
    });
    assert_witness(&init, "cap-error preserves Scan::Partial", |s| {
        s.phase == ScanModelPhase::CapErrored
            && matches!(s.scan, Scan::Partial { payload_len: 4, .. })
    });

    kla::checker(init)
        .exact()
        .max_states(50_000)
        .live(&[Property::leads_to(
            "PartialReturnsToIdle",
            |s: &ScanModel| {
                matches!(s.phase, ScanModelPhase::Running { .. })
                    && matches!(s.scan, Scan::Partial { .. })
            },
            |s: &ScanModel| s.phase == ScanModelPhase::CapErrored || matches!(s.scan, Scan::Idle),
        )])
        .unwrap();
}
