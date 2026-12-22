//! Shared play-mode state machine for games with an autopilot demo (`.dash`, `.snake`).

use std::num::NonZeroU32;

use super::term::{Flow, Key};
use crate::Refusal;

pub(crate) const DEMO_RESTART_TICKS: NonZeroU32 =
    NonZeroU32::new(15).expect("DEMO_RESTART_TICKS is non-zero");

pub(crate) fn tick_down(ticks: NonZeroU32) -> Option<NonZeroU32> {
    NonZeroU32::new(ticks.get() - 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TurnState {
    Playing,
    Over,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlayMode {
    Interactive,
    Demo {
        restart_countdown: Option<NonZeroU32>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModeAction {
    Autopilot,
    Restart,
    Steer(Key),
}

impl PlayMode {
    pub(crate) fn demo() -> PlayMode {
        PlayMode::Demo {
            restart_countdown: None,
        }
    }

    pub(crate) fn is_demo(self) -> bool {
        matches!(self, PlayMode::Demo { .. })
    }

    pub(crate) fn from_args(args: &[&str], usage: &'static str) -> Result<PlayMode, Refusal> {
        match args {
            [] => Ok(PlayMode::Interactive),
            ["demo"] => Ok(PlayMode::demo()),
            _ => Err(Refusal::Usage(usage)),
        }
    }

    pub(crate) fn route_key(
        self,
        key: Key,
        state: TurnState,
        act: impl FnOnce(ModeAction),
    ) -> Flow {
        if matches!(key, Key::Char('q') | Key::Esc) {
            return Flow::Quit;
        }
        if self.is_demo() {
            return Flow::Continue;
        }
        if key == Key::Char('r') && state == TurnState::Over {
            act(ModeAction::Restart);
        } else {
            act(ModeAction::Steer(key));
        }
        Flow::Continue
    }

    pub(crate) fn tick(&mut self, state: TurnState) -> Option<ModeAction> {
        let PlayMode::Demo { restart_countdown } = self else {
            return None;
        };
        match state {
            TurnState::Playing => {
                *restart_countdown = None;
                Some(ModeAction::Autopilot)
            }
            TurnState::Over => {
                let remaining = restart_countdown.unwrap_or(DEMO_RESTART_TICKS);
                *restart_countdown = tick_down(remaining);
                restart_countdown.is_none().then_some(ModeAction::Restart)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_args_parses_interactive_demo_and_rejects_extra_args() {
        assert_eq!(PlayMode::from_args(&[], "u"), Ok(PlayMode::Interactive));
        assert_eq!(PlayMode::from_args(&["demo"], "u"), Ok(PlayMode::demo()));
        assert_eq!(
            PlayMode::from_args(&["other"], "u"),
            Err(Refusal::Usage("u"))
        );
        assert!(!PlayMode::Interactive.is_demo());
        assert!(PlayMode::demo().is_demo());
    }

    #[test]
    fn route_key_handles_quit_demo_restart_and_steering() {
        let dispatch = |mode: PlayMode, key: Key, state: TurnState| {
            let mut got = None;
            let flow = mode.route_key(key, state, |a| got = Some(a));
            (flow, got)
        };

        for mode in [PlayMode::Interactive, PlayMode::demo()] {
            for state in [TurnState::Playing, TurnState::Over] {
                assert_eq!(dispatch(mode, Key::Char('q'), state), (Flow::Quit, None));
                assert_eq!(dispatch(mode, Key::Esc, state), (Flow::Quit, None));
            }
        }
        assert_eq!(
            dispatch(PlayMode::demo(), Key::Up, TurnState::Playing),
            (Flow::Continue, None)
        );
        assert_eq!(
            dispatch(PlayMode::demo(), Key::Char('r'), TurnState::Over),
            (Flow::Continue, None)
        );
        assert_eq!(
            dispatch(PlayMode::Interactive, Key::Char('r'), TurnState::Playing),
            (Flow::Continue, Some(ModeAction::Steer(Key::Char('r'))))
        );
        assert_eq!(
            dispatch(PlayMode::Interactive, Key::Char('r'), TurnState::Over),
            (Flow::Continue, Some(ModeAction::Restart))
        );
        assert_eq!(
            dispatch(PlayMode::Interactive, Key::Up, TurnState::Playing),
            (Flow::Continue, Some(ModeAction::Steer(Key::Up)))
        );
    }

    #[test]
    fn interactive_mode_never_acts_on_tick() {
        let mut mode = PlayMode::Interactive;
        assert_eq!(mode.tick(TurnState::Playing), None);
        assert_eq!(mode.tick(TurnState::Over), None);
        assert_eq!(mode, PlayMode::Interactive);
    }

    #[test]
    fn demo_mode_autopilots_while_playing_and_restarts_after_countdown() {
        let mut mode = PlayMode::demo();
        assert_eq!(mode.tick(TurnState::Playing), Some(ModeAction::Autopilot));
        assert_eq!(mode, PlayMode::demo());

        for remaining in (1..DEMO_RESTART_TICKS.get()).rev() {
            assert_eq!(mode.tick(TurnState::Over), None);
            assert_eq!(
                mode,
                PlayMode::Demo {
                    restart_countdown: Some(NonZeroU32::new(remaining).expect("remaining > 0")),
                }
            );
        }

        assert_eq!(mode.tick(TurnState::Over), Some(ModeAction::Restart));
        assert_eq!(mode, PlayMode::demo());
    }

    #[test]
    fn demo_resumes_autopilot_if_game_returns_to_playing() {
        let mut mode = PlayMode::demo();
        assert_eq!(mode.tick(TurnState::Over), None);
        assert!(matches!(
            mode,
            PlayMode::Demo {
                restart_countdown: Some(_),
            }
        ));
        assert_eq!(mode.tick(TurnState::Playing), Some(ModeAction::Autopilot));
        assert_eq!(mode, PlayMode::demo());
    }
}
