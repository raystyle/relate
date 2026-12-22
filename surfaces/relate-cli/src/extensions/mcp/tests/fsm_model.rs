use std::io;
use std::time::Duration;

use kla::{Disabled, Explore, Fair, Machine, Property};

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct NullSink;

impl io::Write for NullSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CloseReason {
    CleanEof,
    ReadDeadline,
    InitializeMissing,
    InitializeNotFirst,
    Fatal,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SessionModel {
    phase: SessionPhase<NullSink>,
    closed_by: Option<CloseReason>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SessionEvent {
    ReadDeadline,
    ReadFatal,
    LineMalformed,
    LineNotification,
    LineInitInvalid,
    LineInitValid,
    LineToolRequest,
    LineFatal,
    Eof,
    ProbeRespond,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SessionOutput {
    Responded,
    NoResponse,
    RefusedClosed,
    Closed(CloseReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SessionFairClass {
    Eof,
}

impl SessionModel {
    fn new() -> Self {
        Self {
            phase: SessionPhase::new(NullSink, Duration::from_secs(1)),
            closed_by: None,
        }
    }

    fn close_with(&mut self, reason: CloseReason, out: &mut Vec<SessionOutput>) {
        let _ = self.phase.close();
        self.closed_by = Some(reason);
        out.push(SessionOutput::Closed(reason));
    }

    fn emit_response(&mut self, out: &mut Vec<SessionOutput>) {
        match self.phase.respond("{}") {
            Ok(()) => out.push(SessionOutput::Responded),
            Err(McpError::SessionClosed) => out.push(SessionOutput::RefusedClosed),
            Err(other) => panic!("unexpected respond failure in model: {other}"),
        }
    }

    fn establish_on_line(&mut self) {
        if matches!(self.phase, SessionPhase::AwaitingFirstLine { .. }) {
            self.phase.establish();
        }
    }
}

impl Machine for SessionModel {
    type Event = SessionEvent;
    type Output = SessionOutput;

    fn step(&mut self, event: Self::Event, out: &mut Vec<Self::Output>) -> Result<(), Disabled> {
        if matches!(event, SessionEvent::ProbeRespond) {
            self.emit_response(out);
            return Ok(());
        }

        if self.phase.is_closed() {
            return Err(Disabled);
        }

        match event {
            SessionEvent::ReadDeadline => {
                if !matches!(self.phase, SessionPhase::AwaitingFirstLine { .. }) {
                    return Err(Disabled);
                }
                self.close_with(CloseReason::ReadDeadline, out);
            }
            SessionEvent::ReadFatal => {
                self.close_with(CloseReason::Fatal, out);
            }
            SessionEvent::LineMalformed => {
                self.establish_on_line();
                self.emit_response(out);
            }
            SessionEvent::LineNotification => {
                self.establish_on_line();
                out.push(SessionOutput::NoResponse);
            }
            SessionEvent::LineInitInvalid => {
                self.establish_on_line();
                self.emit_response(out);
            }
            SessionEvent::LineInitValid => {
                self.establish_on_line();
                match self.phase {
                    SessionPhase::AwaitingInitialize { .. } => {
                        self.phase.mark_initialized();
                        self.emit_response(out);
                    }
                    SessionPhase::Running { .. } => {
                        self.emit_response(out);
                    }
                    SessionPhase::AwaitingFirstLine { .. } | SessionPhase::Closed => {
                        return Err(Disabled);
                    }
                }
            }
            SessionEvent::LineToolRequest => {
                self.establish_on_line();
                match self.phase {
                    SessionPhase::AwaitingInitialize { .. } => {
                        self.close_with(CloseReason::InitializeNotFirst, out);
                    }
                    SessionPhase::Running { .. } => {
                        self.emit_response(out);
                    }
                    SessionPhase::AwaitingFirstLine { .. } | SessionPhase::Closed => {
                        return Err(Disabled);
                    }
                }
            }
            SessionEvent::LineFatal => {
                self.establish_on_line();
                self.close_with(CloseReason::Fatal, out);
            }
            SessionEvent::Eof => match self.phase.eof_verdict() {
                Ok(()) => self.close_with(CloseReason::CleanEof, out),
                Err(McpError::InitializeMissing) => {
                    self.close_with(CloseReason::InitializeMissing, out);
                }
                Err(other) => panic!("unexpected eof verdict: {other}"),
            },
            SessionEvent::ProbeRespond => unreachable!(),
        }
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        if self.phase.is_initialized() && !self.phase.is_established() {
            return Err("NoInitializedWithoutEstablished");
        }
        Ok(())
    }
}

impl Explore for SessionModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        out.extend([
            SessionEvent::ReadDeadline,
            SessionEvent::ReadFatal,
            SessionEvent::LineMalformed,
            SessionEvent::LineNotification,
            SessionEvent::LineInitInvalid,
            SessionEvent::LineInitValid,
            SessionEvent::LineToolRequest,
            SessionEvent::LineFatal,
            SessionEvent::Eof,
            SessionEvent::ProbeRespond,
        ]);
    }

    fn transition(
        &self,
        event: &Self::Event,
        next: &Self,
        out: &[Self::Output],
    ) -> Result<(), &'static str> {
        if self.phase.is_closed()
            && matches!(event, SessionEvent::ProbeRespond)
            && out != [SessionOutput::RefusedClosed]
        {
            return Err("NoRespondOnClosed");
        }
        if self.phase.is_established()
            && matches!(next.phase, SessionPhase::AwaitingFirstLine { .. })
        {
            return Err("EstablishedNeverRegressesToAwaitingFirstLine");
        }
        if self.phase.is_initialized()
            && matches!(
                next.phase,
                SessionPhase::AwaitingFirstLine { .. } | SessionPhase::AwaitingInitialize { .. }
            )
        {
            return Err("RunningNeverRegressesBeforeRunning");
        }
        if out.contains(&SessionOutput::Closed(CloseReason::CleanEof))
            && !matches!(self.phase, SessionPhase::Running { .. })
        {
            return Err("CleanEofOnlyFromRunning");
        }
        if out.contains(&SessionOutput::Closed(CloseReason::ReadDeadline))
            && !matches!(self.phase, SessionPhase::AwaitingFirstLine { .. })
        {
            return Err("ReadDeadlineOnlyFromAwaitingFirstLine");
        }
        Ok(())
    }
}

impl Fair for SessionModel {
    type Class = SessionFairClass;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        match event {
            SessionEvent::Eof if !self.phase.is_closed() => Some(SessionFairClass::Eof),
            _ => None,
        }
    }

    fn strong(_: &Self::Class) -> bool {
        false
    }
}

#[test]
fn kla_session_phase_safety_reachability_and_liveness() {
    let init = SessionModel::new();
    let stats = kla::checker(init.clone())
        .exact()
        .max_states(10_000)
        .check()
        .unwrap();
    assert!(stats.distinct >= 8, "states={}", stats.distinct);

    for (label, pred) in [
        (
            "AwaitingFirstLine",
            (|s: &SessionModel| matches!(s.phase, SessionPhase::AwaitingFirstLine { .. }))
                as fn(&SessionModel) -> bool,
        ),
        ("AwaitingInitialize", |s: &SessionModel| {
            matches!(s.phase, SessionPhase::AwaitingInitialize { .. })
        }),
        ("Running", |s: &SessionModel| {
            matches!(s.phase, SessionPhase::Running { .. })
        }),
        ("ClosedCleanEof", |s: &SessionModel| {
            s.phase.is_closed() && s.closed_by == Some(CloseReason::CleanEof)
        }),
        ("ClosedReadDeadline", |s: &SessionModel| {
            s.phase.is_closed() && s.closed_by == Some(CloseReason::ReadDeadline)
        }),
        ("ClosedInitializeMissing", |s: &SessionModel| {
            s.phase.is_closed() && s.closed_by == Some(CloseReason::InitializeMissing)
        }),
        ("ClosedInitializeNotFirst", |s: &SessionModel| {
            s.phase.is_closed() && s.closed_by == Some(CloseReason::InitializeNotFirst)
        }),
        ("ClosedFatal", |s: &SessionModel| {
            s.phase.is_closed() && s.closed_by == Some(CloseReason::Fatal)
        }),
    ] {
        assert!(
            kla::checker(init.clone())
                .find(|s, _| pred(s))
                .unwrap()
                .is_some(),
            "missing witness: {label}"
        );
    }

    kla::checker(init)
        .exact()
        .max_states(10_000)
        .live(&[Property::leads_to(
            "SessionEventuallyCloses",
            |s: &SessionModel| !s.phase.is_closed(),
            |s: &SessionModel| s.phase.is_closed(),
        )])
        .unwrap();
}
