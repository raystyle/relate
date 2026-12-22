//! The shared terminal and game loop for the full-screen eggs (ADR-0547).
//!
//! [`play`] puts the terminal in raw mode on the alternate screen behind a
//! guard that restores it on every exit path: normal return, error, Ctrl-C
//! (raw mode delivers it as a key, so the loop quits cleanly) and a panic
//! in the game (caught, the terminal restored, then reported as an error).
//! Drawing is a full redraw of the frame the game renders; work and output
//! per frame are bounded by the terminal size.

use std::io::{IsTerminal, Write};
use std::panic::{self, AssertUnwindSafe};
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::{cursor, execute};

use crate::{Ctx, Refusal};

/// A key press, with WASD folded into the arrows and letters lower-cased.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Key {
    Up,
    Down,
    Left,
    Right,
    Esc,
    Enter,
    Char(char),
}

/// What a game answers to a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flow {
    Continue,
    Quit,
}

/// One game, driven by [`play`]: a clock tick, keys, and a frame.
pub(crate) trait Game {
    /// Columns and rows the frame needs; below this the loop shows a notice
    /// instead of the frame and stops ticking.
    fn min_size(&self) -> (u16, u16);
    /// Time until the next tick (may change as the game speeds up).
    fn interval(&self) -> Duration;
    fn tick(&mut self);
    fn key(&mut self, key: Key) -> Flow;
    /// One string per terminal row, each at most `min_size().0` columns.
    fn render(&self) -> Vec<String>;
}

/// Cut a line to at most `cols` characters.
pub(crate) fn fit(s: &str, cols: usize) -> String {
    s.chars().take(cols).collect()
}

/// The terminal's size, once stdin and stdout are known to be terminals
/// and the window is at least `min` (columns, rows).
pub(crate) fn terminal_size(min: (u16, u16)) -> Result<(u16, u16), Refusal> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err(Refusal::NotATerminal);
    }
    let have = crossterm::terminal::size().map_err(|e| Refusal::Io(e.to_string()))?;
    if !fits(have, min) {
        return Err(Refusal::TooSmall { need: min, have });
    }
    Ok(have)
}

/// Restores the terminal when dropped. Restoring twice is harmless.
struct TermGuard;

impl TermGuard {
    fn enter() -> std::io::Result<TermGuard> {
        enable_raw_mode()?;
        let guard = TermGuard;
        execute!(std::io::stdout(), EnterAlternateScreen, cursor::Hide)?;
        Ok(guard)
    }
}

impl Drop for TermGuard {
    fn drop(&mut self) {
        // Keys mashed after the game ended must not leak into the shell.
        while event::poll(Duration::ZERO).unwrap_or(false) {
            if event::read().is_err() {
                break;
            }
        }
        let _ = execute!(std::io::stdout(), cursor::Show, LeaveAlternateScreen);
        let _ = disable_raw_mode();
    }
}

/// Translate a key event; `None` for keys no game uses.
fn map_key(ev: KeyEvent) -> Option<Key> {
    Some(match ev.code {
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Esc => Key::Esc,
        KeyCode::Enter => Key::Enter,
        KeyCode::Char(c) => match c.to_ascii_lowercase() {
            'w' => Key::Up,
            'a' => Key::Left,
            's' => Key::Down,
            'd' => Key::Right,
            c => Key::Char(c),
        },
        _ => return None,
    })
}

fn is_interrupt(ev: &KeyEvent) -> bool {
    ev.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(ev.code, KeyCode::Char('c') | KeyCode::Char('C'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Redraw {
    Clean,
    Frame,
    FullClear,
}

fn fits(size: (u16, u16), min: (u16, u16)) -> bool {
    size.0 >= min.0 && size.1 >= min.1
}

/// One frame as a single write: home, each row cleared to its end, the rest
/// of the screen cleared. [`Redraw::FullClear`] wipes the screen first (after resize).
fn frame_bytes(lines: &[String], rows: u16, redraw: Redraw) -> String {
    let mut buf = String::new();
    if redraw == Redraw::FullClear {
        buf.push_str("\x1b[2J");
    }
    buf.push_str("\x1b[H");
    for (i, line) in lines.iter().take(rows as usize).enumerate() {
        if i > 0 {
            buf.push_str("\r\n");
        }
        buf.push_str(line);
        buf.push_str("\x1b[0m\x1b[K");
    }
    buf.push_str("\x1b[J");
    buf
}

fn too_small_lines(min: (u16, u16)) -> Vec<String> {
    vec![format!(
        "window too small: need {}x{} (q quits)",
        min.0, min.1
    )]
}

fn render_if_needed(
    out: &mut dyn Write,
    game: &dyn Game,
    size: (u16, u16),
    redraw: Redraw,
) -> std::io::Result<()> {
    if redraw == Redraw::Clean {
        return Ok(());
    }
    let min = game.min_size();
    let lines = if fits(size, min) {
        game.render()
    } else {
        too_small_lines(min)
    };
    out.write_all(frame_bytes(&lines, size.1, redraw).as_bytes())?;
    out.flush()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyOutcome {
    Quit,
    Consumed,
    Ignored,
}

fn handle_key_event(k: KeyEvent, game: &mut dyn Game) -> KeyOutcome {
    if !matches!(k.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
        return KeyOutcome::Ignored;
    }
    if is_interrupt(&k) {
        return KeyOutcome::Quit;
    }
    let Some(key) = map_key(k) else {
        return KeyOutcome::Ignored;
    };
    match game.key(key) {
        Flow::Quit => KeyOutcome::Quit,
        Flow::Continue => KeyOutcome::Consumed,
    }
}

fn run_loop(out: &mut dyn Write, game: &mut dyn Game) -> std::io::Result<()> {
    let mut size = crossterm::terminal::size()?;
    let mut redraw = Redraw::FullClear;
    let mut next = Instant::now() + game.interval();
    loop {
        render_if_needed(out, game, size, redraw)?;
        redraw = Redraw::Clean;
        if event::poll(next.saturating_duration_since(Instant::now()))? {
            match event::read()? {
                Event::Key(k) => match handle_key_event(k, game) {
                    KeyOutcome::Quit => return Ok(()),
                    KeyOutcome::Consumed => redraw = redraw.max(Redraw::Frame),
                    KeyOutcome::Ignored => {}
                },
                Event::Resize(c, r) => {
                    size = (c, r);
                    redraw = Redraw::FullClear;
                }
                _ => {}
            }
        }
        if Instant::now() >= next {
            if fits(size, game.min_size()) {
                game.tick();
                redraw = redraw.max(Redraw::Frame);
            }
            next = Instant::now() + game.interval();
        }
    }
}

/// Run `game` full-screen until it quits. The terminal is restored before
/// this returns, whatever happened; a panic in the game becomes an error.
pub(crate) fn play(ctx: &mut Ctx<'_>, game: &mut dyn Game) -> Result<(), Refusal> {
    terminal_size(game.min_size())?;
    let io_err = |e: std::io::Error| Refusal::Io(e.to_string());
    let guard = TermGuard::enter().map_err(io_err)?;
    // The default hook would print into the alternate screen, where the
    // restore wipes it: stay quiet while the game runs, report afterwards.
    let hook = panic::take_hook();
    panic::set_hook(Box::new(|_| {}));
    let result = panic::catch_unwind(AssertUnwindSafe(|| run_loop(&mut *ctx.out, game)));
    drop(guard);
    panic::set_hook(hook);
    match result {
        Ok(r) => r.map_err(io_err),
        Err(payload) => {
            let why = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str));
            Err(Refusal::Io(match why {
                Some(msg) => format!("the game crashed: {msg}"),
                None => "the game crashed".to_string(),
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn wasd_fold_into_arrows_and_letters_lower_case() {
        assert_eq!(map_key(press(KeyCode::Char('W'))), Some(Key::Up));
        assert_eq!(map_key(press(KeyCode::Char('a'))), Some(Key::Left));
        assert_eq!(map_key(press(KeyCode::Char('Q'))), Some(Key::Char('q')));
        assert_eq!(map_key(press(KeyCode::Down)), Some(Key::Down));
        assert_eq!(map_key(press(KeyCode::F(1))), None);
    }

    #[test]
    fn ctrl_c_is_an_interrupt() {
        let ev = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(is_interrupt(&ev));
        assert!(!is_interrupt(&press(KeyCode::Char('c'))));
    }

    #[test]
    fn frames_home_clear_and_stay_within_the_rows() {
        let lines: Vec<String> = ["a", "b", "c"].map(String::from).to_vec();
        let f = frame_bytes(&lines, 2, Redraw::Frame);
        assert!(f.starts_with("\x1b[H"));
        assert!(f.contains('a') && f.contains('b') && !f.contains('c'));
        assert!(f.ends_with("\x1b[J"));
        assert!(frame_bytes(&lines, 3, Redraw::FullClear).starts_with("\x1b[2J"));
    }

    #[test]
    fn fit_cuts_by_characters() {
        assert_eq!(fit("héllo", 3), "hél");
        assert_eq!(fit("ab", 5), "ab");
    }

    struct StubGame {
        min: (u16, u16),
        keys: Vec<Key>,
    }

    impl Game for StubGame {
        fn min_size(&self) -> (u16, u16) {
            self.min
        }

        fn interval(&self) -> Duration {
            Duration::from_millis(50)
        }

        fn tick(&mut self) {}

        fn key(&mut self, key: Key) -> Flow {
            self.keys.push(key);
            if key == Key::Char('q') {
                Flow::Quit
            } else {
                Flow::Continue
            }
        }

        fn render(&self) -> Vec<String> {
            vec!["frame".to_string()]
        }
    }

    #[test]
    fn redraw_ordering_preserves_full_clear_until_rendered() {
        assert_eq!(Redraw::Clean.max(Redraw::Frame), Redraw::Frame);
        assert_eq!(Redraw::Frame.max(Redraw::Frame), Redraw::Frame);
        assert_eq!(Redraw::FullClear.max(Redraw::Frame), Redraw::FullClear);
        assert!(Redraw::Clean < Redraw::Frame && Redraw::Frame < Redraw::FullClear);
    }

    #[test]
    fn render_if_needed_honors_clean_frame_and_full_clear() {
        let game = StubGame {
            min: (10, 5),
            keys: Vec::new(),
        };
        let mut out = Vec::new();
        render_if_needed(&mut out, &game, (20, 10), Redraw::Clean).expect("clean");
        assert!(out.is_empty());

        render_if_needed(&mut out, &game, (20, 10), Redraw::Frame).expect("frame");
        let frame = String::from_utf8(out.clone()).expect("utf8");
        assert!(frame.starts_with("\x1b[H") && frame.contains("frame"));

        out.clear();
        render_if_needed(&mut out, &game, (5, 10), Redraw::FullClear).expect("full clear");
        let small = String::from_utf8(out).expect("utf8");
        assert!(small.starts_with("\x1b[2J") && small.contains("window too small"));
    }

    #[test]
    fn handle_key_event_reports_consumed_ignored_and_quit() {
        let mut game = StubGame {
            min: (10, 5),
            keys: Vec::new(),
        };

        assert_eq!(
            handle_key_event(press(KeyCode::Up), &mut game),
            KeyOutcome::Consumed
        );
        assert_eq!(
            handle_key_event(press(KeyCode::Down), &mut game),
            KeyOutcome::Consumed
        );
        assert_eq!(game.keys, vec![Key::Up, Key::Down]);

        assert_eq!(
            handle_key_event(press(KeyCode::F(1)), &mut game),
            KeyOutcome::Ignored
        );

        let mut release = press(KeyCode::Up);
        release.kind = KeyEventKind::Release;
        assert_eq!(handle_key_event(release, &mut game), KeyOutcome::Ignored);

        assert_eq!(
            handle_key_event(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                &mut game,
            ),
            KeyOutcome::Quit
        );

        assert_eq!(
            handle_key_event(press(KeyCode::Char('q')), &mut game),
            KeyOutcome::Quit
        );
    }
}
