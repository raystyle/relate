//! Heartbeat and progress lines for a memory-shape run.
use std::fmt;
use std::io::Write;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FillPhase {
    Probe,
    Bolt,
}

impl FillPhase {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Probe => "probe",
            Self::Bolt => "bolt",
        }
    }
}

impl fmt::Display for FillPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StepProgress {
    Labelled,
    Numbered(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Activity {
    Idle,
    Running {
        step: StepProgress,
        label: String,
        started: Instant,
    },
}

pub(super) struct Live {
    phase: FillPhase,
    activity: Activity,
    phase_started: Instant,
    last_print: Instant,
}

impl Live {
    fn new_at(now: Instant) -> Self {
        Self {
            phase: FillPhase::Probe,
            activity: Activity::Idle,
            phase_started: now,
            last_print: now,
        }
    }

    fn begin_phase_at(&mut self, phase: FillPhase, now: Instant) {
        self.phase = phase;
        self.phase_started = now;
        self.activity = Activity::Idle;
    }

    fn begin_step_at(&mut self, phase: FillPhase, step: StepProgress, label: &str, now: Instant) {
        if self.phase != phase {
            self.phase = phase;
            self.phase_started = now;
        }
        self.activity = Activity::Running {
            step,
            label: label.to_string(),
            started: now,
        };
    }

    fn end_statement_at(&mut self, now: Instant) -> Result<Option<String>, String> {
        let prev = std::mem::replace(&mut self.activity, Activity::Idle);
        let Activity::Running {
            step: StepProgress::Numbered(n),
            label,
            started,
        } = prev
        else {
            self.activity = prev;
            return Err("no running statement to end".into());
        };
        let elapsed = now.saturating_duration_since(started);
        let phase_elapsed = now.saturating_duration_since(self.phase_started);
        let due = n == 1
            || elapsed >= Duration::from_secs(2)
            || n.is_multiple_of(25)
            || now.saturating_duration_since(self.last_print) >= Duration::from_secs(10);
        if !due {
            return Ok(None);
        }
        self.last_print = now;
        let phase = self.phase;
        Ok(Some(format!(
            "      {phase:<5} {n:>4}      {label:<52} {:>8}  total {}",
            format_elapsed(elapsed),
            format_elapsed(phase_elapsed)
        )))
    }

    fn clear_active_at(&mut self, now: Instant) {
        self.activity = Activity::Idle;
        self.last_print = now;
    }

    fn heartbeat_line(&mut self, now: Instant) -> Option<String> {
        let Activity::Running {
            step,
            label,
            started,
        } = &self.activity
        else {
            return None;
        };
        let running = now.saturating_duration_since(*started);
        let quiet = now.saturating_duration_since(self.last_print);
        if running < Duration::from_secs(15) || quiet < Duration::from_secs(15) {
            return None;
        }
        let phase = self.phase;
        let elapsed = format_elapsed(running);
        let line = match *step {
            StepProgress::Labelled => {
                format!("      {phase:<5} {label:<52} still running {elapsed}")
            }
            StepProgress::Numbered(index) => {
                format!("      {phase:<5} {index:>4}      {label:<52} still running {elapsed}")
            }
        };
        self.last_print = now;
        Some(line)
    }
}

impl Default for Live {
    fn default() -> Self {
        Self::new_at(Instant::now())
    }
}

pub(super) fn progress(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

pub(super) fn announce(phase: FillPhase, message: &str) {
    progress(&format!("      {phase:<5}  {message}"));
}

pub(super) fn format_elapsed(elapsed: Duration) -> String {
    let whole = elapsed.as_secs();
    if whole < 60 {
        format!("{}.{:01}s", whole, elapsed.subsec_millis() / 100)
    } else if whole < 3600 {
        format!("{}m {:02}s", whole / 60, whole % 60)
    } else {
        format!("{}h {:02}m", whole / 3600, (whole % 3600) / 60)
    }
}

pub(super) fn abbreviate(statement: &str) -> String {
    let compact = statement.split_whitespace().collect::<Vec<_>>().join(" ");
    const WIDTH: usize = 52;
    if compact.chars().count() <= WIDTH {
        return compact;
    }
    let truncated: String = compact.chars().take(WIDTH - 1).collect();
    format!("{truncated}…")
}

fn with_live<R>(live: &Mutex<Live>, f: impl FnOnce(&mut Live) -> R) -> Result<R, String> {
    let mut guard = live.lock().map_err(|_| "progress lock poisoned")?;
    Ok(f(&mut guard))
}

/// Open a fill phase; the fill loops' progress updates propagate a
/// poisoned lock as an error.
pub(super) fn begin_phase(live: &Mutex<Live>, phase: FillPhase) -> Result<(), String> {
    with_live(live, |state| state.begin_phase_at(phase, Instant::now()))
}

/// Mark statement `n` of the phase as running.
pub(super) fn begin_statement(
    live: &Mutex<Live>,
    phase: FillPhase,
    n: usize,
    label: &str,
) -> Result<(), String> {
    with_live(live, |state| {
        state.begin_step_at(phase, StepProgress::Numbered(n), label, Instant::now());
    })
}

/// Mark the running statement finished and print its progress line when due
/// (the first, every 25th, a slow one, or ten seconds since the last).
pub(super) fn end_statement(live: &Mutex<Live>) -> Result<(), String> {
    let line = with_live(live, |state| state.end_statement_at(Instant::now()))??;
    if let Some(line) = line {
        progress(&line);
    }
    Ok(())
}

/// Mark a labelled step as running and announce it; a poisoned lock is an
/// error, like every fill-loop progress update.
pub(super) fn mark(live: &Mutex<Live>, phase: FillPhase, label: &str) -> Result<(), String> {
    with_live(live, |state| {
        state.begin_step_at(phase, StepProgress::Labelled, label, Instant::now());
    })?;
    announce(phase, label);
    Ok(())
}

pub(super) fn clear_active(live: &Mutex<Live>) -> Result<(), String> {
    with_live(live, |state| state.clear_active_at(Instant::now()))
}

pub(super) struct Heartbeat {
    stop: Arc<(Mutex<bool>, Condvar)>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Heartbeat {
    pub(super) fn start(live: Arc<Mutex<Live>>) -> Self {
        let stop = Arc::new((Mutex::new(false), Condvar::new()));
        let handle = spawn_heartbeat(live, Arc::clone(&stop));
        Self {
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for Heartbeat {
    fn drop(&mut self) {
        let (lock, wake) = &*self.stop;
        if let Ok(mut stop) = lock.lock() {
            *stop = true;
            wake.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn spawn_heartbeat(
    live: Arc<Mutex<Live>>,
    stop: Arc<(Mutex<bool>, Condvar)>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || loop {
        {
            let (lock, wake) = &*stop;
            let Ok(flag) = lock.lock() else {
                break;
            };
            if *flag {
                break;
            }
            let (flag, _) = match wake.wait_timeout(flag, Duration::from_secs(5)) {
                Ok(waited) => waited,
                Err(err) => err.into_inner(),
            };
            if *flag {
                break;
            }
        }
        let line = {
            let Ok(mut guard) = live.lock() else {
                break;
            };
            guard.heartbeat_line(Instant::now())
        };
        if let Some(line) = line {
            progress(&line);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_display_pads_to_column_width() {
        assert_eq!(format!("{:<5}", FillPhase::Probe), "probe");
        assert_eq!(format!("{:<5}", FillPhase::Bolt), "bolt ");
    }

    #[test]
    fn live_transitions_between_idle_and_running_steps() {
        let t0 = Instant::now();
        let mut live = Live::new_at(t0);
        assert_eq!(live.activity, Activity::Idle);
        assert!(live.heartbeat_line(t0 + Duration::from_secs(30)).is_none());
        assert!(live.end_statement_at(t0).is_err());

        live.begin_phase_at(FillPhase::Bolt, t0);
        live.begin_step_at(
            FillPhase::Bolt,
            StepProgress::Labelled,
            "starting relate serve",
            t0,
        );
        assert!(live.end_statement_at(t0 + Duration::from_secs(1)).is_err());
        assert!(matches!(
            live.activity,
            Activity::Running {
                step: StepProgress::Labelled,
                ..
            }
        ));
        assert!(live.heartbeat_line(t0 + Duration::from_secs(14)).is_none());
        let line = live
            .heartbeat_line(t0 + Duration::from_secs(15))
            .expect("labelled heartbeat");
        assert!(line.starts_with("      bolt  starting relate serve"));
        assert!(line.ends_with("still running 15.0s"));
        assert!(live.heartbeat_line(t0 + Duration::from_secs(20)).is_none());

        live.clear_active_at(t0 + Duration::from_secs(20));
        assert_eq!(live.activity, Activity::Idle);
        assert!(live.heartbeat_line(t0 + Duration::from_secs(60)).is_none());
    }

    #[test]
    fn numbered_statement_emits_due_lines_and_resets_to_idle() {
        let t0 = Instant::now();
        let mut live = Live::new_at(t0);
        live.begin_phase_at(FillPhase::Probe, t0);

        live.begin_step_at(FillPhase::Probe, StepProgress::Numbered(1), "stmt-1", t0);
        let first = live
            .end_statement_at(t0 + Duration::from_millis(500))
            .unwrap()
            .expect("first statement prints");
        assert!(first.starts_with("      probe    1      stmt-1"));
        assert_eq!(live.activity, Activity::Idle);

        live.begin_step_at(
            FillPhase::Probe,
            StepProgress::Numbered(2),
            "stmt-2",
            t0 + Duration::from_secs(1),
        );
        assert!(live
            .end_statement_at(t0 + Duration::from_millis(1200))
            .unwrap()
            .is_none());

        let t_slow = t0 + Duration::from_secs(2);
        live.begin_step_at(
            FillPhase::Probe,
            StepProgress::Numbered(3),
            "stmt-3",
            t_slow,
        );
        let hb = live
            .heartbeat_line(t_slow + Duration::from_secs(16))
            .expect("numbered heartbeat");
        assert!(hb.starts_with("      probe    3      stmt-3"));
        assert!(hb.ends_with("still running 16.0s"));
        let ended = live
            .end_statement_at(t_slow + Duration::from_secs(17))
            .unwrap()
            .expect("slow statement prints");
        assert!(ended.starts_with("      probe    3      stmt-3"));
        assert_eq!(live.activity, Activity::Idle);
    }

    #[test]
    fn begin_phase_clears_running_activity() {
        let t0 = Instant::now();
        let mut live = Live::new_at(t0);
        live.begin_step_at(FillPhase::Probe, StepProgress::Numbered(7), "active", t0);
        live.begin_phase_at(FillPhase::Bolt, t0 + Duration::from_secs(5));
        assert_eq!(live.phase, FillPhase::Bolt);
        assert_eq!(live.activity, Activity::Idle);
    }

    #[test]
    fn begin_step_resets_phase_clock_when_phase_changes() {
        let t0 = Instant::now();
        let mut live = Live::new_at(t0);
        let t1 = t0 + Duration::from_secs(10);
        live.begin_step_at(FillPhase::Bolt, StepProgress::Numbered(1), "stmt", t1);
        assert_eq!(live.phase, FillPhase::Bolt);
        assert_eq!(live.phase_started, t1);
        let ended = live
            .end_statement_at(t1 + Duration::from_secs(1))
            .unwrap()
            .expect("first statement prints");
        assert!(ended.ends_with("total 1.0s"));
    }
}
