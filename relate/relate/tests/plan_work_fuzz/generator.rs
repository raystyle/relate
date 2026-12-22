//! The structure-aware statement generator: a budgeted grammar over the
//! productions that nest (`EXISTS`/`COUNT`/`COLLECT` subqueries whose bodies
//! are `MATCH`/`WITH`/`RETURN`/`UNION`/`CALL` chains, `CASE`, comprehensions,
//! map and list literals, long pattern chains).
//!
//! A pure function of `(seed, index)`: the stream of one input is seeded
//! from the pair alone, so an input replays without the inputs before it.
//! Each input draws a production budget (20..280) that stops generation
//! from building giant strings, and a mode: a dense input favours the
//! nesting productions, which is what reaches deep nesting.

use relate_test_support::rng::Rng;

/// The fewest productions one input may spend.
const BUDGET_MIN: u64 = 20;
/// The width of the budget range: budgets run `BUDGET_MIN..BUDGET_MIN + BUDGET_SPAN`.
const BUDGET_SPAN: u64 = 260;
/// Inputs longer than this are regenerated: the oracle's bound is per byte,
/// and a giant string only measures the generator.
const MAX_LEN: usize = 4000;

/// How strongly an input favours the nesting productions.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Nesting productions are chosen less than half the time.
    Sparse,
    /// Nesting productions are chosen most of the time.
    Dense,
}

impl Mode {
    /// The deepest nesting an input of this mode may reach.
    fn depth_span(self) -> u64 {
        match self {
            Mode::Sparse => 12,
            Mode::Dense => 40,
        }
    }

    /// How many of the sixteen expression draws are nesting subqueries.
    fn subquery_draws(self) -> u64 {
        match self {
            Mode::Sparse => 3,
            Mode::Dense => 7,
        }
    }
}

/// SplitMix64: a bijective finaliser, so distinct `(seed, index)` pairs
/// seed distinct streams.
fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// The input at `index` of `seed`'s stream.
pub fn input(seed: u64, index: u64) -> String {
    // Retry with a derived salt when the text is over-long; the retry count
    // is part of the pure function of (seed, index).
    let mut salt = 0u64;
    loop {
        let state = mix(mix(seed) ^ mix(index.wrapping_add(salt << 40)));
        let mut generator = Generator::new(state | 1);
        let text = generator.statement();
        if text.len() <= MAX_LEN {
            return text;
        }
        salt += 1;
    }
}

struct Generator {
    rng: Rng,
    budget: i64,
    mode: Mode,
}

impl Generator {
    fn new(state: u64) -> Self {
        let mut rng = Rng(state);
        let budget = BUDGET_MIN + rng.below(BUDGET_SPAN);
        let mode = if rng.below(2) == 0 {
            Mode::Dense
        } else {
            Mode::Sparse
        };
        Generator {
            rng,
            budget: budget as i64,
            mode,
        }
    }

    fn statement(&mut self) -> String {
        let depth = 1 + self.rng.below(self.mode.depth_span()) as u32;
        match self.rng.below(7) {
            0 => format!("MATCH (n) WHERE {} RETURN n", self.expr(depth)),
            1 => format!("RETURN {} AS x", self.expr(depth)),
            2 => format!(
                "MATCH (n:L)-[:R*1..3]->(m) WITH n, {} AS w RETURN w, count(*)",
                self.expr(depth)
            ),
            3 => format!("UNWIND [1,2] AS x RETURN {}", self.expr(depth)),
            4 => format!(
                "RETURN {} AS x UNION ALL RETURN {} AS x",
                self.expr(depth),
                self.expr(depth)
            ),
            5 => format!("{} RETURN {} AS x", self.pattern_chain(), self.expr(depth)),
            _ => format!("CALL {{ RETURN {} AS c }} RETURN c", self.expr(depth)),
        }
    }

    /// A leaf, once the nesting or the production budget is spent.
    fn leaf(&mut self) -> &'static str {
        self.rng
            .pick(&["1", "x", "'s'", "null", "[1,2]", "{a: 1}", "n.p", "$p"])
    }

    fn expr(&mut self, depth: u32) -> String {
        self.budget -= 1;
        if depth == 0 || self.budget <= 0 {
            return self.leaf().to_string();
        }
        let d = depth - 1;
        match self.rng.below(16) {
            0 => format!("({} + {})", self.expr(d), self.expr(d)),
            1 => format!("[{}, {}]", self.expr(d), self.expr(d)),
            2 => format!(
                "CASE WHEN {} THEN {} ELSE {} END",
                self.expr(d),
                self.expr(d),
                self.expr(d)
            ),
            3 => format!("coalesce({}, {})", self.expr(d), self.expr(d)),
            4 => format!("{{k: {}}}", self.expr(d)),
            5 => format!("[y IN [1,2] WHERE {} | {}]", self.expr(d), self.expr(d)),
            draw if draw < self.mode.subquery_draws() + 5 => {
                let keyword = *self.rng.pick(&["EXISTS", "COUNT", "COLLECT"]);
                let body = self.body(d);
                format!("{keyword} {{ {body} }}")
            }
            _ => self.expr(d),
        }
    }

    /// The body of a subquery.
    fn body(&mut self, depth: u32) -> String {
        match self.rng.below(7) {
            0 => format!(
                "MATCH (a)-[:R]->(b) WHERE {} RETURN {}",
                self.expr(depth),
                self.expr(depth)
            ),
            1 => format!("MATCH (a:L) WITH a, {} AS z RETURN z", self.expr(depth)),
            2 => format!(
                "RETURN {} AS v UNION RETURN {} AS v",
                self.expr(depth),
                self.expr(depth)
            ),
            3 => format!("CALL {{ RETURN {} AS c }} RETURN c", self.expr(depth)),
            4 => format!(
                "{} WHERE {} RETURN a",
                self.pattern_chain(),
                self.expr(depth)
            ),
            _ => format!("RETURN {}", self.expr(depth)),
        }
    }

    /// A `MATCH` over a chain of two to nine hops.
    fn pattern_chain(&mut self) -> String {
        let hops = 2 + self.rng.below(8);
        let mut text = String::from("MATCH (a)");
        for hop in 0..hops {
            let rel = *self
                .rng
                .pick(&["-[:R]->", "<-[:S]-", "-[:R|S]-", "-[:R*1..2]->"]);
            text.push_str(&format!("{rel}(v{hop}:L)"));
        }
        text
    }
}
