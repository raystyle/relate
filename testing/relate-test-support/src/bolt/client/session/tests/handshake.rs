use relate_bolt::packstream::Pack;

use crate::bolt::{expect_struct, expect_tagged_map, field};

use super::super::super::messages::USER_AGENT;
use super::super::super::version::PROPOSAL_BYTES;
use super::super::{tag, BoltVersion, Session};
use super::server::fake_server;

const TEST_PRINCIPAL: &str = "relate";

#[derive(Clone, Copy)]
enum BasicAuthField {
    Scheme,
    Principal,
    Credentials,
}

impl BasicAuthField {
    const ALL: [Self; 3] = [Self::Scheme, Self::Principal, Self::Credentials];

    const fn key(self) -> &'static str {
        match self {
            Self::Scheme => "scheme",
            Self::Principal => "principal",
            Self::Credentials => "credentials",
        }
    }

    fn expected<'a>(self, (principal, credential): (&'a str, &'a str)) -> &'a str {
        match self {
            Self::Scheme => "basic",
            Self::Principal => principal,
            Self::Credentials => credential,
        }
    }
}

struct Exchange {
    proposals: [u8; PROPOSAL_BYTES],
    frames: HandshakeFrames,
}

#[derive(Debug)]
enum HandshakeFrames {
    HelloOnly { hello: Pack },
    HelloAndLogon { hello: Pack, logon: Pack },
}

fn parse_exchange(version: BoltVersion, mut messages: Vec<Pack>) -> HandshakeFrames {
    let goodbye = messages.pop().expect("handshake must end with GOODBYE");
    assert!(
        expect_struct(goodbye, tag::GOODBYE).is_empty(),
        "GOODBYE takes no fields"
    );
    let mut body = messages.into_iter();
    let hello = expect_tagged_map(
        body.next().expect("handshake must start with HELLO"),
        tag::HELLO,
    );
    let middle: Vec<Pack> = body.collect();
    if version.speaks_5x() {
        let [logon] = <[Pack; 1]>::try_from(middle).unwrap_or_else(|extra| {
            panic!("{version:?} handshake: expected one LOGON between HELLO and GOODBYE, got {extra:?}")
        });
        HandshakeFrames::HelloAndLogon {
            hello,
            logon: expect_tagged_map(logon, tag::LOGON),
        }
    } else {
        assert!(
            middle.is_empty(),
            "{version:?} handshake: expected no messages between HELLO and GOODBYE, got {middle:?}"
        );
        HandshakeFrames::HelloOnly { hello }
    }
}

/// Returns a runtime-derived credential containing no source literal, proving
/// auth assertions check pass-through rather than an echoed constant.
fn runtime_credential() -> String {
    std::process::id().to_string()
}

/// Connects to a fake server advertising `version`, verifies the negotiated
/// version and wire handshake shape (including GOODBYE), and returns the
/// decoded exchange.
fn handshake_exchange(version: BoltVersion, auth: Option<(&str, &str)>) -> Exchange {
    let server = fake_server(version);
    let session = Session::connect_with_auth(server.addr(), auth).unwrap();
    assert_eq!(session.version(), version);
    session.goodbye().unwrap();
    let seen = server.finish();
    Exchange {
        proposals: seen.proposals,
        frames: parse_exchange(version, seen.messages),
    }
}

fn assert_no_auth_in_hello(hello: &Pack) {
    for entry in BasicAuthField::ALL {
        assert!(
            hello.get(entry.key()).is_none(),
            "the 5.x HELLO does not authenticate"
        );
    }
}

fn assert_basic_token(map: &Pack, auth: (&str, &str)) {
    for entry in BasicAuthField::ALL {
        assert_eq!(field(map, entry.key()), entry.expected(auth));
    }
}

/// ADR-0484 decision 2: the handshake proposes 5.4 first and 4.4 second,
/// and a 5.4 reply opens the 5.x auth flow — the HELLO carries
/// `user_agent` and `bolt_agent` only, and the anonymous connect's LOGON
/// sends the `none` scheme.
#[test]
fn connect_proposes_5_4_first_and_logs_on_with_none() {
    let exchange = handshake_exchange(BoltVersion::V5_4, None);
    assert_eq!(
        exchange.proposals,
        [0, 0, 4, 5, 0, 0, 4, 4, 0, 0, 0, 0, 0, 0, 0, 0],
        "Bolt 5.4, then the 4.4 fallback, then two empty slots"
    );
    let HandshakeFrames::HelloAndLogon { hello, logon } = exchange.frames else {
        panic!("V5_4 handshake must yield HelloAndLogon");
    };
    assert_eq!(field(&hello, "user_agent"), USER_AGENT);
    assert!(
        hello.get("bolt_agent").is_some(),
        "a 5.x HELLO carries the required bolt_agent map"
    );
    assert_no_auth_in_hello(&hello);
    assert_eq!(field(&logon, "scheme"), "none");
}

/// ADR-0484 decisions 3 and 4: connect mode's credentials are not in the
/// 5.x HELLO either — they ride the LOGON's `basic` token.
#[test]
fn connect_with_auth_logs_on_with_the_basic_token() {
    let credential = runtime_credential();
    let auth = (TEST_PRINCIPAL, credential.as_str());
    let HandshakeFrames::HelloAndLogon { hello, logon } =
        handshake_exchange(BoltVersion::V5_4, Some(auth)).frames
    else {
        panic!("V5_4 handshake must yield HelloAndLogon");
    };
    assert_no_auth_in_hello(&hello);
    assert_basic_token(&logon, auth);
}

/// The 4.4 fallback: a server answering 4.4 gets the 4.4 shape — the
/// credentials in the HELLO map and no LOGON at all (ADR-0126).
#[test]
fn connect_falls_back_to_4_4_and_carries_the_credentials_in_the_hello() {
    let credential = runtime_credential();
    let auth = (TEST_PRINCIPAL, credential.as_str());
    let HandshakeFrames::HelloOnly { hello } =
        handshake_exchange(BoltVersion::V4_4, Some(auth)).frames
    else {
        panic!("V4_4 handshake must yield HelloOnly");
    };
    assert_basic_token(&hello, auth);
    assert!(
        hello.get("bolt_agent").is_none(),
        "bolt_agent is a 5.x HELLO key"
    );
}
