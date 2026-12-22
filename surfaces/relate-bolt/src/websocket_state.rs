//! Explicit state machine for [`crate::websocket::BoltWsStream`]: tracks
//! buffered inbound bytes, read-side termination, and single-Close enforcement.

use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::Bytes;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum WsState {
    Open { read_buf: Bytes },
    ReadEnded,
    CloseSent,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum WsInbound {
    Binary(Bytes),
    Ping,
    Pong,
    Text,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WsClose {
    pub(crate) code: CloseCode,
    pub(crate) reason: &'static str,
}

impl WsClose {
    const NORMAL: Self = Self {
        code: CloseCode::Normal,
        reason: "bye",
    };
    const UNSUPPORTED: Self = Self {
        code: CloseCode::Unsupported,
        reason: "binary messages only",
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WsReadStep {
    Continue,
    Flush,
    Close(WsClose),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum WsWriteDecision {
    SendBinary,
    RejectClosed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WsShutdownDecision {
    SendClose(WsClose),
    FlushOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum BufferedRead {
    Bytes(usize),
    Empty,
    Eof,
}

impl WsState {
    pub(crate) fn open() -> Self {
        Self::Open {
            read_buf: Bytes::new(),
        }
    }

    pub(crate) fn consume_buffered(&mut self, out: &mut [u8]) -> BufferedRead {
        let Self::Open { read_buf } = self else {
            return BufferedRead::Eof;
        };
        if out.is_empty() || read_buf.is_empty() {
            return BufferedRead::Empty;
        }
        let n = read_buf.len().min(out.len());
        out[..n].copy_from_slice(&read_buf[..n]);
        *read_buf = read_buf.split_off(n);
        BufferedRead::Bytes(n)
    }

    pub(crate) fn on_inbound(&mut self, inbound: WsInbound) -> WsReadStep {
        let Self::Open { read_buf } = self else {
            debug_assert!(false, "inbound messages are only fed while Open");
            return WsReadStep::Continue;
        };
        debug_assert!(
            read_buf.is_empty(),
            "inbound messages are only fed with a drained read buffer"
        );
        match inbound {
            WsInbound::Binary(data) => {
                *read_buf = data;
                WsReadStep::Continue
            }
            WsInbound::Ping => WsReadStep::Flush,
            WsInbound::Pong => WsReadStep::Continue,
            WsInbound::Text => {
                *self = Self::CloseSent;
                WsReadStep::Close(WsClose::UNSUPPORTED)
            }
            WsInbound::Close => {
                *self = Self::CloseSent;
                WsReadStep::Flush
            }
        }
    }

    pub(crate) fn on_read_error(&mut self) {
        if matches!(self, Self::Open { .. }) {
            *self = Self::ReadEnded;
        }
    }

    pub(crate) fn on_write(&self) -> WsWriteDecision {
        match self {
            Self::CloseSent => WsWriteDecision::RejectClosed,
            Self::Open { .. } | Self::ReadEnded => WsWriteDecision::SendBinary,
        }
    }

    pub(crate) fn on_shutdown(&mut self) -> WsShutdownDecision {
        match self {
            Self::Open { .. } | Self::ReadEnded => {
                *self = Self::CloseSent;
                WsShutdownDecision::SendClose(WsClose::NORMAL)
            }
            Self::CloseSent => WsShutdownDecision::FlushOnly,
        }
    }
}
