//! `make safe-invariance`: run scenario files (JSON lines, see
//! `relate_test_support::safe_invariance`) with safe mode off and on and
//! fail if any statement safe mode admits answers differently.
//!
//! Usage: `safe_invariance [--threads N] FILE.jsonl...`

use relate_test_support::safe_invariance::{parse_scenarios, run_all};

fn main() {
    let mut threads = 6;
    let mut scenarios = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--threads" {
            let n = args.next().expect("--threads takes a number");
            threads = n.parse().unwrap_or_else(|e| panic!("--threads {n:?}: {e}"));
        } else {
            let text = std::fs::read_to_string(&arg).unwrap_or_else(|e| panic!("{arg}: {e}"));
            scenarios.extend(parse_scenarios(&text));
        }
    }
    assert!(!scenarios.is_empty(), "no scenarios: pass JSON-lines files");
    let tally = run_all(&scenarios, threads);
    print!("{}", tally.report());
    if !tally.diffs.is_empty() {
        std::process::exit(1);
    }
}
