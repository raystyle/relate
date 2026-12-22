//! The switch itself, compiled for real: `invariant.rs` is dependency-free,
//! so `rustc` builds it with a ten-line fixture in a second or two, with no
//! workspace build under the cfg (the whole-workspace cfg build is the
//! weekly lane's, not a per-PR cost).

use std::path::Path;
use std::process::{Command, Output};

const SWITCH: &[&str] = &["--cfg", "relate_unchecked_invariants"];
const ACKNOWLEDGED: &[&str] = &["--cfg", "relate_unchecked_invariants_acknowledged"];

use super::witness::{file_has_marker, scan_files};

const MODULE: &str = "relate/relate-core/src/invariant.rs";

/// The fixture that exercises all four macros and prints what survived.
const FOUR_MACROS: &str = r#"
use std::sync::atomic::{AtomicUsize, Ordering};
static RUNS: AtomicUsize = AtomicUsize::new(0);
fn bump() -> bool { RUNS.fetch_add(1, Ordering::SeqCst); false }
fn main() {
    crate::invariant!(bump(), "invariant must hold");
    crate::invariant_eq!(RUNS.fetch_add(0, Ordering::SeqCst) + 1, 99, "eq must hold");
    crate::debug_invariant!(bump(), "debug invariant must hold");
    crate::debug_invariant_eq!(bump() as usize, 7, "debug eq must hold");
    println!("survived runs={} checks={}", RUNS.load(Ordering::SeqCst), invariant::CHECKS);
}
"#;

/// Compile `body` as a `main.rs` that includes the real `invariant.rs`,
/// with `cfgs`; the binary path on success, rustc's output on failure.
fn compile(dir: &Path, body: &str, cfgs: &[&[&str]]) -> Result<std::path::PathBuf, Output> {
    let module = crate::workspace_root().join(MODULE);
    let main = dir.join("main.rs");
    std::fs::write(
        &main,
        format!("#[path = {module:?}]\nmod invariant;\n{body}"),
    )
    .expect("write fixture");
    let out = dir.join("fixture");
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let output = Command::new(rustc)
        .args(["--edition", "2021", "-Awarnings"])
        .args(cfgs.iter().flat_map(|c| c.iter()))
        .arg(&main)
        .arg("-o")
        .arg(&out)
        .output()
        .expect("run rustc");
    if output.status.success() {
        Ok(out)
    } else {
        Err(output)
    }
}

/// Compile the four-macro fixture with `cfgs` and run it: the compile
/// failure's output, or the run's.
fn run_fixture(cfgs: &[&[&str]]) -> Result<Output, Output> {
    let dir = crate::scratch_dir().expect("scratch dir");
    let binary = compile(dir.path(), FOUR_MACROS, cfgs)?;
    Ok(Command::new(binary).output().expect("run the fixture"))
}

#[test]
fn a_default_build_keeps_every_check() {
    let run = run_fixture(&[]).expect("a default build compiles");
    assert_eq!(
        run.status.code(),
        Some(101),
        "the first false invariant panics"
    );
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(stderr.contains("invariant must hold"), "{stderr}");
}

#[test]
fn with_both_cfgs_no_check_fires_and_no_condition_runs() {
    let run = run_fixture(&[SWITCH, ACKNOWLEDGED]).expect("both cfgs compile");
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert_eq!(
        stdout.trim(),
        "survived runs=0 checks=false",
        "a switched-off condition never runs"
    );
}

#[test]
fn the_switch_alone_is_a_compile_error() {
    let failure = run_fixture(&[SWITCH]).expect_err("the switch needs its acknowledgement");
    let stderr = String::from_utf8_lossy(&failure.stderr);
    assert!(stderr.contains("unsupported and test-only"), "{stderr}");
    assert!(
        stderr.contains("relate_unchecked_invariants_acknowledged"),
        "{stderr}"
    );
}

#[test]
fn the_acknowledgement_alone_changes_nothing() {
    let run = run_fixture(&[ACKNOWLEDGED]).expect("compiles");
    assert_eq!(run.status.code(), Some(101));
}

#[test]
fn a_condition_that_needs_mutable_capture_does_not_compile_in_either_mode() {
    let body = "fn main() { let mut n = 0; crate::invariant!({ n += 1; true }, \"m\"); }";
    for cfgs in [&[][..], &[SWITCH, ACKNOWLEDGED][..]] {
        let dir = crate::scratch_dir().unwrap();
        assert!(
            compile(dir.path(), body, cfgs).is_err(),
            "{cfgs:?} accepted a mutating condition"
        );
    }
}

/// The scan over a built fixture: whether the marker is in its bytes.
fn marker_in(cfgs: &[&[&str]]) -> bool {
    let dir = crate::scratch_dir().expect("scratch dir");
    let binary = compile(dir.path(), FOUR_MACROS, cfgs).expect("compiles");
    file_has_marker(&binary).expect("the binary reads")
}

#[test]
fn a_default_build_carries_no_witness_and_passes_the_scan() {
    let dir = crate::scratch_dir().expect("scratch dir");
    let binary = compile(dir.path(), FOUR_MACROS, &[]).expect("compiles");
    assert!(scan_files(&[binary]).unwrap().is_empty());
}

#[test]
fn the_acknowledgement_alone_carries_no_witness() {
    assert!(!marker_in(&[ACKNOWLEDGED]));
}

#[test]
fn a_build_with_both_cfgs_carries_the_witness_and_the_scan_fails_it() {
    let dir = crate::scratch_dir().expect("scratch dir");
    let binary =
        compile(dir.path(), FOUR_MACROS, &[SWITCH, ACKNOWLEDGED]).expect("both cfgs compile");
    let found = scan_files(&[binary]).unwrap();
    assert_eq!(found.len(), 1, "the switched binary must fail the scan");
}

#[test]
fn the_witness_survives_in_a_binary_that_calls_a_switched_site_only() {
    // A minimal switched site, nothing else referencing the static: the
    // linker must still keep the marker (black_box, not `#[used]` alone).
    let body = "fn main() { crate::invariant!(std::env::args().count() == 0, \"m\"); }";
    let dir = crate::scratch_dir().expect("scratch dir");
    let binary = compile(dir.path(), body, &[SWITCH, ACKNOWLEDGED]).expect("compiles");
    assert!(file_has_marker(&binary).unwrap());
}
