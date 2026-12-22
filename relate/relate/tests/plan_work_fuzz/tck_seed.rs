//! Statements seeded from openCypher-style feature files: the queries real
//! scenarios run, wrapped in the nesting productions the oracle bounds.
//!
//! The feature files are not vendored (the corpus lives in the spec
//! harness); `RELATE_PLAN_FUZZ_TCK_DIR` names a directory of `.feature`
//! files and the loader reads every `When executing query:` doc string in
//! it, in sorted path order, so a run is a pure function of the directory,
//! the seed and the index.

use relate_test_support::rng::Rng;
use std::path::{Path, PathBuf};

/// Statements longer than this are skipped: the oracle's bound is per byte
/// and a giant seed only measures its own size.
const MAX_SEED_LEN: usize = 1500;
/// The deepest wrapping one input applies.
const MAX_WRAP: u64 = 24;

/// Every query of one feature file's text: the doc string under each
/// `When executing query:` step. A scenario-outline placeholder (`<name>`)
/// makes a query a template, not a statement, and it is skipped.
pub fn queries_in(feature: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut lines = feature.lines();
    while let Some(line) = lines.next() {
        if !line.trim_start().starts_with("When executing query:") {
            continue;
        }
        let Some(open) = lines.next() else { break };
        if open.trim() != "\"\"\"" {
            continue;
        }
        let body: Vec<&str> = lines
            .by_ref()
            .take_while(|line| line.trim() != "\"\"\"")
            .map(str::trim)
            .collect();
        let text = body.join("\n");
        let templated = text.contains('<') && text.contains('>');
        if !text.is_empty() && !templated && text.len() <= MAX_SEED_LEN {
            out.push(text);
        }
    }
    out
}

/// The `.feature` files under `dir`, sorted by path.
fn feature_files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        let entries = std::fs::read_dir(&next)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", next.display()));
        for entry in entries {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|ext| ext == "feature") {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// The deduplicated seed statements of every feature file under `dir`, in
/// one deterministic order.
pub fn load(dir: &Path) -> Vec<String> {
    let mut seeds: Vec<String> = feature_files(dir)
        .iter()
        .flat_map(|path| {
            let text = std::fs::read_to_string(path)
                .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
            queries_in(&text)
        })
        .collect();
    seeds.sort();
    seeds.dedup();
    seeds
}

/// How a seed statement is wrapped.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Wrap {
    /// Unchanged.
    Plain,
    /// `CALL { … } RETURN 1 AS wN`, repeated.
    Call,
    /// `RETURN EXISTS { … } AS wN`, repeated.
    Exists,
    /// `RETURN COUNT { … } AS wN`, repeated.
    Count,
}

const WRAPS: [Wrap; 4] = [Wrap::Plain, Wrap::Call, Wrap::Exists, Wrap::Count];

/// The input at `index` of `seed`: a seed statement chosen by the pair,
/// wrapped to a depth chosen by the pair. A pure function of its arguments.
pub fn input(seeds: &[String], seed: u64, index: u64) -> String {
    assert!(!seeds.is_empty(), "no seed statements loaded");
    let mut rng = Rng((mix(seed) ^ mix(index.wrapping_add(1) << 20)) | 1);
    let base = rng.pick(seeds).clone();
    let wrap = *rng.pick(&WRAPS);
    let depth = 1 + rng.below(MAX_WRAP);
    let mut text = base;
    if wrap == Wrap::Plain {
        return text;
    }
    for level in 0..depth {
        text = match wrap {
            Wrap::Call => format!("CALL {{ {text} }} RETURN 1 AS w{level}"),
            Wrap::Exists => format!("RETURN EXISTS {{ {text} }} AS w{level}"),
            Wrap::Count => format!("RETURN COUNT {{ {text} }} AS w{level}"),
            Wrap::Plain => unreachable!("handled above"),
        };
    }
    text
}

fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// The loader and the wrapping on inline text: no directory needed.
pub fn self_check() {
    let feature = "Feature: x\n  Scenario: a\n    When executing query:\n      \"\"\"\n      MATCH (n)\n      RETURN n\n      \"\"\"\n    When executing query:\n      \"\"\"\n      RETURN <x>\n      \"\"\"\n    Then the result should be empty\n";
    assert_eq!(queries_in(feature), ["MATCH (n)\nRETURN n"]);
    let seeds = vec!["RETURN 1".to_string(), "RETURN 2".to_string()];
    assert_eq!(input(&seeds, 3, 7), input(&seeds, 3, 7));
    let wrapped: Vec<String> = (0..64).map(|i| input(&seeds, 1, i)).collect();
    assert!(wrapped.iter().any(|s| s.contains("CALL {")));
    assert!(wrapped.iter().any(|s| s.contains("EXISTS {")));
    assert!(wrapped.iter().any(|s| s.contains("COUNT {")));
    assert!(wrapped
        .iter()
        .all(|s| s.contains("RETURN 1") || s.contains("RETURN 2")));
}
