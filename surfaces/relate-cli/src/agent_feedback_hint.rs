//! Once-per-process agent-feedback hint state machine and renderer
//! (LABS-1736, ADR-0588 §4).

use std::sync::{Mutex, MutexGuard};

use chrono::Utc;
use relate_feedback::authorization::{Authorization, FeedbackConsent};
use relate_feedback::report::Category;

use crate::agent_feedback_cmd::{visible_commands, REPORT_RULE, WORD};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum HintState {
    Disabled,
    Armed { command: Option<&'static str> },
    Shown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum HintClaim {
    Nothing,
    Emitted { command: Option<&'static str> },
}

impl HintState {
    fn arm(&mut self) {
        if matches!(self, Self::Disabled) {
            *self = Self::Armed { command: None };
        }
    }

    fn set_run_command(&mut self, word: &'static str) {
        if let Self::Armed { command } = self {
            *command = Some(word);
        }
    }

    fn take(&mut self) -> HintClaim {
        match *self {
            Self::Armed { command } => {
                *self = Self::Shown;
                HintClaim::Emitted { command }
            }
            Self::Disabled | Self::Shown => HintClaim::Nothing,
        }
    }
}

static HINT_STATE: Mutex<HintState> = Mutex::new(HintState::Disabled);

fn hint_state() -> MutexGuard<'static, HintState> {
    HINT_STATE
        .lock()
        .expect("the hint-state lock is never poisoned")
}

/// Arm the once-per-process feedback hint for an agent run.
///
/// Protocol order: `main` calls `arm()` once when agent mode is active,
/// dispatch records the command word via [`set_run_command`], and each
/// process-stderr diagnostic sink calls [`write_hint`] (injected-writer test
/// paths never do).
pub(crate) fn arm() {
    hint_state().arm();
}

/// Record the CLI command word (`&'static str`) for the armed hint's
/// `--command` prefill. No-op unless the hint is currently armed.
pub(crate) fn set_run_command(word: &'static str) {
    hint_state().set_run_command(word);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HintGrant {
    Granted,
    NotGranted,
}

fn hint_grant() -> HintGrant {
    let dir = crate::config_dir::config_dir();
    let consent = dir
        .as_deref()
        .map(FeedbackConsent::load)
        .unwrap_or_default();
    if matches!(
        consent.authorization(Utc::now()),
        Authorization::Authorized { .. }
    ) {
        HintGrant::Granted
    } else {
        HintGrant::NotGranted
    }
}

fn error_hint(error_code: Option<&'static str>) -> Option<String> {
    let command = match hint_state().take() {
        HintClaim::Emitted { command } => command,
        HintClaim::Nothing => return None,
    };
    let grant = hint_grant();
    Some(hint_text(grant, command, error_code))
}

/// Consume the once-per-process latch and emit the agent-feedback hint to
/// `sink` when armed; subsequent calls and non-agent runs are silent no-ops.
/// Called by every process-stderr diagnostic binding (`print_error`, error
/// reporting, usage errors), never by injected-writer test forms.
pub(crate) fn write_hint(sink: &mut dyn std::io::Write, error_code: Option<&'static str>) {
    if let Some(hint) = error_hint(error_code) {
        crate::write_error(sink, hint);
    }
}

fn push_fact(line: &mut String, flag: &str, value: Option<&'static str>) {
    if let Some(value) = value {
        line.push(' ');
        line.push_str(flag);
        line.push(' ');
        line.push_str(value);
    }
}

fn hint_text(
    grant: HintGrant,
    command: Option<&'static str>,
    error_code: Option<&'static str>,
) -> String {
    match grant {
        HintGrant::NotGranted => format!(
            "hint: agent feedback is not enabled — ask the person to run \
             '{}' before drafting a report",
            crate::feedback_cmd::enable_invocation()
        ),
        HintGrant::Granted => {
            let mut line = format!("hint: {REPORT_RULE}:");
            push_fact(&mut line, "relate", Some(WORD));
            push_fact(
                &mut line,
                "--category",
                Some(Category::UnclearError.as_str()),
            );
            push_fact(
                &mut line,
                "--command",
                command.filter(|word| visible_commands().iter().any(|candidate| candidate == word)),
            );
            push_fact(
                &mut line,
                "--error-code",
                error_code.filter(|code| {
                    crate::errors::error_code_names()
                        .iter()
                        .any(|candidate| candidate == code)
                }),
            );
            push_fact(&mut line, "--expected", Some("\"...\""));
            push_fact(&mut line, "--observed", Some("\"...\""));
            line
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_granted_hint_prefills_from_the_closed_sets_only() {
        let line = hint_text(
            HintGrant::Granted,
            Some("query"),
            Some(crate::errors::USAGE_ERROR_CODE),
        );
        assert!(
            line.contains(&format!(
                "relate {WORD} --category unclear_error --command query --error-code {}",
                crate::errors::USAGE_ERROR_CODE
            )),
            "{line}"
        );
        assert!(
            line.contains("show the person") && line.contains("only after their approval"),
            "the consent framing is report-first, approval-gated: {line}"
        );
        let line = hint_text(HintGrant::Granted, Some("feedback"), Some("nope"));
        assert!(
            !line.contains("--command") && !line.contains("--error-code"),
            "unknown words never ride the hint: {line}"
        );
    }

    #[test]
    fn a_missing_grant_nudges_the_persons_enable_and_never_a_draft() {
        let line = hint_text(HintGrant::NotGranted, Some("query"), None);
        assert!(line.contains("relate feedback enable"), "{line}");
        assert!(
            !line.contains("agent-feedback --"),
            "the not-granted hint must not advertise a sendable command: {line}"
        );
    }

    #[test]
    fn hint_state_transitions_and_edge_cases() {
        let mut state = HintState::Disabled;
        state.set_run_command("query");
        assert_eq!(state, HintState::Disabled);
        assert_eq!(state.take(), HintClaim::Nothing);

        state.arm();
        assert_eq!(state, HintState::Armed { command: None });
        state.set_run_command("query");
        assert_eq!(
            state,
            HintState::Armed {
                command: Some("query")
            }
        );
        state.arm();
        assert_eq!(
            state,
            HintState::Armed {
                command: Some("query")
            }
        );

        assert_eq!(
            state.take(),
            HintClaim::Emitted {
                command: Some("query")
            }
        );
        assert_eq!(state, HintState::Shown);
        assert_eq!(state.take(), HintClaim::Nothing);

        state.arm();
        state.set_run_command("info");
        assert_eq!(state, HintState::Shown);
        assert_eq!(state.take(), HintClaim::Nothing);
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub(super) enum HintEvent {
        Arm,
        SetCommand(&'static str),
        Take,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub(super) enum HintFairClass {
        TakeWhileArmed,
    }

    impl kla::Machine for HintState {
        type Event = HintEvent;
        type Output = HintClaim;

        fn step(
            &mut self,
            event: Self::Event,
            out: &mut Vec<Self::Output>,
        ) -> Result<(), kla::Disabled> {
            match event {
                HintEvent::Arm => self.arm(),
                HintEvent::SetCommand(word) => self.set_run_command(word),
                HintEvent::Take => out.push(self.take()),
            }
            Ok(())
        }
    }

    impl kla::Explore for HintState {
        fn events(&self, out: &mut Vec<Self::Event>) {
            out.extend([
                HintEvent::Arm,
                HintEvent::SetCommand("query"),
                HintEvent::SetCommand("info"),
                HintEvent::Take,
            ]);
        }

        fn transition(
            &self,
            event: &Self::Event,
            next: &Self,
            out: &[Self::Output],
        ) -> Result<(), &'static str> {
            if *self == HintState::Shown
                && (*next != HintState::Shown || matches!(out, [HintClaim::Emitted { .. }]))
            {
                return Err("ShownIsAbsorbingAndNeverEmits");
            }
            match event {
                HintEvent::SetCommand(_) if *self == HintState::Disabled => {
                    if *next != HintState::Disabled {
                        return Err("DisabledIgnoresCommand");
                    }
                }
                HintEvent::Take => match *self {
                    HintState::Armed { command } => {
                        if *next != HintState::Shown || out != [HintClaim::Emitted { command }] {
                            return Err("ArmedTakeEmitsCommandAndTransitionsToShown");
                        }
                    }
                    HintState::Disabled | HintState::Shown => {
                        if *next != *self || out != [HintClaim::Nothing] {
                            return Err("NonArmedTakeEmitsNothing");
                        }
                    }
                },
                _ => {}
            }
            Ok(())
        }
    }

    impl kla::Fair for HintState {
        type Class = HintFairClass;

        fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
            match event {
                HintEvent::Take if matches!(self, HintState::Armed { .. }) => {
                    Some(HintFairClass::TakeWhileArmed)
                }
                _ => None,
            }
        }

        fn strong(_: &Self::Class) -> bool {
            false
        }
    }

    #[test]
    fn kla_hint_state_safety_reachability_and_liveness() {
        let init = HintState::Disabled;
        let stats = kla::checker(init)
            .exact()
            .max_states(1_000)
            .check()
            .unwrap();
        assert_eq!(stats.distinct, 5);

        for (label, target) in [
            ("Disabled", HintState::Disabled),
            ("ArmedNone", HintState::Armed { command: None }),
            (
                "ArmedQuery",
                HintState::Armed {
                    command: Some("query"),
                },
            ),
            (
                "ArmedInfo",
                HintState::Armed {
                    command: Some("info"),
                },
            ),
            ("Shown", HintState::Shown),
        ] {
            assert!(
                kla::checker(init)
                    .find(|s, _| *s == target)
                    .unwrap()
                    .is_some(),
                "missing witness: {label}"
            );
        }

        kla::checker(init)
            .exact()
            .max_states(1_000)
            .live(&[kla::Property::leads_to(
                "ArmedEventuallyShown",
                |s: &HintState| matches!(s, HintState::Armed { .. }),
                |s: &HintState| *s == HintState::Shown,
            )])
            .unwrap();
    }
}
