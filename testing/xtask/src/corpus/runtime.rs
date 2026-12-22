//! The corpus runtime module (ADR-0995 decision 4): written into the
//! MATERIALIZED tree only, never into main. It lives in `relate-core`, the
//! lowest shared crate, the way ADR-0983's macros do, so every crate that
//! already depends on it reaches the macros through an edge the layout allows.

use std::fs;
use std::path::Path;

/// Where the module goes, relative to a tree root.
pub(crate) const MODULE_PATH: &str = "relate/relate-core/src/bug_corpus.rs";
const LIB_PATH: &str = "relate/relate-core/src/lib.rs";

/// The marker the release artifact check rejects (ADR-0995 decision 6); the
/// tests assert no product source carries it.
#[cfg(test)]
pub(crate) const BUILD_MARKER: &str = "RELATE_BUG_CORPUS_BUILD";

pub(crate) const MODULE: &str = r#"//! Bug-corpus runtime (ADR-0995). Present only in a materialized,
//! never-merged tree.

use std::collections::BTreeSet;
use std::io::Write;
use std::sync::{Mutex, OnceLock};

/// The marker the release artifact checks reject.
#[used]
#[doc(hidden)]
pub static RELATE_BUG_CORPUS_BUILD: &str = "RELATE_BUG_CORPUS_BUILD";

/// Whether the bug `id` is switched on: `RELATE_CORPUS_BUG` holds a
/// comma-separated id list, read once.
pub fn on(id: &str) -> bool {
    static ON: OnceLock<BTreeSet<String>> = OnceLock::new();
    ON.get_or_init(|| {
        std::env::var("RELATE_CORPUS_BUG")
            .map(|v| v.split(',').map(|s| s.trim().to_string()).collect())
            .unwrap_or_default()
    })
    .contains(id)
}

fn record(id: &str, kind: &str) {
    let Ok(dir) = std::env::var("RELATE_CORPUS_OUT") else {
        return;
    };
    // Plain file calls, never the engine's storage layer: crash-model
    // traces are unaffected. A canary that cannot be written is a failure of
    // the run, never a silent "did not fire" blamed on the port.
    if let Err(e) = std::fs::create_dir_all(&dir) {
        panic!("bug corpus canary directory {dir}: {e}");
    }
    let args: Vec<String> = std::env::args().collect();
    let line = format!("{} {}\n", std::process::id(), args.join(" "));
    let wrote = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(format!("{dir}/{id}.{kind}"))
        .and_then(|mut f| f.write_all(line.as_bytes()));
    if let Err(e) = wrote {
        panic!("bug corpus canary {dir}/{id}.{kind}: {e}");
    }
}

/// Mark that execution passed the fixed code, once per process.
pub fn reach(id: &str) {
    static SEEN: OnceLock<Mutex<BTreeSet<String>>> = OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    if seen.lock().map(|mut s| s.insert(id.to_string())).unwrap_or(false) {
        record(id, "reach");
    }
}

/// Evaluate the buggy condition: reach is marked, the trigger is recorded
/// when the condition holds, and the condition is returned unchanged.
pub fn trigger(id: &str, condition: bool) -> bool {
    reach(id);
    if condition {
        record(id, "trigger");
    }
    condition
}

#[macro_export]
macro_rules! corpus_on {
    ($id:expr) => {
        $crate::bug_corpus::on($id)
    };
}

#[macro_export]
macro_rules! corpus_reach {
    ($id:expr) => {
        $crate::bug_corpus::reach($id)
    };
}

#[macro_export]
macro_rules! corpus_trigger {
    ($id:expr, $cond:expr) => {
        $crate::bug_corpus::trigger($id, $cond)
    };
}
"#;

/// Install the module into the tree at `root`: write the file and declare it
/// first in `relate-core`'s `lib.rs` with `#[macro_use]`, so the macros are
/// in textual scope for the crate's own patches.
pub(crate) fn install(root: &Path) -> Result<(), String> {
    fs::write(root.join(MODULE_PATH), MODULE).map_err(|e| format!("{MODULE_PATH}: {e}"))?;
    let lib = root.join(LIB_PATH);
    let text = fs::read_to_string(&lib).map_err(|e| format!("{LIB_PATH}: {e}"))?;
    if text.contains("mod bug_corpus;") {
        return Ok(());
    }
    let at = after_inner_attributes(&text);
    let (head, tail) = text.split_at(at);
    fs::write(
        &lib,
        format!("{head}#[macro_use]\npub mod bug_corpus;\n{tail}"),
    )
    .map_err(|e| format!("{LIB_PATH}: {e}"))
}

/// The byte offset just past the leading inner attributes and inner doc
/// comments of a crate root (an inner attribute may span lines), where a
/// first item may be inserted.
fn after_inner_attributes(text: &str) -> usize {
    let (mut at, mut depth) = (0usize, 0i32);
    for line in text.split_inclusive('\n') {
        let t = line.trim_start();
        let continuing = depth > 0;
        if !continuing && !(t.starts_with("#![") || t.starts_with("//!") || t.trim().is_empty()) {
            break;
        }
        if continuing || t.starts_with("#![") {
            depth += line.matches('[').count() as i32 - line.matches(']').count() as i32;
        }
        at += line.len();
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_module_goes_after_the_crate_attributes_and_docs() {
        let lib =
            "//! docs\n#![forbid(unsafe_code)]\n#![cfg_attr(\n    x,\n    y\n)]\n\npub mod a;\n";
        let at = after_inner_attributes(lib);
        assert_eq!(&lib[at..], "pub mod a;\n");
    }

    #[test]
    fn a_lib_with_no_attributes_gets_the_module_first() {
        assert_eq!(after_inner_attributes("pub mod a;\n"), 0);
    }
}
