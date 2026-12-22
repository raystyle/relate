//! Follower health state machine: live (transient / recovering) vs terminal.

use crate::Error;

/// Failure raised while applying one WAL record onto the follower's store or
/// in-memory graph.
#[derive(Debug, Clone)]
pub(crate) enum ApplyFailure {
    Record(Error),
    Apply(Error),
    Cursor(Error),
}

impl ApplyFailure {
    fn error(&self) -> &Error {
        match self {
            Self::Record(err) | Self::Apply(err) | Self::Cursor(err) => err,
        }
    }
}

impl std::fmt::Display for ApplyFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Record(err) => write!(f, "folder store replay failed: {err}"),
            Self::Apply(err) => write!(f, "redo apply failed: {err}"),
            Self::Cursor(err) => write!(f, "follow cursor commit failed: {err}"),
        }
    }
}

/// Both typed causes of a failed partial-apply recovery: the reload error
/// that prevented recovery and the apply failure that triggered it.
#[derive(Debug, Clone)]
pub(crate) struct RecoveryFailure {
    pub(crate) reload: Error,
    pub(crate) apply: ApplyFailure,
}

/// Follower health while still live (retries and clears are allowed).
pub(crate) enum LiveHealth {
    /// Clean: polls may retry and readers see no follow error.
    Healthy,
    /// The last transient failure; retrying and clearing are allowed.
    Transient(Error),
    /// A partial batch apply is reloading from disk; readers are fenced with
    /// the apply failure's typed error until `reload` swaps in a clean graph.
    Recovering(ApplyFailure),
}

impl LiveHealth {
    fn error(&self) -> Option<&Error> {
        match self {
            Self::Healthy => None,
            Self::Transient(error) => Some(error),
            Self::Recovering(apply) => Some(apply.error()),
        }
    }
}

/// Terminal cause of a permanently stopped follower (no retry, no clear).
pub(crate) enum TerminalCause {
    /// Deliberately yielded for host reopen (`FOLLOW_GAP`, ADR-0441).
    Yielded(Error),
    /// A partial batch apply failed and its recovery reload also failed;
    /// carries both typed causes.
    RecoveryFailed(RecoveryFailure),
}

impl TerminalCause {
    fn error(&self) -> &Error {
        match self {
            Self::Yielded(error) => error,
            Self::RecoveryFailed(failure) => &failure.reload,
        }
    }
}

/// The follower's health state: either `Live` (transient transitions allowed)
/// or `Terminal` (sticky forever, never downgraded or cleared).
pub(crate) enum FollowHealth {
    Live(LiveHealth),
    Terminal(TerminalCause),
}

impl FollowHealth {
    pub(crate) fn healthy() -> Self {
        Self::Live(LiveHealth::Healthy)
    }

    pub(crate) fn is_failed(&self) -> bool {
        matches!(self, Self::Terminal(_))
    }

    pub(crate) fn is_yielded(&self) -> bool {
        matches!(self, Self::Terminal(TerminalCause::Yielded(_)))
    }

    pub(crate) fn error(&self) -> Option<&Error> {
        match self {
            Self::Live(live) => live.error(),
            Self::Terminal(cause) => Some(cause.error()),
        }
    }

    /// Transition the live health state; a terminal follower ignores live
    /// updates so its cause is never downgraded or cleared.
    pub(crate) fn set_live(&mut self, next: LiveHealth) {
        if let Self::Live(live) = self {
            *live = next;
        }
    }

    /// Enter the terminal failed state permanently; once terminal, later
    /// writes are ignored so the first terminal cause stays sticky forever.
    pub(crate) fn set_terminal(&mut self, cause: TerminalCause) {
        if matches!(self, Self::Live(_)) {
            *self = Self::Terminal(cause);
        }
    }
}
