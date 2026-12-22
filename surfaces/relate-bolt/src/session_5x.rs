//! The 5.x session leg (ADR-0484): HELLO without auth (decision 3), LOGON and
//! LOGOFF (decision 4), and TELEMETRY (decision 5).

use super::*;

fn validate_hello_5x(fields: &[Pack]) -> Result<NotificationConfig, String> {
    if !bolt_agent_is_string_map(fields) {
        return Err(BOLT_AGENT_REQUIRED.to_string());
    }
    NotificationConfig::parse(fields, 0)
        .map_err(|parse_failure| illegal_value_for_field(&parse_failure))
}

fn hello_5x_metadata(meta: &SessionMeta, config: &ConnConfig) -> summary::Metadata {
    summary::hello(
        &config.server_identity,
        &meta.connection_id,
        config.limits.keep_alive_interval,
        vec![summary::telemetry_opt_out_hint()],
    )
}

pub(super) fn hello_5x<W: Write>(
    meta: &mut SessionMeta,
    state: SessionState,
    stream: &mut W,
    fields: &[Pack],
    config: &ConnConfig,
) -> StepOutcome {
    let notifications = match validate_hello_5x(fields) {
        Ok(notifications) => notifications,
        Err(message) => return reject_hello(state.into_conn(), stream, &message),
    };
    meta.notifications = notifications;
    let metadata = hello_5x_metadata(meta, config);
    let next = match state {
        SessionState::AwaitingHello { conn } => SessionState::AwaitingLogon {
            inner: Box::new(OpenState::Ready { conn }),
        },
        state @ SessionState::Open(_) => state,
        other @ (SessionState::HelloRejected { .. } | SessionState::AwaitingLogon { .. }) => {
            return StepOutcome::Close(other);
        }
    };
    step_result(
        next,
        send_success(stream, metadata).map(|()| Step::Continue),
    )
}

pub(super) fn logon<W: Write>(
    inner: OpenState,
    stream: &mut W,
    fields: &[Pack],
    config: &ConnConfig,
) -> StepOutcome {
    match check_credentials(stream, fields, config, LOGON_UNAUTHORIZED) {
        Ok(AuthVerdict::Verified) => {}
        Ok(AuthVerdict::Rejected) => {
            return StepOutcome::Close(SessionState::AwaitingLogon {
                inner: Box::new(inner),
            });
        }
        Err(error) => {
            return StepOutcome::Fatal {
                state: SessionState::AwaitingLogon {
                    inner: Box::new(inner),
                },
                error: error.into(),
            };
        }
    }
    let open = match config.auth.verified_principal() {
        Some(user) => inner.set_principal(user),
        None => inner,
    };
    step_result(
        SessionState::Open(open),
        send_success(stream, vec![]).map(|()| Step::Continue),
    )
}

pub(super) fn logoff<W: Write>(open: OpenState, stream: &mut W) -> StepOutcome {
    step_result(
        SessionState::AwaitingLogon {
            inner: Box::new(open),
        },
        send_success(stream, vec![]).map(|()| Step::Continue),
    )
}

pub(super) fn telemetry<W: Write>(open: OpenState, stream: &mut W, fields: &[Pack]) -> StepOutcome {
    match fields.first() {
        Some(Pack::Int(api)) if (0..=3).contains(api) => step_result(
            SessionState::Open(open),
            send_success(stream, vec![]).map(|()| Step::Continue),
        ),
        Some(Pack::Int(api)) => fail_with_code(
            open.into_conn(),
            stream,
            UNKNOWN_ERROR_CODE,
            &format!(
                "org.neo4j.packstream.error.reader.PackstreamReaderException: \
                 Unknown driver interface type {api}"
            ),
        ),
        Some(other) => fail_with_code(
            open.into_conn(),
            stream,
            REQUEST_INVALID_CODE,
            &format!(
                "Unexpected type: Expected INT but got {}",
                other.kind_name().to_uppercase()
            ),
        ),
        None => fail_with_code(
            open.into_conn(),
            stream,
            REQUEST_INVALID_CODE,
            "missing TELEMETRY api (TELEMETRY api must be an Int)",
        ),
    }
}
