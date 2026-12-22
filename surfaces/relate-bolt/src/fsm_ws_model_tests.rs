//! Exhaustive TLA+ model checking (`kla`) for `BoltWsStream` / `WsState`.

use kla::{Disabled, Explore, Fair, Machine, Property};
use tungstenite::Bytes;

use crate::testutil::assert_witness;
use crate::websocket::state::{
    BufferedRead, WsInbound, WsReadStep, WsShutdownDecision, WsState, WsWriteDecision,
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct WsModel {
    state: WsState,
    closes_sent: u8,
    writes_after_close: u8,
}

impl WsModel {
    fn accepts_inbound(&self) -> bool {
        matches!(&self.state, WsState::Open { read_buf } if read_buf.is_empty())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum WsEvent {
    Consume(usize),
    Binary(usize),
    Ping,
    Pong,
    Text,
    Close,
    ReadError,
    Write,
    Shutdown,
}

impl WsEvent {
    fn inbound(self) -> Option<WsInbound> {
        match self {
            Self::Binary(len) => Some(WsInbound::Binary(Bytes::from(vec![0xAB; len]))),
            Self::Ping => Some(WsInbound::Ping),
            Self::Pong => Some(WsInbound::Pong),
            Self::Text => Some(WsInbound::Text),
            Self::Close => Some(WsInbound::Close),
            Self::Consume(_) | Self::ReadError | Self::Write | Self::Shutdown => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WsOut {
    ReadBytes(usize),
    Flush,
    SendClose,
    WriteSent,
    WriteRejected,
    ReadErr,
    Noop,
}

impl Machine for WsModel {
    type Event = WsEvent;
    type Output = WsOut;

    fn step(&mut self, event: Self::Event, out: &mut Vec<Self::Output>) -> Result<(), Disabled> {
        if let Some(inbound) = event.inbound() {
            if !self.accepts_inbound() {
                return Err(Disabled);
            }
            let was_close = matches!(inbound, WsInbound::Close);
            match self.state.on_inbound(inbound) {
                WsReadStep::Continue => out.push(WsOut::Noop),
                WsReadStep::Flush => {
                    if was_close {
                        self.closes_sent += 1;
                        out.push(WsOut::SendClose);
                    } else {
                        out.push(WsOut::Flush);
                    }
                }
                WsReadStep::Close(_) => {
                    self.closes_sent += 1;
                    out.push(WsOut::SendClose);
                }
            }
            return Ok(());
        }
        match event {
            WsEvent::Consume(cap) => {
                let mut buf = vec![0u8; cap];
                match self.state.consume_buffered(&mut buf) {
                    BufferedRead::Bytes(n) => out.push(WsOut::ReadBytes(n)),
                    BufferedRead::Eof => out.push(WsOut::ReadBytes(0)),
                    BufferedRead::Empty => return Err(Disabled),
                }
            }
            WsEvent::ReadError => {
                if !self.accepts_inbound() {
                    return Err(Disabled);
                }
                self.state.on_read_error();
                out.push(WsOut::ReadErr);
            }
            WsEvent::Write => match self.state.on_write() {
                WsWriteDecision::SendBinary => out.push(WsOut::WriteSent),
                WsWriteDecision::RejectClosed => {
                    if self.writes_after_close > 0 {
                        return Err(Disabled);
                    }
                    self.writes_after_close += 1;
                    out.push(WsOut::WriteRejected);
                }
            },
            WsEvent::Shutdown => match self.state.on_shutdown() {
                WsShutdownDecision::SendClose(_) => {
                    self.closes_sent += 1;
                    out.push(WsOut::SendClose);
                }
                WsShutdownDecision::FlushOnly => return Err(Disabled),
            },
            WsEvent::Binary(_) | WsEvent::Ping | WsEvent::Pong | WsEvent::Text | WsEvent::Close => {
                return Err(Disabled)
            }
        }
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        if self.closes_sent > 1 {
            return Err("AtMostOneCloseFrameSent");
        }
        if matches!(self.state, WsState::CloseSent) {
            if self.closes_sent != 1 {
                return Err("CloseSentImpliesCloseFrameSent");
            }
            if self.state.on_write() != WsWriteDecision::RejectClosed {
                return Err("CloseSentRejectsWrites");
            }
            let mut copy = self.state.clone();
            if copy.on_shutdown() != WsShutdownDecision::FlushOnly {
                return Err("CloseSentShutdownFlushesOnly");
            }
        }
        Ok(())
    }
}

impl Explore for WsModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        out.extend([
            WsEvent::Consume(1),
            WsEvent::Consume(2),
            WsEvent::Binary(0),
            WsEvent::Binary(2),
            WsEvent::Ping,
            WsEvent::Pong,
            WsEvent::Text,
            WsEvent::Close,
            WsEvent::ReadError,
            WsEvent::Write,
            WsEvent::Shutdown,
        ]);
    }

    fn transition(
        &self,
        event: &Self::Event,
        next: &Self,
        out: &[Self::Output],
    ) -> Result<(), &'static str> {
        if matches!(self.state, WsState::CloseSent) && !matches!(next.state, WsState::CloseSent) {
            return Err("CloseSentIsTerminal");
        }
        if matches!(self.state, WsState::ReadEnded | WsState::CloseSent)
            && matches!(event, WsEvent::Consume(_))
            && out != [WsOut::ReadBytes(0)]
        {
            return Err("EndedStateReadsEof");
        }
        Ok(())
    }

    fn quiet(&self) -> Result<(), &'static str> {
        if matches!(self.state, WsState::CloseSent) {
            Ok(())
        } else {
            Err("WsDeadlockedBeforeCloseSent")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct WsShutdownFair;

impl Fair for WsModel {
    type Class = WsShutdownFair;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        matches!(event, WsEvent::Shutdown).then_some(WsShutdownFair)
    }

    fn strong(_: &Self::Class) -> bool {
        false
    }
}

#[test]
fn kla_ws_state_safety_witnesses_and_liveness() {
    let init = WsModel {
        state: WsState::open(),
        closes_sent: 0,
        writes_after_close: 0,
    };
    kla::checker(init.clone())
        .exact()
        .max_states(50_000)
        .check()
        .unwrap();

    assert_witness(
        &init,
        "Open(buffered)",
        |s| matches!(&s.state, WsState::Open { read_buf } if !read_buf.is_empty()),
    );
    assert_witness(&init, "ReadEnded", |s| {
        matches!(s.state, WsState::ReadEnded)
    });
    assert_witness(&init, "CloseSent write-rejection", |s| {
        matches!(s.state, WsState::CloseSent) && s.writes_after_close == 1
    });

    kla::checker(init)
        .exact()
        .max_states(50_000)
        .live(&[
            Property::leads_to(
                "OpenToCloseSent",
                |s: &WsModel| matches!(s.state, WsState::Open { .. }),
                |s: &WsModel| matches!(s.state, WsState::CloseSent),
            ),
            Property::leads_to(
                "ReadEndedToCloseSent",
                |s: &WsModel| matches!(s.state, WsState::ReadEnded),
                |s: &WsModel| matches!(s.state, WsState::CloseSent),
            ),
        ])
        .unwrap();
}
