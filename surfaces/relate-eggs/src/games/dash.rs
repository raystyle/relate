//! `.dash`: Archie runs, jumps and ducks past obstacles. Pure rules
//! ([`Run`]: jump table, obstacles, collisions) plus a renderer and the
//! `.dash` handler. `.dash demo` plays itself. The best score lasts for the
//! session only; nothing is written to disk.

use std::num::NonZeroU32;
use std::sync::OnceLock;
use std::time::Duration;

use super::mode::{tick_down, ModeAction, PlayMode, TurnState};
use super::style::{Glyphs, Style};
use super::term::{self, fit, Flow, Game, Key};
use crate::rng::Rng;
use crate::sprite::{Rgb, Sprite};
use crate::{Ctx, Refusal};

const USAGE: &str = "Usage: .dash [demo]";
/// Playfield width in pixels (two terminal columns each) and height in rows.
const W: i32 = 32;
const H: i32 = 10;
const MIN_SIZE: (u16, u16) = ((W * 2) as u16, (H + 2) as u16);
/// Archie's left edge (pixels) and sprite width.
const AX: i32 = 3;
const AW: i32 = 6;
/// Height above the ground per tick of a jump; the jump ends after the last.
const JUMP: [i32; 12] = [1, 3, 4, 5, 6, 6, 6, 6, 5, 4, 3, 1];
const DUCK_TICKS: NonZeroU32 = NonZeroU32::new(10).expect("DUCK_TICKS is non-zero");
/// Flying hazards appear after this many ticks of running.
const FLYERS_FROM: u32 = 150;
const NODE: Rgb = Rgb(0xe0, 0x8a, 0x2e);
const REL: Rgb = Rgb(0xdc, 0x3c, 0x3c);
const GROUND: Rgb = Rgb(0x58, 0x58, 0x58);

const RUN1: &str = include_str!("../../assets/archie-xs/run1.txt");
const RUN2: &str = include_str!("../../assets/archie-xs/run2.txt");
const JUMP_POSE: &str = include_str!("../../assets/archie-xs/jump.txt");
const DUCK_POSE: &str = include_str!("../../assets/archie-xs/duck.txt");

static POSES: OnceLock<Poses> = OnceLock::new();

fn poses() -> &'static Poses {
    POSES.get_or_init(Poses::load)
}

fn sprite_rows(pose: &Sprite) -> i32 {
    i32::try_from(pose.height()).expect("shipped sprite height fits i32")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Jump,
    Duck,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Posture {
    Running,
    Jumping { height: i32, rest: &'static [i32] },
    Ducking { ticks_left: NonZeroU32 },
}

impl Posture {
    fn start_jump() -> Posture {
        let (&height, rest) = JUMP.split_first().expect("JUMP is non-empty");
        Posture::Jumping { height, rest }
    }

    fn height(self) -> i32 {
        match self {
            Posture::Jumping { height, .. } => height,
            Posture::Running | Posture::Ducking { .. } => 0,
        }
    }

    fn apply(self, action: Action) -> Posture {
        if matches!(self, Posture::Jumping { .. }) {
            return self;
        }
        match action {
            Action::Jump => Posture::start_jump(),
            Action::Duck => Posture::Ducking {
                ticks_left: DUCK_TICKS,
            },
        }
    }

    fn advance(self) -> Posture {
        match self {
            Posture::Running => Posture::Running,
            Posture::Jumping { rest, .. } => match rest.split_first() {
                Some((&height, rest)) => Posture::Jumping { height, rest },
                None => Posture::Running,
            },
            Posture::Ducking { ticks_left } => tick_down(ticks_left)
                .map_or(Posture::Running, |ticks_left| Posture::Ducking {
                    ticks_left,
                }),
        }
    }
}

/// A hazard: a node on the ground, or a relationship flying at chest height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Obstacle {
    x: i32,
    w: i32,
    /// Height of its lowest row above the ground, and its height in rows.
    base: i32,
    h: i32,
    flying: bool,
}

struct Poses {
    run: [Sprite; 2],
    jump: Sprite,
    duck: Sprite,
}

impl Poses {
    fn load() -> Poses {
        let parse = |t: &str| Sprite::parse(t).expect("the shipped dash sprites parse");
        Poses {
            run: [parse(RUN1), parse(RUN2)],
            jump: parse(JUMP_POSE),
            duck: parse(DUCK_POSE),
        }
    }

    fn for_posture(&self, posture: Posture, dist: u32) -> &Sprite {
        match posture {
            Posture::Ducking { .. } => &self.duck,
            Posture::Jumping { .. } => &self.jump,
            Posture::Running => &self.run[(dist as usize / 3) % self.run.len()],
        }
    }
}

struct Run {
    obstacles: Vec<Obstacle>,
    posture: Posture,
    dist: u32,
    gap: i32,
    state: TurnState,
    rng: Rng,
}

impl Run {
    fn new(rng: Rng) -> Run {
        Run {
            obstacles: Vec::new(),
            posture: Posture::Running,
            dist: 0,
            gap: 10,
            state: TurnState::Playing,
            rng,
        }
    }

    fn score(&self) -> u32 {
        self.dist / 5
    }

    fn pose(&self) -> &'static Sprite {
        poses().for_posture(self.posture, self.dist)
    }

    fn apply(&mut self, action: Action) {
        if self.state == TurnState::Playing {
            self.posture = self.posture.apply(action);
        }
    }

    fn hits(&self, o: &Obstacle) -> bool {
        let lo = self.posture.height();
        let hi = lo + sprite_rows(self.pose());
        o.x < AX + AW && o.x + o.w > AX && o.base < hi && o.base + o.h > lo
    }

    fn spawn(&mut self) {
        let last_right = self.obstacles.last().map_or(0, |o| o.x + o.w);
        if W - last_right < self.gap {
            return;
        }
        let flying = self.dist >= FLYERS_FROM && self.rng.below(3) == 0;
        self.obstacles.push(if flying {
            Obstacle {
                x: W,
                w: 3,
                base: 2,
                h: 1,
                flying,
            }
        } else {
            Obstacle {
                x: W,
                w: 2,
                base: 0,
                h: 2 + self.rng.below(2) as i32,
                flying,
            }
        });
        self.gap = 14 + self.rng.below(12) as i32;
    }

    /// One tick: the world moves one pixel left.
    fn step(&mut self) {
        if self.state != TurnState::Playing {
            return;
        }
        self.dist += 1;
        self.posture = self.posture.advance();
        for o in &mut self.obstacles {
            o.x -= 1;
        }
        self.obstacles.retain(|o| o.x + o.w > 0);
        self.spawn();
        if self.obstacles.iter().any(|o| self.hits(o)) {
            self.state = TurnState::Over;
        }
    }

    /// The demo's hands: act when the next hazard is a fixed distance away.
    fn autopilot(&mut self) {
        let front = AX + AW;
        let Some(next) = self.obstacles.iter().find(|o| o.x + o.w > AX) else {
            return;
        };
        let (action, trigger) = if next.flying {
            (Action::Duck, 0)
        } else {
            (Action::Jump, 2)
        };
        if next.x - front == trigger {
            self.apply(action);
        }
    }
}

struct Dash {
    run: Run,
    style: Style,
    mode: PlayMode,
    best: u32,
}

impl Dash {
    fn new(mode: PlayMode, style: Style) -> Dash {
        Dash {
            run: Run::new(Rng::from_clock()),
            style,
            mode,
            best: 0,
        }
    }

    fn restart(&mut self) {
        self.best = self.best.max(self.run.score());
        self.run = Run::new(Rng::from_clock());
    }

    fn apply_action(&mut self, action: ModeAction) {
        match action {
            ModeAction::Autopilot => self.run.autopilot(),
            ModeAction::Restart => self.restart(),
            ModeAction::Steer(Key::Up | Key::Char(' ')) => self.run.apply(Action::Jump),
            ModeAction::Steer(Key::Down) => self.run.apply(Action::Duck),
            ModeAction::Steer(_) => {}
        }
    }

    /// The pixel at column `x`, `height` rows above the ground.
    fn pixel(&self, x: i32, height: i32) -> String {
        let pose = self.run.pose();
        let row = self.run.posture.height() + sprite_rows(pose) - 1 - height;
        if let (Ok(px), Ok(py)) = (usize::try_from(x - AX), usize::try_from(row)) {
            if let Some(tone) = pose.tone(px, py) {
                let mono: String = [tone.shade, tone.shade].iter().collect();
                return self.style.cell(tone.rgb, &mono);
            }
        }
        for o in &self.run.obstacles {
            if (o.x..o.x + o.w).contains(&x) && (o.base..o.base + o.h).contains(&height) {
                return if o.flying {
                    self.style.cell(REL, "<>")
                } else {
                    self.style.cell(NODE, "[]")
                };
            }
        }
        "  ".to_string()
    }
}

impl Game for Dash {
    fn min_size(&self) -> (u16, u16) {
        MIN_SIZE
    }

    fn interval(&self) -> Duration {
        let faster = (self.run.dist / 20).min(25) as u64;
        Duration::from_millis(60 - faster)
    }

    fn tick(&mut self) {
        if let Some(action) = self.mode.tick(self.run.state) {
            self.apply_action(action);
        }
        self.run.step();
    }

    fn key(&mut self, key: Key) -> Flow {
        self.mode
            .route_key(key, self.run.state, |a| self.apply_action(a))
    }

    fn render(&self) -> Vec<String> {
        let note = if self.mode.is_demo() {
            "  demo - q quit"
        } else {
            match self.run.state {
                TurnState::Over => "  GAME OVER - r restart, q quit",
                TurnState::Playing => "  up/space jump, down duck, q quit",
            }
        };
        let status = format!(
            " ARCHIE DASH  score {}  best {}{note}",
            self.run.score(),
            self.best.max(self.run.score())
        );
        let mut lines = vec![fit(&status, MIN_SIZE.0 as usize)];
        for y in 0..H {
            let height = H - 1 - y;
            lines.push((0..W).map(|x| self.pixel(x, height)).collect());
        }
        lines.push(self.style.cell(GROUND, "==").repeat(W as usize));
        lines
    }
}

/// The `.dash` handler.
pub(crate) fn run(ctx: &mut Ctx<'_>, args: &[&str]) -> Result<(), Refusal> {
    let mode = PlayMode::from_args(args, USAGE)?;
    let mut game = Dash::new(mode, Style::for_game(ctx.caps, Glyphs::Ascii)?);
    term::play(ctx, &mut game)
}

#[cfg(test)]
mod tests {
    use super::super::mode::DEMO_RESTART_TICKS;
    use super::*;
    use crate::test_support::assert_usage_refusal;

    fn run_with(obstacles: &[Obstacle]) -> Run {
        let mut r = Run::new(Rng::seeded(7));
        r.obstacles = obstacles.to_vec();
        r.gap = 1000;
        r
    }

    fn node(x: i32) -> Obstacle {
        Obstacle {
            x,
            w: 2,
            base: 0,
            h: 3,
            flying: false,
        }
    }

    fn flyer(x: i32) -> Obstacle {
        Obstacle {
            x,
            w: 3,
            base: 2,
            h: 1,
            flying: true,
        }
    }

    #[test]
    fn the_shipped_sprites_parse_with_the_declared_size() {
        let p = Poses::load();
        for s in [&p.run[0], &p.run[1], &p.jump] {
            assert_eq!((s.width() as i32, s.height()), (AW, 4));
        }
        assert_eq!((p.duck.width() as i32, p.duck.height()), (AW, 2));
    }

    #[test]
    fn a_jump_rises_and_lands_after_the_table() {
        let mut r = run_with(&[]);
        r.apply(Action::Jump);
        assert_eq!(r.posture.height(), 1);
        let mut peak = 0;
        for _ in 0..JUMP.len() {
            r.step();
            peak = peak.max(r.posture.height());
        }
        assert_eq!(
            (peak, r.posture.height(), r.posture),
            (6, 0, Posture::Running)
        );
    }

    #[test]
    fn a_node_on_the_ground_kills_a_runner() {
        let mut r = run_with(&[node(AX + AW)]);
        r.step();
        assert_eq!(r.state, TurnState::Over);
    }

    #[test]
    fn jumping_clears_a_node_and_ducking_clears_a_flyer() {
        let mut r = run_with(&[node(AX + AW + 2)]);
        r.step();
        r.apply(Action::Jump);
        for _ in 0..16 {
            r.step();
        }
        assert_eq!(r.state, TurnState::Playing);
        let mut r = run_with(&[flyer(AX + AW)]);
        r.apply(Action::Duck);
        for _ in 0..10 {
            r.step();
        }
        assert_eq!(r.state, TurnState::Playing);
        let mut r = run_with(&[flyer(AX + AW)]);
        r.step();
        assert_eq!(r.state, TurnState::Over, "standing up into a flyer hurts");
    }

    #[test]
    fn jumping_cancels_a_duck_and_the_air_blocks_both() {
        let mut r = run_with(&[]);
        r.apply(Action::Duck);
        assert_eq!(
            r.posture,
            Posture::Ducking {
                ticks_left: DUCK_TICKS
            }
        );
        r.apply(Action::Jump);
        let jump_start = Posture::start_jump();
        assert_eq!(r.posture, jump_start);
        r.apply(Action::Duck);
        r.apply(Action::Jump);
        assert_eq!(r.posture, jump_start);
    }

    #[test]
    fn posture_duck_counts_down_refreshes_and_ignores_input_when_dead() {
        let mut r = run_with(&[]);
        r.apply(Action::Duck);
        r.step();
        assert_eq!(
            r.posture,
            Posture::Ducking {
                ticks_left: NonZeroU32::new(DUCK_TICKS.get() - 1).expect("non-zero"),
            }
        );
        r.apply(Action::Duck);
        assert_eq!(
            r.posture,
            Posture::Ducking {
                ticks_left: DUCK_TICKS
            }
        );
        for _ in 0..DUCK_TICKS.get() - 1 {
            r.step();
            assert!(matches!(r.posture, Posture::Ducking { .. }));
        }
        r.step();
        assert_eq!(r.posture, Posture::Running);

        r.state = TurnState::Over;
        r.apply(Action::Jump);
        r.apply(Action::Duck);
        assert_eq!(r.posture, Posture::Running);
    }

    #[test]
    fn obstacles_scroll_off_and_new_ones_keep_a_playable_gap() {
        let mut r = Run::new(Rng::seeded(3));
        let mut saw_flyer = false;
        for _ in 0..400 {
            r.step();
            r.state = TurnState::Playing; // immortal: this tests spawning only
            for pair in r.obstacles.windows(2) {
                assert!(pair[1].x - (pair[0].x + pair[0].w) >= 14);
            }
            assert!(r.obstacles.iter().all(|o| o.x + o.w > 0));
            saw_flyer |= r.obstacles.iter().any(|o| o.flying);
        }
        assert!(saw_flyer, "flyers appear once the run is long enough");
    }

    #[test]
    fn the_demo_survives_a_long_run() {
        for seed in 1..6u64 {
            let mut g = Dash::new(PlayMode::demo(), Style { color: false });
            g.run = Run::new(Rng::seeded(seed));
            for _ in 0..3000 {
                g.tick();
                assert_eq!(g.run.state, TurnState::Playing, "seed {seed} died");
            }
        }
    }

    #[test]
    fn keys_jump_duck_restart_and_quit() {
        let mut g = Dash::new(PlayMode::Interactive, Style { color: false });
        g.run = run_with(&[]);
        assert_eq!(g.key(Key::Char(' ')), Flow::Continue);
        assert_eq!(g.run.posture, Posture::start_jump());
        g.run.posture = Posture::Running;
        g.key(Key::Down);
        assert_eq!(
            g.run.posture,
            Posture::Ducking {
                ticks_left: DUCK_TICKS
            }
        );
        g.key(Key::Char('r'));
        assert_eq!(g.run.state, TurnState::Playing);
        g.run.state = TurnState::Over;
        g.run.dist = 100;
        g.key(Key::Char('r'));
        assert_eq!(
            (g.run.state, g.run.dist, g.best),
            (TurnState::Playing, 0, 20)
        );
        assert_eq!(g.key(Key::Char('q')), Flow::Quit);
    }

    #[test]
    fn the_demo_ignores_steering_restarts_after_dying_and_fits_the_frame() {
        let mut g = Dash::new(PlayMode::demo(), Style { color: false });
        g.key(Key::Up);
        assert_eq!(g.run.posture, Posture::Running);
        for color in [false, true] {
            g.style = Style { color };
            let lines = g.render();
            assert_eq!(lines.len(), MIN_SIZE.1 as usize);
            assert!(lines.iter().any(|l| l.contains("score 0")));
        }
        g.style = Style { color: false };
        assert!(g
            .render()
            .iter()
            .all(|l| l.chars().count() <= MIN_SIZE.0 as usize));

        g.run.state = TurnState::Over;
        g.run.dist = 50;
        for _ in 0..DEMO_RESTART_TICKS.get() - 1 {
            g.tick();
            assert_eq!(g.run.state, TurnState::Over);
        }
        g.tick();
        assert_eq!((g.run.state, g.best), (TurnState::Playing, 10));
    }

    #[test]
    fn handler_refuses_unexpected_arguments() {
        assert_usage_refusal(run, " nope", USAGE);
    }
}
