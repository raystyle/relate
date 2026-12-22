//! End-to-end tests for the `.param` / `.params` dot commands (ADR-0944):
//! set, merge, list, clear, typed values, override of a launch-time
//! `--param`, frozen evaluation, the read-only evaluation, and behaviour
//! inside `.begin`. The commands dispatch in the session, so the same
//! tests cover the build with and without the `repl` feature.

use crate::support;

use support::run_script as run;

fn lines(stdout: &str) -> Vec<&str> {
    stdout.lines().collect()
}

#[test]
fn the_map_and_name_forms_set_merge_and_list() {
    let (code, stdout, stderr) = run(
        ".param {a: 1, d: date('2024-03-14')}\n\
         .param x => $a + 1\n\
         .param {a: 10}\n\
         .param\n\
         .param list\n\
         .params\n",
        &[],
    );
    assert_eq!(code, Some(0), "{stderr}");
    let listing = "{a: 10, d: date('2024-03-14'), x: 2}";
    assert_eq!(lines(&stdout), [listing; 3], "{stdout}");
}

#[test]
fn an_empty_set_lists_as_an_empty_map_and_clear_empties_it() {
    let (code, stdout, stderr) = run(
        ".param\n.param {a: 1}\n.param clear\n.params\n.params clear\n",
        &[],
    );
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(lines(&stdout), ["{}", "{}"], "{stdout}");
}

#[test]
fn values_are_typed_and_bind_to_later_statements() {
    let (code, stdout, stderr) = run(
        ".param {d: date('2024-03-14'), s: '2024-03-14'}\n\
         RETURN $d = date('2024-03-14') AS typed, $s = $d AS stringIsNotDate;\n",
        &[],
    );
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stdout.contains("\"typed\":true"), "{stdout}");
    assert!(stdout.contains("\"stringIsNotDate\":false"), "{stdout}");
}

#[test]
fn an_expression_is_frozen_at_the_moment_of_setting() {
    let (code, stdout, stderr) = run(".param {now: datetime()}\n.param\n.param\n", &[]);
    assert_eq!(code, Some(0), "{stderr}");
    let out = lines(&stdout);
    assert_eq!(out.len(), 2, "{stdout}");
    assert_eq!(out[0], out[1], "the value must not be re-evaluated");
    assert!(out[0].starts_with("{now: datetime('"), "{stdout}");
}

#[test]
fn a_param_replaces_a_launch_time_param_and_clear_drops_it() {
    let (code, stdout, stderr) = run(
        ".param\n.param {a: 2}\n.param\n.param clear\nRETURN $a AS gone;\n",
        &["--param", "a=1"],
    );
    assert_eq!(lines(&stdout)[..2], ["{a: 1}", "{a: 2}"], "{stdout}");
    assert_eq!(code, Some(6), "{stderr}");
    assert!(
        stderr.contains("a"),
        "the missing parameter is named: {stderr}"
    );
}

#[test]
fn a_failed_evaluation_changes_nothing_and_exits_1() {
    let (code, stdout, stderr) = run(".param {a: 1}\n.param {b: 2, c: 1/0}\n", &[]);
    assert_eq!(code, Some(1), "{stderr}");
    assert_eq!(lines(&stdout), Vec::<&str>::new(), "{stdout}");
    // In a piped batch the failed command stops the run, so list again in
    // a second run of the same shape: the set was never touched.
    let (_, stdout, _) = run(".param {a: 1}\n.param n => 1, 2\n", &[]);
    assert_eq!(lines(&stdout), Vec::<&str>::new(), "{stdout}");
}

#[test]
fn a_wrong_shape_prints_the_usage_and_exits_1() {
    for script in [
        ".param bogus\n",
        ".param 7\n",
        ".param x =>\n",
        ".param clear now\n",
    ] {
        let (code, _stdout, stderr) = run(script, &[]);
        assert_eq!(code, Some(1), "{script:?}: {stderr}");
        assert!(
            stderr.contains(
                "Usage: .param {map} | .param NAME => expr | .param [list] | .param clear"
            ),
            "{script:?}: {stderr}"
        );
    }
}

#[test]
fn the_map_form_needs_a_map_and_the_name_form_one_value() {
    let (code, _stdout, stderr) = run(".param {a: 1}.a\n", &[]);
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.contains("must be a map"), "{stderr}");
    let (code, _stdout, stderr) = run(".param n => 1 AS a, 2\n", &[]);
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.contains("one value"), "{stderr}");
}

#[test]
fn a_graph_entity_is_refused_as_a_parameter_value() {
    let (code, stdout, stderr) = run(
        "CREATE (:Thing {i: 1});\n\
         .param n => head(COLLECT { MATCH (t:Thing) RETURN t })\n",
        &[],
    );
    assert_eq!(code, Some(1), "{stdout}{stderr}");
    assert!(stderr.contains("not a parameter value"), "{stderr}");
}

#[test]
fn the_evaluation_is_read_only_and_never_changes_the_graph() {
    let (code, stdout, stderr) = run(
        ".param c => count { (:Thing) }\n\
         .param\n\
         CREATE (:Thing);\n\
         .param c => count { (:Thing) }\n\
         .param\n",
        &[],
    );
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(lines(&stdout), ["{c: 0}", "{c: 1}"], "{stdout}");
}

#[test]
fn a_param_inside_begin_sees_the_transaction_and_survives_rollback() {
    let (code, stdout, stderr) = run(
        ".begin\n\
         CREATE (:Thing);\n\
         .param c => count { (:Thing) }\n\
         .rollback\n\
         .param\n\
         RETURN count { (:Thing) } AS after;\n",
        &[],
    );
    assert_eq!(code, Some(0), "{stderr}");
    assert!(
        stdout.contains("{c: 1}"),
        "the open transaction is visible: {stdout}"
    );
    assert!(
        stdout.contains("\"after\":0"),
        "the write rolled back: {stdout}"
    );
}

#[test]
fn a_dot_command_terminator_and_quoted_names_are_accepted() {
    let (code, stdout, stderr) = run(".param {a: 1};\n.param `odd name` => 2;\n.param;\n", &[]);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(lines(&stdout), ["{a: 1, `odd name`: 2}"], "{stdout}");
}

#[test]
fn the_listing_stays_one_safe_line_whatever_the_values_hold() {
    // A newline and an escape character in a value, and a control in a name.
    let (code, stdout, stderr) = run(".param {s: 'a\\nb\\u001bc', `k\u{7}`: 1}\n.param\n", &[]);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(
        lines(&stdout),
        [r"{`k\u{7}`: 1, s: 'a\nb\u001Bc'}"],
        "{stdout:?}"
    );
    assert!(
        !stdout
            .chars()
            .any(|c| relate_core::is_unsafe_output_char(c) && c != '\n'),
        "no raw unsafe bytes on stdout: {stdout:?}"
    );
}

#[test]
fn a_value_with_no_literal_form_is_refused() {
    let (code, _stdout, stderr) = run(".param v => vector([1.0, 2.0], 2, FLOAT32)\n", &[]);
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.contains("not a parameter value"), "{stderr}");
}
