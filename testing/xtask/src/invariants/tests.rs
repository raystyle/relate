use std::fs;

use super::*;

const TEST_POLICY: Policy = Policy {
    allow: &[Entry::Dir("a/src/")],
    deny: &[Entry::File("a/src/denied.rs"), Entry::Dir("a/src/denied/")],
    cfg_files: &[Entry::File("Cargo.toml"), Entry::File("a/src/switch.rs")],
};

/// The files every fixture needs so no policy entry is stale.
fn skeleton() -> Vec<Source> {
    [
        "Cargo.toml",
        "a/src/switch.rs",
        "a/src/denied.rs",
        "a/src/denied/x.rs",
        "a/src/ok.rs",
    ]
    .iter()
    .map(|path| source(path, "// nothing\n"))
    .collect()
}

/// Replace the skeleton file at `path`; a path the skeleton lacks panics.
fn replace(files: &mut [Source], path: &str, text: &str) {
    let file = files
        .iter_mut()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("the skeleton has no {path}"));
    file.text = text.to_string();
}

fn source(path: &str, text: &str) -> Source {
    Source {
        path: path.to_string(),
        text: text.to_string(),
    }
}

/// Violations of `text` as `a/src/ok.rs`, the one allowed file.
fn violations_in(text: &str) -> Vec<String> {
    violations_at("a/src/ok.rs", text)
}

fn violations_at(path: &str, text: &str) -> Vec<String> {
    let mut files: Vec<Source> = skeleton().into_iter().filter(|f| f.path != path).collect();
    files.push(source(path, text));
    check(&files, &TEST_POLICY)
        .expect("fixture checks")
        .violations
}

fn one_fn(body: &str) -> String {
    format!("fn f(x: usize, v: &mut Vec<u8>) {{ {body} }}")
}

fn flagged(text: &str, needle: &str) {
    let found = violations_in(text);
    assert!(
        found.iter().any(|v| v.contains(needle)),
        "expected a violation containing {needle:?} for {text}, got {found:?}"
    );
}

fn clean(text: &str) {
    assert_eq!(violations_in(text), Vec::<String>::new(), "{text}");
}

// Rule 1: where a call may be.

#[test]
fn a_call_in_an_allowed_file_is_clean_and_counted() {
    let mut files = skeleton();
    replace(
        &mut files,
        "a/src/ok.rs",
        &one_fn("invariant!(x < 3, \"slot {x}\");"),
    );
    let outcome = check(&files, &TEST_POLICY).unwrap();
    assert_eq!((outcome.sites, outcome.violations), (1, vec![]));
}

#[test]
fn a_call_outside_the_allowed_prefix_is_flagged() {
    let text = one_fn("invariant!(x < 3, \"slot\");");
    let found = violations_at("b/src/lib.rs", &text);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("b/src/lib.rs:1:") && found[0].contains("outside the allowed"));
}

#[test]
fn a_call_in_a_denied_file_or_directory_is_flagged() {
    let text = one_fn("invariant!(x < 3, \"slot\");");
    for path in ["a/src/denied.rs", "a/src/denied/x.rs"] {
        let found = violations_at(path, &text);
        assert!(
            found.iter().any(|v| v.contains("denied module")),
            "{path}: {found:?}"
        );
    }
}

#[test]
fn a_policy_entry_no_file_matches_is_stale() {
    for entry in [
        Entry::Dir("a/src/"),
        Entry::File("a/src/denied.rs"),
        Entry::File("a/src/switch.rs"),
    ] {
        let files: Vec<Source> = skeleton()
            .into_iter()
            .filter(|f| !entry.matches(&f.path))
            .collect();
        let found = check(&files, &TEST_POLICY).unwrap().violations;
        assert!(
            found
                .iter()
                .any(|v| v.starts_with(entry.path()) && v.contains("stale")),
            "{entry:?}: {found:?}"
        );
    }
}

#[test]
fn a_deny_entry_outside_every_allow_entry_is_flagged() {
    const POLICY: Policy = Policy {
        allow: &[Entry::Dir("a/src/")],
        deny: &[Entry::File("Cargo.toml")],
        cfg_files: &[Entry::File("Cargo.toml")],
    };
    let found = check(&skeleton(), &POLICY).unwrap().violations;
    assert!(
        found
            .iter()
            .any(|v| v.starts_with("Cargo.toml") && v.contains("outside every allow")),
        "{found:?}"
    );
}

#[test]
fn the_real_policy_has_no_stale_entry_and_the_tree_is_clean() {
    let files = tracked_sources(&crate::workspace_root()).expect("list the tree");
    let outcome = check(&files, &POLICY).expect("scan the tree");
    assert_eq!(outcome.violations, Vec::<String>::new());
    assert!(outcome.sites >= 4, "the presence_bits sites are converted");
}

#[test]
fn directory_entries_match_by_prefix_and_file_entries_exactly() {
    assert!(Entry::Dir("a/").matches("a/b.rs"));
    assert!(Entry::File("a/b.rs").matches("a/b.rs"));
    assert!(!Entry::File("a/b.rs").matches("a/b.rs.bak"));
    assert!(!Entry::File("a/b").matches("a/b/c.rs"));
}

// Rule 2: unsafe and const contexts.

#[test]
fn unsafe_fn_unsafe_block_and_unsafe_impls_are_flagged() {
    for text in [
        "unsafe fn f(x: usize) { invariant!(x < 3, \"m\"); }",
        "fn f(x: usize) { let p = &x as *const usize; invariant!(x < 3, \"m\"); unsafe { p.read(); } }",
        "struct T; impl T { unsafe fn g(&self) {} fn f(&self, x: usize) { invariant!(x < 3, \"m\"); } }",
        "struct T; unsafe impl T { fn f(&self, x: usize) { invariant!(x < 3, \"m\"); } }",
        "trait Tr { unsafe fn g(&self); fn f(&self, x: usize) { invariant!(x < 3, \"m\"); } }",
    ] {
        flagged(text, "unsafe");
    }
}

#[test]
fn a_safe_fn_beside_an_unsafe_fn_is_clean() {
    clean("fn f(x: usize) { invariant!(x < 3, \"m\"); }\nunsafe fn g() {}");
}

#[test]
fn const_contexts_are_flagged() {
    for text in [
        "const fn f(x: usize) { invariant!(x < 3, \"m\"); }",
        "const C: () = { invariant!(1 < 3, \"m\"); };",
        "static S: () = { invariant!(1 < 3, \"m\"); };",
        "struct T; impl T { const fn f(x: usize) { invariant!(x < 3, \"m\"); } }",
    ] {
        flagged(text, "const context");
    }
}

// Rule 3: side effects.

#[test]
fn side_effecting_conditions_are_flagged() {
    for condition in [
        "{ n += 1; true }",
        "{ n = 4; true }",
        "{ n -= 1; n > 0 }",
        "{ let r = &mut n; *r > 0 }",
        "v.pop().is_some()",
        "v.remove(0) == 1",
        "v.iter().next().is_some()",
        "c.fetch_add(1, O) > 0",
        "c.compare_exchange(0, 1, O, O).is_ok()",
        "cell.take().is_some()",
        "std::mem::swap(&mut a, &mut b) == ()",
        "unknown!(x)",
        "unsafe { p.read() }",
    ] {
        let body = format!("let mut n = 0; invariant!({condition}, \"m\");");
        flagged(&one_fn(&body), "side effect");
    }
}

#[test]
fn the_second_operand_of_an_eq_site_is_checked_too() {
    flagged(&one_fn("invariant_eq!(x, v.pop(), \"m\");"), "side effect");
    flagged(
        &one_fn("debug_invariant_eq!(v.pop(), x, \"m\");"),
        "side effect",
    );
}

#[test]
fn pure_conditions_are_clean() {
    for condition in [
        "x < v.len()",
        "x <= self_len && !v.is_empty()",
        "matches!(v.first(), Some(_))",
        "matches!(v.len(), 1 | 2)",
        "v.iter().all(|b| *b < 9)",
        "v.get(x).copied().unwrap_or(0) == 1",
    ] {
        clean(&one_fn(&format!("invariant!({condition}, \"m {{x}}\");")));
    }
    clean(&one_fn("invariant_eq!(x, v.len(), \"m\");"));
}

#[test]
fn matches_is_pure_only_for_a_pure_scrutinee_and_an_unguarded_pattern() {
    flagged(
        &one_fn("invariant!(matches!(v.pop(), Some(_)), \"m\");"),
        "side effect",
    );
    flagged(
        &one_fn("invariant!(matches!(x, n if v.push(1) == ()), \"m\");"),
        "guard",
    );
    flagged(&one_fn("invariant!(matches!(x), \"m\");"), "cannot read");
}

// Rule 4: the message.

#[test]
fn cap_words_in_the_message_are_flagged_whatever_their_case() {
    for word in [
        "cap", "budget", "quota", "limit", "meter", "charge", "exceeds", "Cap", "BUDGET",
    ] {
        flagged(
            &one_fn(&format!("invariant!(x < 3, \"slot {word} here\");")),
            "cap word",
        );
    }
    flagged(
        &one_fn("invariant!(x < 3, \"slot {}\", self.cap);"),
        "cap word",
    );
    flagged(
        &one_fn("invariant!(x < 3, \"over {}\", x.max_limit);"),
        "cap word",
    );
    flagged(
        &one_fn("invariant!(x < 3, \"it exceeds BATCH_ROWS\");"),
        "cap word",
    );
}

#[test]
fn whole_words_only_and_the_condition_is_not_the_message() {
    clean(&one_fn(
        "invariant!(x < 3, \"capacity of the parameter {x} is charged\");",
    ));
    clean(&one_fn(
        "invariant!(x < self_limit, \"slot {x} outside 0..3\");",
    ));
}

#[test]
fn a_call_without_a_message_is_flagged() {
    flagged(&one_fn("invariant!(x < 3);"), "needs 1 condition");
    flagged(&one_fn("invariant!(x < 3,);"), "needs 1 condition");
    flagged(&one_fn("invariant_eq!(x, 3, );"), "needs 2 condition");
}

#[test]
fn a_call_hidden_in_another_macro_is_flagged_not_skipped() {
    flagged(
        &one_fn("other!(invariant!(x < 3, \"m\"));"),
        "cannot be scanned",
    );
    flagged(
        "macro_rules! m { () => { debug_invariant_eq!(1, 1, \"m\") }; }",
        "cannot be scanned",
    );
}

#[test]
fn only_macro_calls_count_as_calls() {
    clean(&one_fn(
        "let invariant = 1; let _ = invariant != 2; // invariant!(x, \"m\")",
    ));
    clean("/// invariant!(x < 3, \"m\")\nfn f() { let _ = \"invariant!(x < 3)\"; }");
    clean("fn my_invariant() {} fn g() { my_invariant!(); }");
}

#[test]
fn every_macro_name_is_matched_by_its_last_path_segment() {
    for kind in MacroKind::ALL {
        let name = kind.name();
        let conditions = vec!["true"; kind.conditions()].join(", ");
        let found = violations_in(&one_fn(&format!(
            "relate_core::{name}!({conditions}, \"cap\");"
        )));
        assert!(
            found.iter().any(|v| v.contains("cap word")),
            "{name}: {found:?}"
        );
    }
}

// Rule 5: the cfg names.

#[test]
fn the_cfg_name_outside_the_allowed_files_is_flagged() {
    let name = SWITCH_CFG;
    for (path, text) in [
        ("a/src/ok.rs", format!("#[cfg({name})]\nfn f() {{}}")),
        (
            ".cargo/config.toml",
            format!("rustflags = [\"--cfg\", \"{name}\"]"),
        ),
        (
            ".github/workflows/release.yml",
            format!("RUSTFLAGS: --cfg {name}"),
        ),
        (
            "Dockerfile.release",
            format!("ENV RUSTFLAGS=\"--cfg {name}\""),
        ),
        (
            "a/build.rs",
            format!("println!(\"cargo:rustc-cfg={name}\");"),
        ),
    ] {
        let mut files = skeleton();
        files.push(source(path, &text));
        let found = check(&files, &TEST_POLICY).unwrap().violations;
        assert!(
            found
                .iter()
                .any(|v| v.starts_with(path) && v.contains("cfg")),
            "{path}: {found:?}"
        );
    }
}

#[test]
fn the_cfg_name_in_an_allowed_file_or_in_prose_is_clean() {
    let name = SWITCH_CFG;
    let mut files = skeleton();
    replace(
        &mut files,
        "Cargo.toml",
        &format!("check-cfg = [\"cfg({name})\"]"),
    );
    replace(
        &mut files,
        "a/src/switch.rs",
        &format!("const _: bool = cfg!({name});"),
    );
    assert_eq!(
        check(&files, &TEST_POLICY).unwrap().violations,
        Vec::<String>::new()
    );
    for prose in [
        "docs/x.md",
        "docs/adr/0983.md",
        "README.md",
        "scripts/data.json",
    ] {
        assert!(!is_text_source(prose), "{prose}");
    }
    for code in [
        "a/b.rs",
        ".cargo/config",
        "Dockerfile.baseline",
        "Makefile",
        "x/ci.yml",
        "s.sh",
    ] {
        assert!(is_text_source(code), "{code}");
    }
}

#[test]
fn the_acknowledgement_name_is_covered_by_the_same_rule() {
    let mut files = skeleton();
    files.push(source(
        "a/src/other.rs",
        "// the switch is relate_unchecked_invariants_acknowledged\n",
    ));
    let found = check(&files, &TEST_POLICY).unwrap().violations;
    assert!(
        found.iter().any(|v| v.starts_with("a/src/other.rs")),
        "{found:?}"
    );
}

// `--inventory`.

fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = crate::scratch_dir().expect("scratch dir");
    for (path, text) in files {
        let full = dir.path().join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, text).unwrap();
    }
    dir
}

fn rows_of(files: &[(&str, &str)]) -> Result<Vec<String>, String> {
    let dir = tree(files);
    inventory::rows_in(dir.path(), &["c"])
}

#[test]
fn inventory_lists_production_sites_after_a_test_item() {
    let rows = rows_of(&[(
        "c/src/lib.rs",
        "mod m;\n#[cfg(test)]\nmod m_tests;\nfn a() { assert!(true); }\n#[cfg(test)]\nmod t { fn x() { assert!(true); } }\nfn b() { debug_assert_eq!(1, 1); }\n#[cfg(all(test, unix))]\nfn skipped() { assert!(true); }\n",
    ), ("c/src/m.rs", "pub fn c() { assert_ne!(1, 2); crate::invariant!(true, \"m\"); }"),
    ("c/src/m_tests.rs", "fn t() { assert!(true); }")])
    .unwrap();
    assert_eq!(
        rows,
        [
            "c c/src/lib.rs:4 assert release a -",
            "c c/src/lib.rs:7 debug_assert_eq debug b -",
            "c c/src/m.rs:1 assert_ne release c -",
            "c c/src/m.rs:1 invariant release c -",
        ]
    );
}

#[test]
fn inventory_follows_nested_directories_path_attributes_and_marks_unsafe() {
    let rows = rows_of(&[
        (
            "c/src/lib.rs",
            "mod a;\n#[path = \"other/odd.rs\"]\nmod odd;\nmod inline { mod deep; }\n",
        ),
        ("c/src/a/mod.rs", "mod b;"),
        ("c/src/a/b.rs", "unsafe fn u() { assert!(true); }"),
        ("c/src/other/odd.rs", "fn o() { assert_eq!(1, 1); }"),
        ("c/src/inline/deep.rs", "fn d() { debug_assert!(true); }"),
    ])
    .unwrap();
    assert_eq!(
        rows,
        [
            "c c/src/a/b.rs:1 assert release u unsafe-nearby",
            "c c/src/other/odd.rs:1 assert_eq release o -",
            "c c/src/inline/deep.rs:1 debug_assert debug d -",
        ]
    );
}

#[test]
fn a_path_attribute_inside_an_inline_module_is_relative_to_the_inline_directory() {
    let rows = rows_of(&[
        (
            "c/src/lib.rs",
            "mod outer {\n#[path = \"odd.rs\"]\nmod odd;\n}",
        ),
        ("c/src/outer/odd.rs", "fn o() { assert!(true); }"),
    ])
    .unwrap();
    assert_eq!(rows, ["c c/src/outer/odd.rs:1 assert release o -"]);
}

#[test]
fn a_path_attribute_in_a_non_mod_rs_file_follows_rustcs_directory_rules() {
    let rows = rows_of(&[
        ("c/src/lib.rs", "mod a;"),
        (
            "c/src/a.rs",
            "#[path = \"y.rs\"]\nmod y;\nmod inner {\n#[path = \"z.rs\"]\nmod z;\n}",
        ),
        ("c/src/y.rs", "fn y() { assert!(true); }"),
        ("c/src/a/inner/z.rs", "fn z() { assert!(true); }"),
    ])
    .unwrap();
    assert_eq!(
        rows,
        [
            "c c/src/y.rs:1 assert release y -",
            "c c/src/a/inner/z.rs:1 assert release z -"
        ]
    );
}

#[test]
fn inventory_refuses_a_missing_or_ambiguous_module_file() {
    let missing = rows_of(&[("c/src/lib.rs", "mod gone;")]).unwrap_err();
    assert!(
        missing.contains("gone") && missing.contains("no file"),
        "{missing}"
    );
    let ambiguous = rows_of(&[
        ("c/src/lib.rs", "mod x;"),
        ("c/src/x.rs", ""),
        ("c/src/x/mod.rs", ""),
    ])
    .unwrap_err();
    assert!(ambiguous.contains("ambiguous"), "{ambiguous}");
}

#[test]
fn inventory_fails_on_an_unparsable_file_and_an_unreadable_cfg() {
    assert!(rows_of(&[("c/src/lib.rs", "fn (")])
        .unwrap_err()
        .contains("does not parse"));
    let bad = rows_of(&[("c/src/lib.rs", "#[cfg(test = )]\nfn f() {}")]).unwrap_err();
    assert!(bad.contains("cfg"), "{bad}");
}

#[test]
fn the_real_inventory_lists_the_converted_sites_and_never_fails() {
    let rows = inventory::rows(&crate::workspace_root()).expect("inventory reads the tree");
    let converted = rows
        .iter()
        .filter(|r| r.contains("presence_bits.rs") && r.contains(" invariant "))
        .count();
    assert_eq!(converted, 4);
    assert!(rows.iter().any(|r| r.starts_with("relate-executor ")));
}
