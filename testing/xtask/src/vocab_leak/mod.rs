//! `cargo xtask check-vocabulary`: the benchmark-vocabulary leak guard.
//!
//! The engine must not know the benchmark datasets. A label, relationship
//! type or property key the repository's datasets, loadtests and benchmark
//! queries use (the vocabulary, [`collect`]) must not appear as a string
//! literal in non-test engine code (`relate/*/src`, [`scan`]): a literal
//! there is a specialisation keyed on a benchmark's schema, the shape that
//! let a three-key relationship payload (`id`, `amount`, `ts`) pass for
//! general storage.
//!
//! A generic name (`id`, `name`, `type`) is also engine vocabulary, so
//! there is no global exemption: the committed allowlist holds one
//! `<term> <file> <count>` entry per (term, file), each citing the accepted
//! ADR that allows it (ADR-1010 point 4). More occurrences than the count,
//! or a use in a file with no entry, is red; fewer is red too, so the
//! list only shrinks. The first list is written once by `--write-seed`,
//! which refuses to run when the file exists.

mod collect;
mod cypher;
mod scan;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::ExitCode;

use crate::{committed_list, report, usage_error, workspace_root, Verdict};

/// The committed allowlist, relative to the workspace root.
pub(crate) const ALLOWLIST: &str = "testing/xtask/vocabulary_allowlist.txt";

pub(crate) const HELP: &str = "\
Check that no benchmark vocabulary leaks into engine code (ADR-1010 point 4).

Usage: cargo xtask check-vocabulary [--list | --write-seed]

Collects every label, relationship type and property key (3+ characters)
the dataset, loadtest and benchmark-query sources use, and fails when one
appears as a whole string literal in non-test, non-research code under
relate/*/src, beyond what testing/xtask/vocabulary_allowlist.txt allows.
An entry is `<term> <file> <count> # ADR-NNNN: reason`: exactly that many
occurrences in that file, the ADR accepted. A use with no entry, more uses
than the count, and an entry that has shrunk or gone are all red, so the
list only shrinks and a new use of `id` in a file without an entry fails.

Options:
  --list         Print the vocabulary size and every (term, file, count) found
  --write-seed   Write the first allowlist from the tree as found; refuses
                 when the file already exists. Run once, never again
  -h, --help     Print help

Exit status:
  0  no leak and no stale entry
  1  a leak or a stale entry
  2  usage error or the check could not run
";

/// Every (term, file) with its literal count: vocabulary names that appear
/// as whole string literals in engine code.
fn leaks(root: &Path) -> Result<BTreeMap<(String, String), usize>, String> {
    let vocabulary = collect::vocabulary(root)?;
    let mut out = BTreeMap::new();
    for (name, files) in scan::literals(root)? {
        if vocabulary.contains_key(&name) {
            for (file, count) in files {
                out.insert((name.clone(), file), count);
            }
        }
    }
    Ok(out)
}

/// One allowlist line: `<term> <file> <count> # ADR-NNNN: reason`.
fn parse_entry(line: &str) -> Result<String, String> {
    let (entry, reason) = line
        .split_once('#')
        .ok_or("an entry needs `# ADR-NNNN: reason`")?;
    let mut words = entry.split_whitespace();
    let (Some(term), Some(file), Some(count), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return Err("an entry is `<term> <file> <count>`".to_string());
    };
    count
        .parse::<usize>()
        .map_err(|_| format!("count '{count}' is not a number"))?;
    if !reason.trim_start().starts_with("ADR-") {
        return Err("the reason must cite an ADR first".to_string());
    }
    Ok(format!("{term} {file} {count}"))
}

fn render(found: &BTreeMap<(String, String), usize>) -> BTreeSet<String> {
    found
        .iter()
        .map(|((term, file), count)| format!("{term} {file} {count}"))
        .collect()
}

fn check(root: &Path) -> Result<Verdict, String> {
    let found = leaks(root)?;
    let actual = render(&found);
    let violations = committed_list::check_file(
        root,
        ALLOWLIST,
        parse_entry,
        || Ok(actual.clone()),
        |item| {
            format!(
                "the string literal \"{}\" ({} times in {}) is a benchmark-vocabulary name with no allowlist entry for that count; \
                 generalise the code (an entry is never added to pass, ADR-1010)",
                item.split(' ').next().unwrap_or(item),
                item.rsplit(' ').next().unwrap_or("?"),
                item.split(' ').nth(1).unwrap_or("?"),
            )
        },
        |item| {
            format!("{ALLOWLIST}: entry '{item}' no longer matches the tree (the literal went or shrank); lower or remove it")
        },
    )?;
    Ok(Verdict {
        opening: format!("check-vocabulary: {} (term, file) pairs found", found.len()),
        violations,
    })
}

fn write_seed(root: &Path) -> Result<(), String> {
    let path = root.join(ALLOWLIST);
    if path.exists() {
        return Err(format!(
            "{ALLOWLIST} exists: --write-seed runs once, and the list only shrinks afterwards"
        ));
    }
    let mut text = String::from(
        "# Benchmark vocabulary in engine code (ADR-1010 point 4). Format: <term> <file> <count> # ADR-NNNN: reason.\n\
         # The seed is the tree as the guard found it; an entry is never added, only lowered or removed.\n",
    );
    for entry in render(&leaks(root)?) {
        text.push_str(&format!("{entry} # ADR-1010: seed\n"));
    }
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))
}

pub(crate) fn run(args: &[String]) -> ExitCode {
    match args.get(1).map(String::as_str) {
        None => report(check(&workspace_root())).exit_code(),
        Some("--write-seed") => match write_seed(&workspace_root()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::from(2)
            }
        },
        Some("--list") => match listing(&workspace_root()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::from(2)
            }
        },
        Some("-h" | "--help") => {
            print!("{HELP}");
            ExitCode::SUCCESS
        }
        Some(other) => usage_error(&format!("unexpected argument '{other}'")),
    }
}

fn listing(root: &Path) -> Result<(), String> {
    println!("vocabulary: {} names", collect::vocabulary(root)?.len());
    for hit in render(&leaks(root)?) {
        println!("{hit}");
    }
    Ok(())
}

#[cfg(test)]
mod tests;
