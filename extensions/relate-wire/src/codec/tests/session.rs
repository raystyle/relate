use std::io;

use crate::jsonrpc::PARSE_ERROR;

use super::*;

struct FailingWriter;

impl io::Write for FailingWriter {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn assert_refused(
    outcome: Result<(), SessionError>,
    response: &str,
    id: u64,
    expected_code: i64,
    expected_message: &str,
) {
    assert!(matches!(
        outcome,
        Err(SessionError::Refused { code, ref message })
            if code == expected_code && message == expected_message
    ));
    assert!(matches!(
        decode_response::<Value>(response.trim_end().as_bytes(), id),
        Err(CodecWireError::Rpc(RpcError { code, ref message }))
            if code == expected_code && message == expected_message
    ));
}

fn assert_failed_refusal(outcome: Result<(), SessionError>, response: &str, id: u64) {
    assert_refused(
        outcome,
        response,
        id,
        INVALID_REQUEST,
        "the session has failed",
    );
}

#[test]
fn a_refusal_ends_the_session_with_its_code() {
    let line = format!("{}\n", decode_line(1, &files(), None));
    let mut out = Vec::new();
    let outcome = serve_session(line.as_bytes(), &mut out, fake_session());
    assert_refused(
        outcome,
        &String::from_utf8(out).unwrap(),
        1,
        INVALID_REQUEST,
        "'decode' before 'initialize'",
    );
}

#[test]
fn failed_open_transitions_to_failed_without_panicking_on_retry() {
    let mut session = Session::new(
        Box::new(|_: &CodecSettings| -> Result<Fake, FolderCodecError> {
            Err(CodecError::malformed("bad settings").into())
        }),
        MAX_CODEC_MESSAGE_BYTES,
    );

    let (first, first_out) = answer_one(&mut session, &init_line(1));
    assert!(matches!(
        first,
        Err(SessionError::Refused {
            code: CODEC_MALFORMED,
            ref message,
        }) if message == "bad settings"
    ));
    assert_eq!(
        decode_response::<InitializeResult>(first_out.trim_end().as_bytes(), 1),
        Err(CodecWireError::Codec(CodecError::malformed("bad settings")))
    );

    let (second, second_out) = answer_one(&mut session, &init_line(2));
    assert_failed_refusal(second, &second_out, 2);

    let (third, third_out) = answer_one(&mut session, &select_line(3, &[], None));
    assert_failed_refusal(third, &third_out, 3);
}

#[test]
fn foreign_protocol_transitions_to_failed_and_blocks_subsequent_initialize() {
    let mut session = fake_session();
    let foreign = CodecRequest::Initialize(InitializeParams {
        protocol: "relate-codec/2".into(),
        settings: Cow::Owned(CodecSettings::default()),
    })
    .to_line(1)
    .unwrap();

    let (first, first_out) = answer_one(&mut session, &foreign);
    assert_refused(
        first,
        &first_out,
        1,
        INVALID_PARAMS,
        &format!(
            "unsupported codec protocol 'relate-codec/2': this codec speaks '{CODEC_PROTOCOL}'"
        ),
    );

    let (second, second_out) = answer_one(&mut session, &init_line(2));
    assert_failed_refusal(second, &second_out, 2);
}

#[test]
fn request_before_initialize_transitions_to_failed() {
    let mut session = fake_session();

    let (first, first_out) = answer_one(&mut session, &select_line(1, &[], None));
    assert_refused(
        first,
        &first_out,
        1,
        INVALID_REQUEST,
        "'select' before 'initialize'",
    );

    let (second, second_out) = answer_one(&mut session, &init_line(2));
    assert_failed_refusal(second, &second_out, 2);
}

#[test]
fn duplicate_initialize_transitions_to_failed() {
    let mut session = fake_session();
    assert!(answer_one(&mut session, &init_line(1)).0.is_ok());

    let (dup, dup_out) = answer_one(&mut session, &init_line(2));
    assert_refused(
        dup,
        &dup_out,
        2,
        INVALID_REQUEST,
        "the session is already initialized",
    );

    let (after_dup, after_dup_out) = answer_one(&mut session, &select_line(3, &[], None));
    assert_failed_refusal(after_dup, &after_dup_out, 3);
}

#[test]
fn a_malformed_line_transitions_an_initialized_session_to_failed() {
    let mut session = fake_session();
    assert!(answer_one(&mut session, &init_line(1)).0.is_ok());

    let (malformed, _) = answer_one(&mut session, "not json");
    assert!(matches!(
        malformed,
        Err(SessionError::Refused {
            code: PARSE_ERROR,
            ref message,
        }) if message.starts_with("malformed JSON-RPC message: ")
    ));

    let (after_bad, after_bad_out) = answer_one(&mut session, &select_line(2, &[], None));
    assert_failed_refusal(after_bad, &after_bad_out, 2);
}

#[test]
fn codec_refusal_keeps_session_initialized() {
    let mut session = fake_session();
    assert!(answer_one(&mut session, &init_line(1)).0.is_ok());

    let (refused, refused_out) = answer_one(&mut session, &decode_line(2, &[], None));
    assert!(refused.is_ok());
    assert_eq!(
        decode_response::<CodecGraph>(refused_out.trim_end().as_bytes(), 2),
        Err(CodecWireError::Codec(CodecError::malformed("no files")))
    );

    let (still_ok, still_ok_out) =
        answer_one(&mut session, &select_line(3, &["a.txt".into()], None));
    assert!(still_ok.is_ok());
    let selected: SelectResult = decode_response(still_ok_out.trim_end().as_bytes(), 3).unwrap();
    assert_eq!(selected.paths, ["a.txt"]);
}

#[test]
fn write_failure_transitions_initialized_session_to_failed() {
    let mut session = fake_session();
    assert!(answer_one(&mut session, &init_line(1)).0.is_ok());

    let write_err = session.answer(select_line(2, &[], None).as_bytes(), &mut FailingWriter);
    assert!(matches!(write_err, Err(SessionError::Write { .. })));

    let (after_write_err, after_write_err_out) =
        answer_one(&mut session, &select_line(3, &[], None));
    assert_failed_refusal(after_write_err, &after_write_err_out, 3);
}

#[test]
fn non_cached_call_before_initialize_and_after_failure_uses_session_gate() {
    let mut session = fake_session();
    let req = CodecRequest::implicit_keys(&CodecState::default())
        .to_line(1)
        .unwrap();

    let (first, first_out) = answer_one(&mut session, &req);
    assert_refused(
        first,
        &first_out,
        1,
        INVALID_REQUEST,
        "'implicitKeys' before 'initialize'",
    );

    let retry = CodecRequest::implicit_keys(&CodecState::default())
        .to_line(2)
        .unwrap();
    let (second, second_out) = answer_one(&mut session, &retry);
    assert_failed_refusal(second, &second_out, 2);
}
