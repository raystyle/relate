use std::io::Write;
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use relate::folder_codec::CodecError;
use relate_formatter::sanitize_error_text;
use relate_wire::codec::{
    decode_response, CodecMethod, CodecRequest, CodecWireError, MAX_CODEC_MESSAGE_BYTES,
};
use relate_wire::mcp::{RpcError, METHOD_NOT_FOUND};
use relate_wire::read_cap::{write_line, DeadlineReader, LineArrival};
use serde::de::DeserializeOwned;

use super::cache::HostSessionCache;
use crate::child::{self, ChildError, ChildProcess, Drain, PipedChild, Unjoined, Worker};

/// How many fresh sessions a store's bridge may start within
/// [`RESPAWN_WINDOW`] before it latches failed.
pub(super) const RESPAWN_BUDGET: usize = 3;

/// The window [`RESPAWN_BUDGET`] counts respawns in.
pub(super) const RESPAWN_WINDOW: Duration = Duration::from_secs(60);

const STDERR_GRACE: Duration = Duration::from_secs(1);

pub(super) enum Slot {
    Running {
        session: Session,
        respawns: Vec<Instant>,
    },
    Stopped {
        respawns: Vec<Instant>,
    },
    Latched,
}

pub(super) enum SlotError {
    Latched,
    Respawn(String),
    Call(CallError),
}

impl Slot {
    pub(super) fn new(session: Session) -> Self {
        Self::Running {
            session,
            respawns: Vec::new(),
        }
    }

    /// Whether the slot holds a live session; stops the slot and drops the
    /// session if its child exited.
    pub(super) fn is_live(&mut self) -> bool {
        match std::mem::replace(self, Self::Latched) {
            Self::Running {
                mut session,
                respawns,
            } => {
                if session.usable() {
                    *self = Self::Running { session, respawns };
                    true
                } else {
                    drop(session);
                    *self = Self::Stopped { respawns };
                    false
                }
            }
            Self::Stopped { respawns } => {
                *self = Self::Stopped { respawns };
                false
            }
            Self::Latched => false,
        }
    }

    pub(super) fn run<T>(
        &mut self,
        now: Instant,
        spawn: impl FnOnce() -> Result<Session, String>,
        call: impl FnOnce(&mut Session) -> Result<T, CallError>,
    ) -> Result<T, SlotError> {
        self.is_live();
        let (mut session, respawns) = match std::mem::replace(self, Self::Latched) {
            Self::Latched => return Err(SlotError::Latched),
            Self::Running { session, respawns } => (session, respawns),
            Self::Stopped { mut respawns } => {
                respawns.retain(|at| now.duration_since(*at) < RESPAWN_WINDOW);
                if respawns.len() >= RESPAWN_BUDGET {
                    return Err(SlotError::Latched);
                }
                respawns.push(now);
                match spawn() {
                    Ok(session) => (session, respawns),
                    Err(message) => {
                        *self = Self::Stopped { respawns };
                        return Err(SlotError::Respawn(message));
                    }
                }
            }
        };
        match call(&mut session) {
            Err(CallError::Broken(message)) => {
                drop(session);
                *self = Self::Stopped { respawns };
                Err(SlotError::Call(CallError::Broken(message)))
            }
            outcome => {
                *self = Self::Running { session, respawns };
                outcome.map_err(SlotError::Call)
            }
        }
    }
}

pub(super) enum CallError {
    Refused(CodecError),
    CacheMiss(String),
    Unsent(String),
    Broken(String),
}

impl CallError {
    fn closed_input(method: CodecMethod) -> Self {
        Self::Broken(format!(
            "the codec closed its input before '{}'",
            method.as_str()
        ))
    }

    pub(super) fn into_message(self) -> String {
        match self {
            Self::Refused(refusal) => format!("the codec refused: {refusal}"),
            Self::CacheMiss(message) | Self::Unsent(message) | Self::Broken(message) => message,
        }
    }
}

fn request_line(request: &CodecRequest<'_>, id: u64) -> Result<String, String> {
    request
        .to_line(id)
        .map_err(|e| format!("the codec '{}' request: {e}", request.method().as_str()))
}

pub(super) fn stderr_report(label: &str, stderr: &str) -> Option<String> {
    (!stderr.is_empty()).then(|| {
        format!(
            "relate: {label} wrote on stderr: {}",
            sanitize_error_text(stderr)
        )
    })
}

fn report_join(label: &str, part: &str, joined: Result<Option<String>, Unjoined>) {
    let line = match joined {
        Ok(Some(line)) => line,
        Ok(None) => return,
        Err(reason) => format!("relate: {label} {part} {reason}"),
    };
    let _ = writeln!(std::io::stderr(), "{line}");
}

pub(super) struct Session {
    label: String,
    state: SessionState,
}

enum SessionState {
    Live {
        child: ChildProcess,
        wire: Wire,
        cache: Box<HostSessionCache>,
    },
    TornDown,
}

struct Wire {
    requests: mpsc::Sender<String>,
    writer: Worker<()>,
    drain: Drain,
    answers: DeadlineReader,
    next_id: u64,
}

impl Wire {
    fn round_trip<R>(
        &mut self,
        request: &CodecRequest<'_>,
        budget: Duration,
        decode: impl FnOnce(&[u8], u64) -> Result<R, CallError>,
    ) -> Result<R, CallError> {
        let id = self.next_id;
        let line = request_line(request, id).map_err(CallError::Unsent)?;
        self.next_id += 1;
        let method = request.method();
        let method_name = method.as_str();
        if self.requests.send(line).is_err() {
            return Err(CallError::closed_input(method));
        }
        match self.answers.next(budget) {
            Some(LineArrival::Line(answer)) => decode(answer.trim_ascii_end(), id),
            Some(LineArrival::Exceeded) => Err(CallError::Broken(format!(
                "the codec's '{method_name}' answer exceeds the {MAX_CODEC_MESSAGE_BYTES}-byte message cap"
            ))),
            Some(LineArrival::Eof) => Err(CallError::Broken(format!(
                "the codec ended before answering '{method_name}'"
            ))),
            Some(LineArrival::Failed(error)) => Err(CallError::Broken(format!(
                "reading the codec's '{method_name}' answer failed: {error}"
            ))),
            None => Err(CallError::Broken(format!(
                "the codec did not answer '{method_name}' within {budget:?}"
            ))),
        }
    }
}

#[derive(Clone, Copy)]
enum Shutdown {
    Close,
    Kill,
}

impl Session {
    pub(super) fn spawn(command: Command, label: String) -> Result<Self, String> {
        let PipedChild {
            child,
            mut stdin,
            stdout,
            stderr_drain,
        } = child::spawn_command(command).map_err(|error| match error {
            ChildError::NotExecutable { .. } => "its executable is not executable".to_string(),
            error => error.to_string(),
        })?;
        let (requests, lines) = mpsc::channel::<String>();
        let writer = Worker::spawn(move || {
            for line in lines {
                if child::tolerate_closed_pipe(write_line(&mut stdin, &line)).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            label,
            state: SessionState::Live {
                child: ChildProcess::Running(child),
                wire: Wire {
                    requests,
                    writer,
                    drain: stderr_drain,
                    answers: DeadlineReader::spawn(stdout, MAX_CODEC_MESSAGE_BYTES),
                    next_id: 1,
                },
                cache: Box::new(HostSessionCache::default_bounded()),
            },
        })
    }

    /// Whether the session is live and its child is still running; observing an
    /// exited child reaps it and tears the session down to `TornDown`.
    pub(super) fn usable(&mut self) -> bool {
        let exited = match &mut self.state {
            SessionState::TornDown => return false,
            SessionState::Live { child, .. } => child.poll_exit(),
        };
        if exited {
            self.shut_down(Shutdown::Close);
            return false;
        }
        true
    }

    fn call_live<R>(
        &mut self,
        request: &CodecRequest<'_>,
        budget: Duration,
        decode: impl FnOnce(&[u8], u64) -> Result<R, CallError>,
    ) -> Result<R, CallError> {
        let SessionState::Live { wire, .. } = &mut self.state else {
            return Err(CallError::closed_input(request.method()));
        };
        let outcome = wire.round_trip(request, budget, decode);
        if matches!(outcome, Err(CallError::Broken(_))) {
            self.kill();
        }
        outcome
    }

    pub(super) fn exchange<T: DeserializeOwned>(
        &mut self,
        request: &CodecRequest<'_>,
        budget: Duration,
    ) -> Result<T, CallError> {
        self.call_live(request, budget, |answer, id| {
            decode_response(answer, id).map_err(decode_wire_error)
        })
    }

    pub(super) fn exchange_optional<T: DeserializeOwned>(
        &mut self,
        request: &CodecRequest<'_>,
        budget: Duration,
    ) -> Result<Option<T>, CallError> {
        self.call_live(request, budget, |answer, id| {
            match decode_response(answer, id) {
                Ok(decoded) => Ok(Some(decoded)),
                Err(CodecWireError::Rpc(RpcError {
                    code: METHOD_NOT_FOUND,
                    ..
                })) => Ok(None),
                Err(error) => Err(decode_wire_error(error)),
            }
        })
    }

    pub(super) fn with_cache<R>(
        &mut self,
        f: impl FnOnce(&mut HostSessionCache) -> R,
    ) -> Option<R> {
        match &mut self.state {
            SessionState::Live { cache, .. } => Some(f(cache)),
            SessionState::TornDown => None,
        }
    }

    pub(super) fn kill(&mut self) {
        self.shut_down(Shutdown::Kill);
    }

    fn shut_down(&mut self, how: Shutdown) {
        let SessionState::Live { child, wire, .. } =
            std::mem::replace(&mut self.state, SessionState::TornDown)
        else {
            return;
        };
        let Wire {
            requests,
            writer,
            drain,
            ..
        } = wire;
        drop(requests);
        let writer_joined = match how {
            Shutdown::Close => {
                let joined = writer.join_within(STDERR_GRACE);
                child.reap_within(STDERR_GRACE);
                joined
            }
            Shutdown::Kill => {
                child.kill();
                writer.join_within(STDERR_GRACE)
            }
        };
        report_join(&self.label, "stdin writer", writer_joined.map(|()| None));
        report_join(
            &self.label,
            "stderr drain",
            drain
                .join_within(STDERR_GRACE)
                .map(|stderr| stderr_report(&self.label, &stderr)),
        );
    }
}

fn decode_wire_error(error: CodecWireError) -> CallError {
    match error {
        CodecWireError::Codec(refusal) => CallError::Refused(CodecError {
            kind: refusal.kind,
            message: sanitize_error_text(&refusal.message),
        }),
        CodecWireError::CacheMiss { message } => {
            CallError::CacheMiss(sanitize_error_text(&message))
        }
        other => CallError::Broken(sanitize_error_text(&other.to_string())),
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shut_down(Shutdown::Close);
    }
}

#[cfg(test)]
mod state_machine_tests;
