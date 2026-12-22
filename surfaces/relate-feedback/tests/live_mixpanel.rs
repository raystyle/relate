//! Live probe of the Mixpanel `/track` write path the CLI's usage metrics and
//! agent feedback both depend on: one real event, over the real network, to
//! the compiled-in project, and the answer must say the event was recorded.
//!
//! The probe is `#[ignore]`d so no offline or default `cargo test` run
//! touches the network. The `Mixpanel write probe` workflow runs it with
//! `--ignored` on the PRs that touch this crate, on a daily schedule, and on
//! demand, so a dead endpoint, a rejected token, or a changed `/track`
//! contract turns that workflow red.
//!
//! Telemetry is enabled for this test and only this one. CI workflows set
//! `DO_NOT_TRACK=1`, and a developer's shell may too; the probe never reads
//! the process environment. It resolves the opt-out layers against its own
//! injected environment (`RELATE_TELEMETRY=on`, no `DO_NOT_TRACK`) and
//! hands the verdict to the one send function, which refuses unless it is
//! "enabled", the same resolve-then-send order the CLI's callers follow.
//! The injected environment is what keeps the process's own `DO_NOT_TRACK`
//! out of the verdict.
//!
//! Run it: `cargo test -p relate-feedback --test live_mixpanel -- --ignored`.

#![forbid(unsafe_code)]

use std::thread::sleep;
use std::time::Duration;

use relate_feedback::client::{resolve_endpoint, Client, Reply};
use relate_feedback::ids::uuid_v4;
use relate_feedback::opt_out::{resolve, EffectiveState};
use relate_feedback::sender::PROJECT_TOKEN;
use relate_feedback::state::ConfigTelemetry;
use serde_json::{json, Value};

/// The probe's own event name: the production streams' names
/// (`RELATE-CLI_*`) stay uncontaminated, and a dashboard filters the probe
/// out by name.
const PROBE_EVENT: &str = "RELATE-CLI_CI_WRITE_PROBE";

/// Attempts for a transient failure (no answer, deadline, 5xx). A refusal
/// is never retried: the sink answered, and the answer will not change.
const ATTEMPTS: u32 = 3;

/// The pause between attempts: the retry budget is `ATTEMPTS` of these.
const RETRY_DELAY: Duration = Duration::from_secs(3);

fn probe_envelope(token: &str) -> Value {
    json!({
        "event": PROBE_EVENT,
        "properties": {
            "token": token,
            "distinct_id": "relate-ci-write-probe",
            "$insert_id": uuid_v4(),
            "source": "ci",
        }
    })
}

/// Whether the sink gave an answer a retry cannot change. Exhaustive, so a
/// new `Reply` variant must be classified here.
fn answered(reply: Reply) -> bool {
    match reply {
        Reply::Accepted | Reply::Rejected => true,
        Reply::ServerError | Reply::Unreachable | Reply::TimedOut => false,
    }
}

/// POST one probe event, retrying only transient failures. The batch is
/// built once: every attempt re-sends the same `$insert_id`, so a retry
/// after a timeout that actually landed is deduplicated by the sink.
fn send(state: EffectiveState, token: &str) -> Reply {
    // The gate every production caller applies before a send, held at the
    // one place this test sends.
    assert!(
        state.enabled(),
        "the probe must run with telemetry enabled, got {}",
        state.status_line()
    );
    let endpoint = resolve_endpoint(None).expect("the default endpoint is allowed");
    let client = Client::new(endpoint);
    let batch = [probe_envelope(token)];
    let mut reply = client.post(&batch);
    for _ in 1..ATTEMPTS {
        if answered(reply) {
            break;
        }
        sleep(RETRY_DELAY);
        reply = client.post(&batch);
    }
    reply
}

#[test]
#[ignore = "live network: writes one probe event to the Mixpanel project"]
fn the_compiled_in_project_accepts_a_write() {
    // Telemetry on for this test, whatever the process environment says.
    let env = |name: &str| (name == "RELATE_TELEMETRY").then(|| "on".to_string());
    let state = resolve(&env, ConfigTelemetry::Missing);
    assert_eq!(
        send(state, PROJECT_TOKEN),
        Reply::Accepted,
        "Mixpanel /track did not record the probe event under the compiled-in project token"
    );
}
