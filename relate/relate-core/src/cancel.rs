//! Cooperative query cancellation (ADR-0111).
//!
//! A [`CancelToken`] is a shared flag. A caller (for example a transport
//! enforcing a query timeout or handling a disconnect) holds one handle and
//! cancels it; the thread executing the query holds a cloned handle and stops
//! at its next cancellation check with a typed error whose message contains
//! `"query cancelled"`.

use std::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};

/// A cooperative cancellation flag shared between a query's caller and the
/// worker executing it (ADR-0111).
///
/// Cloning shares the same underlying flag, so a transport can cancel a query
/// it did not start. A `CancelToken` that is never cancelled lets a query run
/// to completion, which is how [`crate::Error`]'s callers that do not care
/// about cancellation use it.
///
/// ```
/// use relate_core::CancelToken;
///
/// let token = CancelToken::new();
/// assert!(!token.is_cancelled());
/// let transport = token.clone();
/// transport.cancel();
/// assert!(token.is_cancelled());
/// ```
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    state: Arc<TokenState>,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum CancelState {
    Running = 0,
    Cancelled = 1,
    TimedOut = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum CancelCause {
    External,
    TimedOut,
}

#[cfg(test)]
impl CancelCause {
    const ALL: [Self; 2] = [Self::External, Self::TimedOut];
}

impl CancelState {
    fn from_u8(raw: u8) -> Self {
        const RUNNING: u8 = CancelState::Running as u8;
        const CANCELLED: u8 = CancelState::Cancelled as u8;
        const TIMED_OUT: u8 = CancelState::TimedOut as u8;
        match raw {
            RUNNING => Self::Running,
            CANCELLED => Self::Cancelled,
            TIMED_OUT => Self::TimedOut,
            other => unreachable!("invalid CancelState discriminant: {other}"),
        }
    }

    fn target(cause: CancelCause) -> Self {
        match cause {
            CancelCause::External => Self::Cancelled,
            CancelCause::TimedOut => Self::TimedOut,
        }
    }

    fn is_cancelled(self) -> bool {
        match self {
            Self::Running => false,
            Self::Cancelled | Self::TimedOut => true,
        }
    }

    fn is_timed_out(self) -> bool {
        match self {
            Self::TimedOut => true,
            Self::Running | Self::Cancelled => false,
        }
    }
}

/// The state every clone of a token shares: one allocation per token.
#[derive(Debug)]
struct TokenState {
    status: AtomicU8,
    /// The polled statement deadline (ADR-0815): nanoseconds from the
    /// process epoch, `0` for none.
    polled_at_nanos: AtomicU64,
    /// Poll counter that strides the clock read.
    polls: AtomicU32,
    /// The host's cancel flag (ADR-0870), installed once per statement.
    #[cfg(any(target_arch = "wasm32", test))]
    signal: OnceLock<CancelSignal>,
    /// Poll counter that strides the flag read. Its own counter, because the
    /// clock stride only runs while a deadline is set.
    #[cfg(any(target_arch = "wasm32", test))]
    signal_polls: AtomicU32,
}

impl Default for TokenState {
    fn default() -> Self {
        Self::with_state(CancelState::Running)
    }
}

impl TokenState {
    fn with_state(initial: CancelState) -> Self {
        Self {
            status: AtomicU8::new(initial as u8),
            polled_at_nanos: AtomicU64::new(0),
            polls: AtomicU32::new(0),
            #[cfg(any(target_arch = "wasm32", test))]
            signal: OnceLock::new(),
            #[cfg(any(target_arch = "wasm32", test))]
            signal_polls: AtomicU32::new(0),
        }
    }

    fn cancel_state(&self) -> CancelState {
        CancelState::from_u8(self.status.load(Ordering::Acquire))
    }

    fn transition(&self, cause: CancelCause) {
        let _already_terminal = self.status.compare_exchange(
            CancelState::Running as u8,
            CancelState::target(cause) as u8,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

/// The host's cancel flag for a running statement (ADR-0870): element `0`
/// of an `Int32Array` over a `SharedArrayBuffer` that another thread of the
/// host sets. Level-triggered: any non-zero value cancels, the engine only
/// reads it, and the host clears it once the statement has settled.
#[cfg(target_arch = "wasm32")]
#[derive(Debug, Clone)]
pub struct CancelSignal(js_sys::Int32Array);

#[cfg(target_arch = "wasm32")]
impl CancelSignal {
    /// The flag over `view`, element `0`. `None` when `view` is not an
    /// `Int32Array` over a `SharedArrayBuffer` of at least one element:
    /// a non-shared buffer is never written while the statement runs.
    pub fn new(view: js_sys::Int32Array) -> Option<Self> {
        use wasm_bindgen::JsCast;
        let shared = view.buffer().is_instance_of::<js_sys::SharedArrayBuffer>();
        (shared && view.length() >= 1).then_some(Self(view))
    }

    /// Whether the host has raised the flag. A read the engine cannot make
    /// fails closed as a cancellation, never as "not raised".
    fn raised(&self) -> bool {
        js_sys::Atomics::load(&self.0, 0) != Ok(0)
    }
}

/// A test stand-in for the host's flag: an atomic the test raises.
#[cfg(all(test, not(target_arch = "wasm32")))]
#[derive(Debug, Clone)]
pub struct CancelSignal(pub Arc<std::sync::atomic::AtomicI32>);

#[cfg(all(test, not(target_arch = "wasm32")))]
impl CancelSignal {
    fn raised(&self) -> bool {
        self.0.load(Ordering::Acquire) != 0
    }
}

/// Clock reads happen once per this many polls of a bounded statement.
const CLOCK_STRIDE: u32 = 256;

/// The host's cancel flag is read once per this many polls (ADR-0870): the
/// clock's cadence, so one stride policy serves both polled sources.
#[cfg(any(target_arch = "wasm32", test))]
const SIGNAL_STRIDE: u32 = CLOCK_STRIDE;

/// Whether this is a poll that reads a source: one in every `stride` on
/// `counter`. The one home of the strided-poll policy for the clock and the
/// host flag.
fn stride_due(counter: &AtomicU32, stride: u32) -> bool {
    counter
        .fetch_add(1, Ordering::Relaxed)
        .is_multiple_of(stride)
}

/// Nanoseconds since the process epoch, `+1` so a reading is never the
/// `0` that means "no deadline".
fn clock_nanos() -> u64 {
    static EPOCH: OnceLock<web_time::Instant> = OnceLock::new();
    let epoch = *EPOCH.get_or_init(web_time::Instant::now);
    u64::try_from(epoch.elapsed().as_nanos() + 1).unwrap_or(u64::MAX)
}

impl CancelToken {
    /// A fresh token that is not cancelled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Cancel the query sharing this token. Idempotent.
    pub fn cancel(&self) {
        self.state.transition(CancelCause::External);
    }

    /// Whether [`Self::cancel`] has been called on this token or any clone.
    pub fn is_cancelled(&self) -> bool {
        self.state.cancel_state().is_cancelled()
    }

    /// Cancel because the statement deadline passed. The first terminal cause
    /// wins atomically, so an observer never sees a torn or overwritten cause.
    pub(crate) fn cancel_timed_out(&self) {
        self.state.transition(CancelCause::TimedOut);
    }

    /// Set the polled deadline `budget_nanos` from now (ADR-0815);
    /// [`Self::check`] cancels with the timeout cause once it passes. The
    /// polled form of the statement deadline, for a target with no timer
    /// thread.
    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn set_polled_deadline(&self, budget_nanos: u64) {
        self.state.polled_at_nanos.store(
            clock_nanos().saturating_add(budget_nanos),
            Ordering::Release,
        );
    }

    /// Clear the polled deadline.
    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn clear_polled_deadline(&self) {
        self.state.polled_at_nanos.store(0, Ordering::Release);
    }

    /// Install the host's cancel flag on this token (ADR-0870); `false`
    /// when the token already carries one, which stays. A token carries one
    /// flag for its life: a connection hands its own flag to every
    /// statement's token, so a reused token already holds the same flag.
    #[cfg(any(target_arch = "wasm32", test))]
    pub fn install_signal(&self, signal: CancelSignal) -> bool {
        self.state.signal.set(signal).is_ok()
    }

    /// Read the host's flag on every [`SIGNAL_STRIDE`]th poll; a non-zero
    /// value cancels. Nothing is read once the token is cancelled, so the
    /// first cause stands.
    #[cfg(any(target_arch = "wasm32", test))]
    fn poll_signal(&self) {
        let Some(signal) = self.state.signal.get() else {
            return;
        };
        if self.is_cancelled() {
            return;
        }
        if stride_due(&self.state.signal_polls, SIGNAL_STRIDE) && signal.raised() {
            self.cancel();
        }
    }

    /// No host flag on a native build.
    #[cfg(not(any(target_arch = "wasm32", test)))]
    fn poll_signal(&self) {}

    /// Read the clock on every [`CLOCK_STRIDE`]th poll of a bounded
    /// statement; one relaxed load for an unbounded one. A token already
    /// cancelled keeps its cause: a deadline passing during the unwind of an
    /// external cancel does not turn it into a timeout.
    fn poll_deadline(&self) {
        let at = self.state.polled_at_nanos.load(Ordering::Acquire);
        if at == 0 || self.is_cancelled() {
            return;
        }
        if stride_due(&self.state.polls, CLOCK_STRIDE) && clock_nanos() >= at {
            self.cancel_timed_out();
        }
    }

    /// Whether the cancellation (if any) came from the statement deadline.
    pub fn timed_out(&self) -> bool {
        self.state.cancel_state().is_timed_out()
    }

    /// The one canonical cancellation poll (ADR-0111): `Ok(())` while the
    /// statement runs, the typed cancellation error once a caller (or the
    /// statement deadline) cancelled. Every evaluation site that can run
    /// slow work reads this — the view's `check_cancelled`, the
    /// comparison-only regex entries that hold no view but carry the
    /// bare handle — so the read has one spelling and one home.
    pub fn check(&self) -> crate::Result<()> {
        self.poll_signal();
        self.poll_deadline();
        if self.is_cancelled() {
            return Err(crate::Error::cancelled());
        }
        if let Some(guard) = MEMORY_GUARD.with(std::cell::Cell::get) {
            guard()?;
        }
        Ok(())
    }
}

/// A function pointer for cooperatively checking physical or platform memory limits (ADR-0975).
pub type MemoryGuardFn = fn() -> crate::Result<()>;

thread_local! {
    static MEMORY_GUARD: std::cell::Cell<Option<MemoryGuardFn>> = const { std::cell::Cell::new(None) };
}

/// The currently installed thread-local memory guard check function, if any (ADR-0975).
pub fn current_memory_guard() -> Option<MemoryGuardFn> {
    MEMORY_GUARD.with(std::cell::Cell::get)
}

/// A safe RAII handle that installs a thread-local memory guard check function (ADR-0975).
///
/// While this handle is alive, [`CancelToken::check`] polls the installed function.
/// When dropped, the previous guard (if any) is restored.
#[derive(Debug)]
pub struct MemoryGuardHandle {
    prev: Option<MemoryGuardFn>,
}

impl MemoryGuardHandle {
    /// Install `check` as the current thread's memory guard.
    pub fn install(check: MemoryGuardFn) -> Self {
        let prev = MEMORY_GUARD.with(|cell| cell.replace(Some(check)));
        Self { prev }
    }
}

impl Drop for MemoryGuardHandle {
    fn drop(&mut self) {
        MEMORY_GUARD.with(|cell| cell.set(self.prev));
    }
}

/// The one cancellation poll for an optional handle: `Ok(())` while the
/// statement runs, the typed cancellation error once a caller (or the
/// statement deadline) cancelled. `None` is a statement that does not
/// participate in cancellation (tests, diagnostics, the internal write
/// views) and is never cancelled. Every site that holds the optional form
/// reads this — the executor view's `check_cancelled` and the vector
/// companion's build loop — so the policy has one spelling beside
/// [`CancelToken::check`].
pub fn check_cancelled(token: Option<&CancelToken>) -> crate::Result<()> {
    match token {
        Some(token) => token.check(),
        None => Ok(()),
    }
}

#[cfg(test)]
#[path = "cancel_tests.rs"]
mod tests;
