use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use relate_bolt::packstream::{try_struct_msg, Pack};

use crate::bolt::client::tag;
use crate::bolt::client::version::{BoltVersion, MAGIC, PROPOSAL_BYTES};
use crate::bolt::{struct_tag, try_read_msg};

/// What one fake-server connection saw: the client's four handshake
/// proposal slots and every message it sent after them.
pub(super) struct Seen {
    pub(super) proposals: [u8; PROPOSAL_BYTES],
    pub(super) messages: Vec<Pack>,
}

impl Seen {
    pub(super) fn tags(&self) -> Vec<u8> {
        self.messages.iter().map(struct_tag).collect()
    }
}

fn is_peer_close(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::UnexpectedEof
            | ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::BrokenPipe
    )
}

fn io_step<T>(result: std::io::Result<T>, op: &str) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(err) if is_peer_close(&err) => None,
        Err(err) => panic!("fake server {op} failed: {err}"),
    }
}

/// Running loopback fake Bolt server and its join handle.
pub(super) struct FakeServer {
    addr: String,
    handle: std::thread::JoinHandle<Seen>,
}

impl FakeServer {
    pub(super) fn addr(&self) -> &str {
        &self.addr
    }

    pub(super) fn finish(self) -> Seen {
        self.handle.join().unwrap()
    }

    pub(super) fn tags(self) -> Vec<u8> {
        self.finish().tags()
    }
}

#[derive(Clone, Copy)]
enum Teardown {
    Drop,
    WaitForPeerClose,
}

/// Binds a loopback listener, accepts one Bolt connection answering `version`,
/// and runs `serve_until_goodbye` over `replies`.
fn spawn_server(
    version: BoltVersion,
    mut replies: impl Iterator<Item = Vec<u8>> + Send + 'static,
    teardown: Teardown,
) -> FakeServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let mut magic = [0u8; MAGIC.len()];
        stream.read_exact(&mut magic).unwrap();
        assert_eq!(magic, MAGIC, "the client opens with the Bolt magic");
        let mut proposals = [0u8; PROPOSAL_BYTES];
        stream.read_exact(&mut proposals).unwrap();
        stream.write_all(&version.wire()).unwrap();
        let messages = serve_until_goodbye(&mut stream, &mut replies, teardown);
        Seen {
            proposals,
            messages,
        }
    });
    FakeServer { addr, handle }
}

fn serve_4_4(replies: Vec<Vec<u8>>, teardown: Teardown) -> FakeServer {
    let replies = std::iter::once(msg_success(vec![])).chain(replies);
    spawn_server(BoltVersion::V4_4, replies, teardown)
}

/// Exchange loop: records every client message and writes the next reply from
/// `replies` per message until GOODBYE or peer disconnect. Under
/// `Teardown::WaitForPeerClose`, exhausting `replies` breaks and waits for the
/// client's EOF/close; under `Teardown::Drop`, exhausting `replies` panics.
fn serve_until_goodbye(
    stream: &mut TcpStream,
    replies: &mut impl Iterator<Item = Vec<u8>>,
    teardown: Teardown,
) -> Vec<Pack> {
    let mut received = Vec::new();
    while let Some(msg) = io_step(try_read_msg(stream), "read") {
        let goodbye = struct_tag(&msg) == tag::GOODBYE;
        received.push(msg);
        if goodbye {
            break;
        }
        let Some(reply) = replies.next() else {
            match teardown {
                Teardown::WaitForPeerClose => {
                    let mut byte = [0u8; 1];
                    if let Some(n) = io_step(stream.read(&mut byte), "close read") {
                        assert_eq!(n, 0, "expected EOF on peer close, got {n} byte(s)");
                    }
                    break;
                }
                Teardown::Drop => panic!(
                    "fake server script exhausted after {} message(s): unexpected {:?}",
                    received.len() - 1,
                    received.last()
                ),
            }
        };
        if io_step(stream.write_all(&reply), "write").is_none() {
            break;
        }
    }
    received
}

/// A one-connection fake Bolt server: answers the handshake with `version`,
/// then every message up to GOODBYE with SUCCESS `{}` — the 4.4-only
/// server no live fixture provides, since the spawned `relate serve`
/// speaks both versions.
pub(super) fn fake_server(version: BoltVersion) -> FakeServer {
    spawn_server(
        version,
        std::iter::repeat_with(|| msg_success(vec![])),
        Teardown::Drop,
    )
}

/// A one-connection Bolt 4.4 server that answers the handshake and HELLO with
/// SUCCESS `{}`, swallows the client's statement and never answers it: only
/// the client's read timeout (or its close) ends the wait.
pub(super) fn stalled_server() -> FakeServer {
    serve_4_4(Vec::new(), Teardown::WaitForPeerClose)
}

/// A one-connection Bolt 4.4 server that answers HELLO with SUCCESS `{}` and
/// then serves `replies` in order to subsequent client messages.
pub(super) fn scripted_server(replies: Vec<Vec<u8>>) -> FakeServer {
    serve_4_4(replies, Teardown::Drop)
}

pub(super) fn msg_success(entries: Vec<(Pack, Pack)>) -> Vec<u8> {
    try_struct_msg(tag::SUCCESS, vec![Pack::Map(entries)]).unwrap()
}

pub(super) fn msg_bookmark_success(bookmark: &str) -> Vec<u8> {
    msg_success(vec![(
        Pack::String("bookmark".into()),
        Pack::String(bookmark.into()),
    )])
}

pub(super) fn msg_record(fields: Vec<Pack>) -> Vec<u8> {
    try_struct_msg(tag::RECORD, vec![Pack::List(fields)]).unwrap()
}

pub(super) fn failure_payload(code: &str, message: &str) -> Vec<u8> {
    relate_bolt::packstream::encode(&Pack::Struct {
        tag: tag::FAILURE,
        fields: vec![Pack::Map(vec![
            (Pack::String("code".into()), Pack::String(code.into())),
            (Pack::String("message".into()), Pack::String(message.into())),
        ])],
    })
    .unwrap()
}

pub(super) fn msg_failure(code: &str, message: &str) -> Vec<u8> {
    relate_bolt::packstream::chunk_message(&failure_payload(code, message))
}

pub(super) fn msg_ignored() -> Vec<u8> {
    try_struct_msg(tag::IGNORED, vec![]).unwrap()
}
