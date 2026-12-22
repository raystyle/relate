//! `.snake`: Archie is the snake. Walls kill, apples grow; the head and
//! body fade through the Archie palette. `.snake demo` lets an autopilot
//! (breadth-first shortest path to the apple) play.
//! Keys: arrows/WASD steer, r restart (when over), q quit.

use std::collections::VecDeque;
use std::time::Duration;

use super::mode::{ModeAction, PlayMode, TurnState};
use super::style::{lerp, Glyphs, Style, WALL};
use super::term::{self, fit, Flow, Game, Key};
use crate::rng::Rng;
use crate::sprite::{Rgb, BRAND_PALETTE};
use crate::{Ctx, Refusal};

const USAGE: &str = "Usage: .snake [demo]";
const W: i32 = 28;
const H: i32 = 16;
/// Two columns per cell, walls included; a status row, the walls.
const MIN_SIZE: (u16, u16) = (((W + 2) * 2) as u16, (H + 3) as u16);
const APPLE: Rgb = Rgb(0xdc, 0x3c, 0x3c);

type Pos = (i32, i32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dir {
    Up,
    Down,
    Left,
    Right,
}

impl Dir {
    const ALL: [Dir; 4] = [Dir::Up, Dir::Down, Dir::Left, Dir::Right];

    fn delta(self) -> Pos {
        match self {
            Dir::Up => (0, -1),
            Dir::Down => (0, 1),
            Dir::Left => (-1, 0),
            Dir::Right => (1, 0),
        }
    }

    fn opposite(self) -> Dir {
        match self {
            Dir::Up => Dir::Down,
            Dir::Down => Dir::Up,
            Dir::Left => Dir::Right,
            Dir::Right => Dir::Left,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoardState {
    Playing {
        apple: Pos,
        queued: Option<Dir>,
    },
    Dead {
        apple: Pos,
    },
    /// The snake fills the board.
    Won,
}

impl BoardState {
    fn playing(apple: Pos) -> BoardState {
        BoardState::Playing {
            apple,
            queued: None,
        }
    }
}

/// The rules: a snake on a walled `W` by `H` board.
pub(crate) struct Board {
    /// Head first.
    body: VecDeque<Pos>,
    dir: Dir,
    score: u32,
    state: BoardState,
    rng: Rng,
}

const CELLS: usize = (W * H) as usize;

fn board_index((x, y): Pos) -> Option<usize> {
    if (0..W).contains(&x) && (0..H).contains(&y) {
        Some((y * W + x) as usize)
    } else {
        None
    }
}

fn blank_cells() -> Vec<bool> {
    vec![false; CELLS]
}

fn step_pos(p: Pos, d: Dir) -> Pos {
    let (dx, dy) = d.delta();
    (p.0 + dx, p.1 + dy)
}

fn spawn_apple(body: &VecDeque<Pos>, rng: &mut Rng) -> Option<Pos> {
    let free: Vec<Pos> = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .filter(|p| !body.contains(p))
        .collect();
    (!free.is_empty()).then(|| free[rng.below(free.len())])
}

impl Board {
    pub(crate) fn new(mut rng: Rng) -> Board {
        let body = VecDeque::from([(W / 2, H / 2), (W / 2 - 1, H / 2), (W / 2 - 2, H / 2)]);
        let apple =
            spawn_apple(&body, &mut rng).expect("a fresh three-cell snake leaves free cells");
        Board {
            body,
            dir: Dir::Right,
            score: 0,
            state: BoardState::playing(apple),
            rng,
        }
    }

    fn apple(&self) -> Option<Pos> {
        match self.state {
            BoardState::Playing { apple, .. } | BoardState::Dead { apple } => Some(apple),
            BoardState::Won => None,
        }
    }

    fn turn_state(&self) -> TurnState {
        match self.state {
            BoardState::Playing { .. } => TurnState::Playing,
            BoardState::Dead { .. } | BoardState::Won => TurnState::Over,
        }
    }

    fn is_legal_turn(&self, dir: Dir) -> bool {
        dir != self.dir.opposite()
    }

    fn legal_turns(&self) -> impl Iterator<Item = Dir> + '_ {
        Dir::ALL.into_iter().filter(|&d| self.is_legal_turn(d))
    }

    /// Turn at the next step. A reversal into the neck is ignored.
    pub(crate) fn steer(&mut self, dir: Dir) {
        if self.is_legal_turn(dir) {
            if let BoardState::Playing { queued, .. } = &mut self.state {
                *queued = Some(dir);
            }
        }
    }

    /// Advance one cell: wall or self collision kills, an apple grows.
    pub(crate) fn step(&mut self) {
        let BoardState::Playing { apple, queued } = self.state else {
            return;
        };
        self.dir = queued.unwrap_or(self.dir);
        let next = step_pos(self.body[0], self.dir);
        let eating = next == apple;
        let vacating_tail = !eating && self.body.back() == Some(&next);
        if board_index(next).is_none() || (!vacating_tail && self.body.contains(&next)) {
            self.state = BoardState::Dead { apple };
            return;
        }
        if !eating {
            // The tail moves away this tick, so its cell is safe to enter.
            self.body.pop_back();
        }
        self.body.push_front(next);
        let next_apple = if eating {
            self.score += 1;
            spawn_apple(&self.body, &mut self.rng)
        } else {
            Some(apple)
        };
        self.state = next_apple.map_or(BoardState::Won, BoardState::playing);
    }

    /// The autopilot's move: the first step of a shortest path to the apple
    /// around walls and the body (the tail counts as free, it will have
    /// moved), else any safe neighbour, else straight on.
    pub(crate) fn demo_dir(&self) -> Dir {
        let search = Search::new(self);
        search
            .first_step_to_apple()
            .unwrap_or_else(|| search.any_safe_move())
    }
}

struct Search<'a> {
    board: &'a Board,
    blocked: Vec<bool>,
}

impl<'a> Search<'a> {
    fn new(board: &'a Board) -> Search<'a> {
        let mut blocked = blank_cells();
        let keep = board.body.len() - 1;
        for &p in board.body.iter().take(keep) {
            let idx = board_index(p).expect("snake body stays in bounds");
            blocked[idx] = true;
        }
        Search { board, blocked }
    }

    fn enterable(&self, p: Pos) -> Option<usize> {
        let idx = board_index(p)?;
        (!self.blocked[idx]).then_some(idx)
    }

    fn first_step_to_apple(&self) -> Option<Dir> {
        let apple = self.board.apple()?;
        let start = self.board.body[0];
        let mut seen = blank_cells();
        seen[board_index(start).expect("snake head stays in bounds")] = true;
        let mut queue: VecDeque<(Pos, Dir)> = VecDeque::new();
        for d in self.board.legal_turns() {
            let n = step_pos(start, d);
            let Some(idx) = self.enterable(n) else {
                continue;
            };
            if n == apple {
                return Some(d);
            }
            seen[idx] = true;
            queue.push_back((n, d));
        }
        while let Some((p, first)) = queue.pop_front() {
            for d in Dir::ALL {
                let n = step_pos(p, d);
                let Some(idx) = self.enterable(n) else {
                    continue;
                };
                if seen[idx] {
                    continue;
                }
                if n == apple {
                    return Some(first);
                }
                seen[idx] = true;
                queue.push_back((n, first));
            }
        }
        None
    }

    fn any_safe_move(&self) -> Dir {
        let start = self.board.body[0];
        self.board
            .legal_turns()
            .find(|&d| self.enterable(step_pos(start, d)).is_some())
            .unwrap_or(self.board.dir)
    }
}

struct Snake {
    board: Board,
    best: u32,
    mode: PlayMode,
    style: Style,
}

impl Snake {
    fn new(mode: PlayMode, style: Style, rng: Rng) -> Snake {
        Snake {
            board: Board::new(rng),
            best: 0,
            mode,
            style,
        }
    }

    fn restart(&mut self) {
        self.best = self.best.max(self.board.score);
        // A fresh game; the generator carries on.
        let seed = self.board.rng.next_u64();
        self.board = Board::new(Rng::seeded(seed));
    }

    fn apply_action(&mut self, action: ModeAction) {
        match action {
            ModeAction::Autopilot => {
                let d = self.board.demo_dir();
                self.board.steer(d);
            }
            ModeAction::Restart => self.restart(),
            ModeAction::Steer(Key::Up) => self.board.steer(Dir::Up),
            ModeAction::Steer(Key::Down) => self.board.steer(Dir::Down),
            ModeAction::Steer(Key::Left) => self.board.steer(Dir::Left),
            ModeAction::Steer(Key::Right) => self.board.steer(Dir::Right),
            ModeAction::Steer(_) => {}
        }
    }

    fn cell_at(&self, p: Pos) -> String {
        let s = &self.style;
        let body = &self.board.body;
        if let Some(i) = body.iter().position(|&b| b == p) {
            if i == 0 {
                return s.cell(BRAND_PALETTE.hl, "@@");
            }
            let rgb = lerp(BRAND_PALETTE.md, BRAND_PALETTE.sh, i - 1, body.len() - 1);
            return s.cell(rgb, "oo");
        }
        if self.board.apple() == Some(p) {
            return s.cell(APPLE, "()");
        }
        "  ".to_string()
    }
}

impl Game for Snake {
    fn min_size(&self) -> (u16, u16) {
        MIN_SIZE
    }

    fn interval(&self) -> Duration {
        let faster = self.board.score.min(20) as u64 * 4;
        Duration::from_millis(if self.mode.is_demo() {
            60
        } else {
            140 - faster
        })
    }

    fn tick(&mut self) {
        if let Some(action) = self.mode.tick(self.board.turn_state()) {
            self.apply_action(action);
        }
        self.board.step();
    }

    fn key(&mut self, key: Key) -> Flow {
        self.mode
            .route_key(key, self.board.turn_state(), |a| self.apply_action(a))
    }

    fn render(&self) -> Vec<String> {
        let b = &self.board;
        let note = if self.mode.is_demo() {
            "  demo - q quit"
        } else {
            match b.state {
                BoardState::Dead { .. } => "  GAME OVER - r restart, q quit",
                BoardState::Won => "  YOU WIN - r restart, q quit",
                BoardState::Playing { .. } => "  arrows/wasd steer, q quit",
            }
        };
        let status = format!(
            " ARCHIE  score {}  best {}{note}",
            b.score,
            self.best.max(b.score)
        );
        let wall = self.style.cell(WALL, "##");
        let mut lines = vec![fit(&status, MIN_SIZE.0 as usize)];
        lines.push(wall.repeat(W as usize + 2));
        for y in 0..H {
            let row: String = (0..W).map(|x| self.cell_at((x, y))).collect();
            lines.push(format!("{wall}{row}{wall}"));
        }
        lines.push(wall.repeat(W as usize + 2));
        lines
    }
}

/// The `.snake` handler.
pub(crate) fn run(ctx: &mut Ctx<'_>, args: &[&str]) -> Result<(), Refusal> {
    let mode = PlayMode::from_args(args, USAGE)?;
    let mut game = Snake::new(
        mode,
        Style::for_game(ctx.caps, Glyphs::Ascii)?,
        Rng::from_clock(),
    );
    term::play(ctx, &mut game)
}

#[cfg(test)]
mod tests {
    use super::super::mode::DEMO_RESTART_TICKS;
    use super::*;
    use crate::test_support::assert_usage_refusal;

    fn board_with(body: &[Pos], dir: Dir, apple: Pos) -> Board {
        Board {
            body: body.iter().copied().collect(),
            dir,
            score: 0,
            state: BoardState::playing(apple),
            rng: Rng::seeded(5),
        }
    }

    #[test]
    fn it_moves_one_cell_per_step_keeping_its_length() {
        let mut b = board_with(&[(5, 5), (4, 5), (3, 5)], Dir::Right, (0, 0));
        b.step();
        assert_eq!(b.body, VecDeque::from([(6, 5), (5, 5), (4, 5)]));
        assert_eq!(b.state, BoardState::playing((0, 0)));
    }

    #[test]
    fn eating_grows_scores_and_moves_the_apple() {
        let mut b = board_with(&[(5, 5), (4, 5), (3, 5)], Dir::Right, (6, 5));
        b.step();
        assert_eq!((b.body.len(), b.score), (4, 1));
        assert_ne!(b.apple(), Some((6, 5)));
        assert!(!b.body.contains(&b.apple().expect("an apple")));
    }

    #[test]
    fn walls_kill_on_every_side() {
        for (head, dir) in [
            ((0, 5), Dir::Left),
            ((W - 1, 5), Dir::Right),
            ((5, 0), Dir::Up),
            ((5, H - 1), Dir::Down),
        ] {
            let (dx, dy) = dir.opposite().delta();
            let mut b = board_with(&[head, (head.0 + dx, head.1 + dy)], dir, (0, 0));
            b.step();
            assert_eq!(
                b.state,
                BoardState::Dead { apple: (0, 0) },
                "{dir:?} at {head:?}"
            );
        }
    }

    #[test]
    fn running_into_itself_kills() {
        let ring = [(5, 5), (5, 6), (4, 6), (4, 5), (4, 4), (5, 4)];
        let mut b = board_with(&ring, Dir::Up, (0, 0));
        b.steer(Dir::Left);
        b.step();
        assert_eq!(b.state, BoardState::Dead { apple: (0, 0) });
    }

    #[test]
    fn the_tail_cell_is_safe_to_enter() {
        // A 2x2 loop: the head moves into the cell the tail leaves.
        let mut b = board_with(&[(5, 5), (5, 6), (4, 6), (4, 5)], Dir::Left, (0, 0));
        b.steer(Dir::Left);
        b.step();
        assert_eq!(b.turn_state(), TurnState::Playing);
    }

    #[test]
    fn reversing_into_the_neck_is_ignored() {
        let mut b = board_with(&[(5, 5), (4, 5), (3, 5)], Dir::Right, (0, 0));
        b.steer(Dir::Left);
        b.step();
        assert_eq!(b.body[0], (6, 5));
        // Up then Left within one tick must not reverse either.
        b.steer(Dir::Up);
        b.steer(Dir::Left);
        b.step();
        assert_eq!(b.turn_state(), TurnState::Playing);
    }

    #[test]
    fn a_full_board_is_a_win() {
        let apple = (W - 1, H - 1);
        let mut body: Vec<Pos> = (0..H)
            .flat_map(|y| (0..W).map(move |x| (x, y)))
            .filter(|&p| p != apple)
            .collect();
        body.reverse();
        let mut b = board_with(&body, Dir::Right, apple);
        b.step();
        assert_eq!((b.state, b.apple(), b.score), (BoardState::Won, None, 1));
    }

    #[test]
    fn dead_and_won_boards_ignore_steer_and_step() {
        let mut dead = board_with(&[(0, 5), (1, 5)], Dir::Left, (10, 10));
        let body_before = dead.body.clone();
        dead.step();
        assert_eq!(dead.state, BoardState::Dead { apple: (10, 10) });
        assert_eq!(dead.body, body_before);
        dead.steer(Dir::Down);
        dead.step();
        assert_eq!(dead.state, BoardState::Dead { apple: (10, 10) });
        assert_eq!(dead.body, body_before);

        let mut won = board_with(&[(5, 5), (4, 5)], Dir::Right, (0, 0));
        won.state = BoardState::Won;
        let won_body = won.body.clone();
        won.steer(Dir::Up);
        won.step();
        assert_eq!((won.state, won.apple()), (BoardState::Won, None));
        assert_eq!(won.body, won_body);
    }

    #[test]
    fn the_autopilot_heads_for_the_apple() {
        let b = board_with(&[(5, 5), (4, 5), (3, 5)], Dir::Right, (5, 9));
        assert_eq!(b.demo_dir(), Dir::Down);
        let b = board_with(&[(5, 5), (4, 5), (3, 5)], Dir::Right, (9, 5));
        assert_eq!(b.demo_dir(), Dir::Right);
    }

    #[test]
    fn the_autopilot_routes_around_its_own_body() {
        // The apple is behind the neck: the way there goes over or under.
        let b = board_with(&[(5, 5), (4, 5), (3, 5)], Dir::Right, (2, 5));
        assert!(matches!(b.demo_dir(), Dir::Up | Dir::Down));
    }

    #[test]
    fn with_unreachable_or_absent_apple_the_autopilot_takes_any_safe_move() {
        let b = board_with(
            &[(2, 0), (1, 0), (1, 1), (0, 1), (0, 2)],
            Dir::Right,
            (0, 0),
        );
        assert_eq!(b.demo_dir(), Dir::Down);

        let mut won = board_with(&[(5, 0), (6, 0), (7, 0)], Dir::Left, (0, 0));
        won.state = BoardState::Won;
        assert_eq!(won.demo_dir(), Dir::Down);
    }

    #[test]
    fn the_autopilot_plays_a_long_game_without_dying_early() {
        let mut b = Board::new(Rng::seeded(11));
        for _ in 0..400 {
            if b.turn_state() != TurnState::Playing {
                break;
            }
            let d = b.demo_dir();
            b.steer(d);
            b.step();
        }
        assert!(b.score >= 5, "score {} state {:?}", b.score, b.state);
    }

    #[test]
    fn the_frame_fits_the_declared_size() {
        let style = Style { color: true };
        let g = Snake::new(PlayMode::Interactive, style, Rng::seeded(1));
        let lines = g.render();
        assert_eq!(lines.len(), MIN_SIZE.1 as usize);
        let plain = Snake::new(
            PlayMode::Interactive,
            Style { color: false },
            Rng::seeded(1),
        );
        let lines = plain.render();
        assert!(lines
            .iter()
            .all(|l| l.chars().count() <= MIN_SIZE.0 as usize));
        assert!(lines[1].starts_with("##"));
    }

    #[test]
    fn keys_steer_restart_and_quit() {
        let style = Style { color: false };
        let mut g = Snake::new(PlayMode::Interactive, style, Rng::seeded(1));
        assert_eq!(g.key(Key::Up), Flow::Continue);
        g.tick();
        assert_eq!(g.board.body[0].1, H / 2 - 1);
        g.board.score = 7;
        g.key(Key::Char('r'));
        assert_eq!(g.board.score, 7);
        g.board.state = BoardState::Dead { apple: (0, 0) };
        g.key(Key::Char('r'));
        assert_eq!(g.board.turn_state(), TurnState::Playing);
        assert_eq!(g.best, 7);
        g.board.state = BoardState::Won;
        g.key(Key::Char('r'));
        assert_eq!(g.board.turn_state(), TurnState::Playing);
        assert_eq!(g.key(Key::Char('q')), Flow::Quit);
    }

    #[test]
    fn the_demo_ignores_steering_and_restarts_after_dying_or_winning() {
        let style = Style { color: false };
        let mut g = Snake::new(PlayMode::demo(), style, Rng::seeded(1));
        g.key(Key::Left);
        assert!(matches!(
            g.board.state,
            BoardState::Playing { queued: None, .. }
        ));
        g.board.state = BoardState::Dead { apple: (0, 0) };
        for _ in 0..DEMO_RESTART_TICKS.get() - 1 {
            g.tick();
            assert_eq!(g.board.turn_state(), TurnState::Over);
        }
        g.tick();
        assert_eq!(g.board.turn_state(), TurnState::Playing);

        g.board.state = BoardState::Won;
        for _ in 0..DEMO_RESTART_TICKS.get() {
            g.tick();
        }
        assert_eq!(g.board.turn_state(), TurnState::Playing);
    }

    #[test]
    fn handler_refuses_unexpected_arguments() {
        assert_usage_refusal(run, " extra", USAGE);
    }
}
