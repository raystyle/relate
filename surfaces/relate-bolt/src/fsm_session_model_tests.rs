//! Exhaustive TLA+ model checking (`kla`) for the Bolt `Session` / `OpenState`
//! state machine across Bolt 4.4 and 5.4, auth modes, and pipelined RESET.

use kla::{Disabled, Explore, Fair, Machine, Property};

use crate::packstream::DecodeLimit;
use crate::requests::Message;
use crate::session::session_phase::{
    OpenPhase, OverBudgetDecision, RequestDecision, SessionPhase, UndecodableDecision,
};
use crate::testutil::assert_witness;
use crate::version::BoltVersion;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SessionModel {
    version: BoltVersion,
    auth_none: bool,
    phase: SessionPhase,
    /// Mirrors `conn.in_transaction()` while `OpenPhase::Failed`.
    tx_open: bool,
    closed: bool,
}

impl SessionModel {
    fn new(version: BoltVersion, auth_none: bool) -> Self {
        Self {
            version,
            auth_none,
            phase: SessionPhase::initial_gate(version, auth_none).phase(),
            tx_open: false,
            closed: false,
        }
    }

    fn apply_hello(&mut self, valid_fields: bool, auth_ok: bool, out: &mut Vec<SessionOutput>) {
        let from_awaiting = self.phase == SessionPhase::AwaitingHello;
        if !valid_fields {
            self.phase = SessionPhase::HelloRejected;
            self.tx_open = false;
            out.push(SessionOutput::FailureContinue);
        } else if self.version.speaks_5x() {
            if from_awaiting {
                self.phase = SessionPhase::AwaitingLogon(OpenPhase::Ready);
            }
            out.push(SessionOutput::Success);
        } else if !self.auth_none && !auth_ok {
            self.closed = true;
            out.push(SessionOutput::FailureClose);
        } else {
            if from_awaiting {
                self.phase = SessionPhase::Open(OpenPhase::Ready);
            }
            out.push(SessionOutput::Success);
        }
    }

    fn fail_open(&mut self, out: &mut Vec<SessionOutput>) {
        self.phase = SessionPhase::Open(OpenPhase::Failed);
        out.push(SessionOutput::FailureContinue);
    }

    fn apply_open_kind(
        &mut self,
        open: OpenPhase,
        kind: SessionKind,
        out: &mut Vec<SessionOutput>,
    ) -> Result<(), Disabled> {
        match kind {
            SessionKind::Hello {
                valid_fields,
                auth_ok,
            } => self.apply_hello(valid_fields, auth_ok, out),
            SessionKind::Reset { rollback_ok } => {
                if self.tx_open && !rollback_ok {
                    self.fail_open(out);
                } else {
                    self.tx_open = false;
                    self.phase = SessionPhase::Open(OpenPhase::Ready);
                    out.push(SessionOutput::Success);
                }
            }
            SessionKind::Run { ok } => {
                if !ok {
                    self.fail_open(out);
                } else {
                    self.phase = match open {
                        OpenPhase::InTx { .. } => {
                            SessionPhase::Open(OpenPhase::InTx { has_results: true })
                        }
                        OpenPhase::Ready | OpenPhase::Streaming => {
                            SessionPhase::Open(OpenPhase::Streaming)
                        }
                        OpenPhase::Failed => return Err(Disabled),
                    };
                    out.push(SessionOutput::Success);
                }
            }
            SessionKind::Pull { ends_all, ok } => {
                if !ok {
                    self.fail_open(out);
                } else {
                    self.phase = end_of_page(open, ends_all)?;
                    out.push(SessionOutput::Success);
                }
            }
            SessionKind::Discard { ends_all } => {
                self.phase = end_of_page(open, ends_all)?;
                out.push(SessionOutput::Success);
            }
            SessionKind::Begin { ok } => {
                if ok {
                    self.tx_open = true;
                    self.phase = SessionPhase::Open(OpenPhase::InTx { has_results: false });
                    out.push(SessionOutput::Success);
                } else {
                    self.fail_open(out);
                }
            }
            SessionKind::Commit { ok } | SessionKind::Rollback { ok } => {
                if ok {
                    self.tx_open = false;
                    self.phase = SessionPhase::Open(OpenPhase::Ready);
                    out.push(SessionOutput::Success);
                } else {
                    self.fail_open(out);
                }
            }
            SessionKind::Route => out.push(SessionOutput::Success),
            SessionKind::Logoff => {
                self.phase = SessionPhase::AwaitingLogon(open);
                out.push(SessionOutput::Success);
            }
            SessionKind::Telemetry { ok } => {
                if ok {
                    out.push(SessionOutput::Success);
                } else {
                    self.fail_open(out);
                }
            }
            SessionKind::Logon { .. }
            | SessionKind::Goodbye
            | SessionKind::Undecodable
            | SessionKind::OverBudget { .. } => return Err(Disabled),
        }
        Ok(())
    }
}

fn end_of_page(open: OpenPhase, ends_all: bool) -> Result<SessionPhase, Disabled> {
    match open {
        OpenPhase::Streaming if ends_all => Ok(SessionPhase::Open(OpenPhase::Ready)),
        OpenPhase::Streaming => Ok(SessionPhase::Open(OpenPhase::Streaming)),
        OpenPhase::InTx { has_results: true } => Ok(SessionPhase::Open(OpenPhase::InTx {
            has_results: !ends_all,
        })),
        _ => Err(Disabled),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct SessionEvent {
    kind: SessionKind,
    queued_ahead_of_reset: bool,
}

impl SessionEvent {
    const fn live(kind: SessionKind) -> Self {
        Self {
            kind,
            queued_ahead_of_reset: false,
        }
    }

    const fn queued(kind: SessionKind) -> Self {
        Self {
            kind,
            queued_ahead_of_reset: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SessionKind {
    Hello {
        valid_fields: bool,
        auth_ok: bool,
    },
    Logon {
        auth_ok: bool,
    },
    Logoff,
    Run {
        ok: bool,
    },
    Pull {
        ends_all: bool,
        ok: bool,
    },
    Discard {
        ends_all: bool,
    },
    Begin {
        ok: bool,
    },
    Commit {
        ok: bool,
    },
    Rollback {
        ok: bool,
    },
    Reset {
        rollback_ok: bool,
    },
    Route,
    Telemetry {
        ok: bool,
    },
    Goodbye,
    Undecodable,
    OverBudget {
        interruptible: bool,
        ignored_while_failed: bool,
    },
}

impl SessionKind {
    const fn request_message(self) -> Option<Message> {
        Some(match self {
            Self::Hello { .. } => Message::Hello,
            Self::Logon { .. } => Message::Logon,
            Self::Logoff => Message::Logoff,
            Self::Run { .. } => Message::Run,
            Self::Pull { .. } => Message::Pull,
            Self::Discard { .. } => Message::Discard,
            Self::Begin { .. } => Message::Begin,
            Self::Commit { .. } => Message::Commit,
            Self::Rollback { .. } => Message::Rollback,
            Self::Reset { .. } => Message::Reset,
            Self::Route => Message::Route,
            Self::Telemetry { .. } => Message::Telemetry,
            Self::Goodbye => Message::Goodbye,
            Self::Undecodable | Self::OverBudget { .. } => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionOutput {
    Success,
    Ignored,
    FailureContinue,
    FailureClose,
    SilentClose,
}

impl Machine for SessionModel {
    type Event = SessionEvent;
    type Output = SessionOutput;

    fn step(&mut self, event: Self::Event, out: &mut Vec<Self::Output>) -> Result<(), Disabled> {
        if self.closed {
            return Err(Disabled);
        }
        if event
            .kind
            .request_message()
            .is_some_and(|message| !message.spoken_at(self.version))
        {
            return Err(Disabled);
        }
        match event.kind {
            SessionKind::Undecodable => match self.phase.decide_undecodable() {
                UndecodableDecision::UnauthorizedClose => {
                    self.closed = true;
                    out.push(SessionOutput::FailureClose);
                }
                UndecodableDecision::Close => {
                    self.closed = true;
                    out.push(SessionOutput::SilentClose);
                }
            },
            SessionKind::OverBudget {
                interruptible,
                ignored_while_failed,
            } => match self.phase.decide_over_budget(
                interruptible,
                ignored_while_failed,
                event.queued_ahead_of_reset,
            ) {
                OverBudgetDecision::Ignore => out.push(SessionOutput::Ignored),
                OverBudgetDecision::UnauthorizedClose | OverBudgetDecision::CloseFailure => {
                    self.closed = true;
                    out.push(SessionOutput::FailureClose);
                }
                OverBudgetDecision::FailSession => self.fail_open(out),
            },
            kind => {
                let message = kind.request_message().ok_or(Disabled)?;
                match self
                    .phase
                    .decide_request(message, event.queued_ahead_of_reset)
                {
                    RequestDecision::Ignore => out.push(SessionOutput::Ignored),
                    RequestDecision::Close => {
                        self.closed = true;
                        out.push(SessionOutput::SilentClose);
                    }
                    RequestDecision::UnauthorizedClose | RequestDecision::Breach { .. } => {
                        self.closed = true;
                        out.push(SessionOutput::FailureClose);
                    }
                    RequestDecision::Handle => match (self.phase, kind) {
                        (
                            SessionPhase::AwaitingHello,
                            SessionKind::Hello {
                                valid_fields,
                                auth_ok,
                            },
                        ) => self.apply_hello(valid_fields, auth_ok, out),
                        (SessionPhase::AwaitingLogon(inner), SessionKind::Logon { auth_ok }) => {
                            if !self.auth_none && !auth_ok {
                                self.closed = true;
                                out.push(SessionOutput::FailureClose);
                            } else {
                                self.phase = SessionPhase::Open(inner);
                                out.push(SessionOutput::Success);
                            }
                        }
                        (SessionPhase::Open(open), open_kind) => {
                            self.apply_open_kind(open, open_kind, out)?;
                        }
                        _ => return Err(Disabled),
                    },
                }
            }
        }
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        let expected_limit = if matches!(self.phase, SessionPhase::Open(_)) {
            DecodeLimit::Open
        } else {
            DecodeLimit::PreAuth
        };
        if self.phase.decode_limit() != expected_limit {
            return Err("DecodeLimitMatchesOpenGate");
        }
        if !self.version.speaks_5x() && matches!(self.phase, SessionPhase::AwaitingLogon(_)) {
            return Err("Bolt44NeverAwaitsLogon");
        }
        if matches!(self.phase, SessionPhase::AwaitingLogon(OpenPhase::Failed)) {
            return Err("AwaitingLogonNeverWrapsFailed");
        }
        Ok(())
    }
}

impl Explore for SessionModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        if self.closed {
            return;
        }
        out.extend([
            SessionEvent::live(SessionKind::Hello {
                valid_fields: true,
                auth_ok: true,
            }),
            SessionEvent::live(SessionKind::Hello {
                valid_fields: true,
                auth_ok: false,
            }),
            SessionEvent::live(SessionKind::Hello {
                valid_fields: false,
                auth_ok: true,
            }),
            SessionEvent::live(SessionKind::Logon { auth_ok: true }),
            SessionEvent::live(SessionKind::Logon { auth_ok: false }),
            SessionEvent::queued(SessionKind::Logon { auth_ok: true }),
            SessionEvent::live(SessionKind::Logoff),
            SessionEvent::live(SessionKind::Telemetry { ok: true }),
            SessionEvent::live(SessionKind::Telemetry { ok: false }),
            SessionEvent::live(SessionKind::Run { ok: true }),
            SessionEvent::live(SessionKind::Run { ok: false }),
            SessionEvent::queued(SessionKind::Run { ok: true }),
            SessionEvent::live(SessionKind::Pull {
                ends_all: false,
                ok: true,
            }),
            SessionEvent::live(SessionKind::Pull {
                ends_all: true,
                ok: true,
            }),
            SessionEvent::live(SessionKind::Pull {
                ends_all: false,
                ok: false,
            }),
            SessionEvent::live(SessionKind::Discard { ends_all: true }),
            SessionEvent::live(SessionKind::Begin { ok: true }),
            SessionEvent::live(SessionKind::Begin { ok: false }),
            SessionEvent::live(SessionKind::Commit { ok: true }),
            SessionEvent::live(SessionKind::Commit { ok: false }),
            SessionEvent::live(SessionKind::Rollback { ok: true }),
            SessionEvent::live(SessionKind::Rollback { ok: false }),
            SessionEvent::live(SessionKind::Reset { rollback_ok: true }),
            SessionEvent::live(SessionKind::Reset { rollback_ok: false }),
            SessionEvent::live(SessionKind::Route),
            SessionEvent::live(SessionKind::Goodbye),
            SessionEvent::live(SessionKind::Undecodable),
            SessionEvent::live(SessionKind::OverBudget {
                interruptible: true,
                ignored_while_failed: true,
            }),
            SessionEvent::queued(SessionKind::OverBudget {
                interruptible: true,
                ignored_while_failed: true,
            }),
            SessionEvent::live(SessionKind::OverBudget {
                interruptible: false,
                ignored_while_failed: false,
            }),
        ]);
    }

    fn transition(
        &self,
        event: &Self::Event,
        next: &Self,
        out: &[Self::Output],
    ) -> Result<(), &'static str> {
        if self.phase == SessionPhase::HelloRejected
            && matches!(
                next.phase,
                SessionPhase::Open(_) | SessionPhase::AwaitingLogon(_)
            )
        {
            return Err("HelloRejectedNeverOpens");
        }
        if self.phase == SessionPhase::Open(OpenPhase::Failed) {
            if let Some(msg) = event.kind.request_message() {
                if msg.ignored_while_failed()
                    && (out != [SessionOutput::Ignored] || next.closed || next.phase != self.phase)
                {
                    return Err("FailedIgnoresWorkMessages");
                }
            }
        }
        if matches!(self.phase, SessionPhase::Open(_))
            && matches!(event.kind, SessionKind::Reset { rollback_ok: true })
            && (next.phase != SessionPhase::Open(OpenPhase::Ready)
                || out != [SessionOutput::Success])
        {
            return Err("CleanResetRecoversToReady");
        }
        Ok(())
    }

    fn quiet(&self) -> Result<(), &'static str> {
        if self.closed {
            Ok(())
        } else {
            Err("OpenSessionDeadlocked")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SessionFairClass {
    CleanReset,
    ValidLogon,
}

impl Fair for SessionModel {
    type Class = SessionFairClass;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        match event {
            SessionEvent {
                kind: SessionKind::Reset { rollback_ok: true },
                queued_ahead_of_reset: false,
            } if self.phase == SessionPhase::Open(OpenPhase::Failed) => {
                Some(SessionFairClass::CleanReset)
            }
            SessionEvent {
                kind: SessionKind::Logon { auth_ok: true },
                queued_ahead_of_reset: false,
            } if matches!(self.phase, SessionPhase::AwaitingLogon(_)) => {
                Some(SessionFairClass::ValidLogon)
            }
            _ => None,
        }
    }

    fn strong(class: &Self::Class) -> bool {
        matches!(class, SessionFairClass::CleanReset)
    }
}

#[test]
fn kla_session_safety_witnesses_and_liveness() {
    for (phase, expected) in [
        (OpenPhase::Ready, "READY"),
        (OpenPhase::Streaming, "STREAMING"),
        (OpenPhase::InTx { has_results: false }, "IN_TRANSACTION"),
        (OpenPhase::InTx { has_results: true }, "TX_STREAMING"),
        (OpenPhase::Failed, "FAILED"),
    ] {
        assert_eq!(phase.state_name(), expected);
    }

    for (version, auth_none) in [
        (BoltVersion::V4_4, true),
        (BoltVersion::V4_4, false),
        (BoltVersion::V5_4, true),
        (BoltVersion::V5_4, false),
    ] {
        let init = SessionModel::new(version, auth_none);
        let stats = kla::checker(init.clone())
            .exact()
            .max_states(50_000)
            .check()
            .unwrap();
        assert!(stats.distinct > 0);

        assert_witness(&init, "Ready", |s| {
            !s.closed && s.phase == SessionPhase::Open(OpenPhase::Ready)
        });
        assert_witness(&init, "Streaming", |s| {
            !s.closed && s.phase == SessionPhase::Open(OpenPhase::Streaming)
        });
        assert_witness(&init, "InTx", |s| {
            !s.closed && s.phase == SessionPhase::Open(OpenPhase::InTx { has_results: true })
        });
        assert_witness(&init, "Failed(tx_open)", |s| {
            !s.closed && s.phase == SessionPhase::Open(OpenPhase::Failed) && s.tx_open
        });
        assert_witness(&init, "HelloRejected", |s| {
            !s.closed && s.phase == SessionPhase::HelloRejected
        });
        if version.speaks_5x() {
            assert_witness(&init, "AwaitingLogon(InTx)", |s| {
                !s.closed
                    && s.phase == SessionPhase::AwaitingLogon(OpenPhase::InTx { has_results: true })
            });
        }

        kla::checker(init)
            .exact()
            .max_states(50_000)
            .live(&[
                Property::leads_to(
                    "FailedRecoversToReadyOnReset",
                    |s: &SessionModel| {
                        !s.closed && s.phase == SessionPhase::Open(OpenPhase::Failed)
                    },
                    |s: &SessionModel| {
                        s.closed
                            || matches!(
                                s.phase,
                                SessionPhase::Open(OpenPhase::Ready) | SessionPhase::HelloRejected
                            )
                    },
                ),
                Property::leads_to(
                    "AwaitingLogonOpensOnFairLogon",
                    |s: &SessionModel| {
                        !s.closed && matches!(s.phase, SessionPhase::AwaitingLogon(_))
                    },
                    |s: &SessionModel| s.closed || matches!(s.phase, SessionPhase::Open(_)),
                ),
            ])
            .unwrap();
    }
}
