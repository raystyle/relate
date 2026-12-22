//! `relate import --database PATH --nodes TAG=FILE... [--relationships
//! TYPE=FILE...] [--on-error fail|skip] [--check]` (ADR-0724): build a new
//! store from CSV/Parquet files (local paths, globs, `http(s)` URLs).
//!
//! Output follows the query contract's vocabulary: one JSON object on stdout
//! when stdout is not a terminal or `--json` is given (`--pretty` indents
//! it), a human summary on a terminal. Failures use the ADR-0194 envelope
//! and exit codes (usage 2, conflict 5, validation 6, runtime 1).

use std::io::IsTerminal;

use crate::errors::{command_envelope, ErrorClass, ErrorFamily};
use relate_formatter::sanitize_error_text;
use relate_import::{parse_group, run as run_import, ImportError, OnError, Options, Report};

use crate::parse_error::ParseError;

#[derive(Debug, Clone)]
pub struct ImportCmd {
    pub options: Options,
    pub json: bool,
    pub pretty: bool,
    pub max_rows: Option<usize>,
}

pub fn parse_import_args(rest: &[String]) -> Result<ImportCmd, ParseError> {
    let (mut json, mut pretty, mut check, mut graph_type) = (false, false, false, false);
    let (mut database, mut on_error, mut max_rows, mut null) = (None, None, None, None);
    let (mut nodes, mut relationships) = (Vec::new(), Vec::new());
    let mut args = rest.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => crate::parse_error::flag_once("import", "--json", &mut json)?,
            "--pretty" => crate::parse_error::flag_once("import", "--pretty", &mut pretty)?,
            "--check" => crate::parse_error::flag_once("import", "--check", &mut check)?,
            "--graph-type" => {
                crate::parse_error::flag_once("import", "--graph-type", &mut graph_type)?
            }
            "-d" | "--database" => {
                let value = crate::parse_error::database_flag(&mut args)?;
                crate::parse_error::set_once("import", &mut database, "--database", value.clone())?;
            }
            "--nodes" => {
                let v = crate::parse_error::flag_value(&mut args, "--nodes", "TAG=FILE[,FILE...]")?;
                nodes.push(parse_group(v).map_err(|e| e.to_string())?);
            }
            "--relationships" => {
                let v = crate::parse_error::flag_value(
                    &mut args,
                    "--relationships",
                    "TYPE=FILE[,FILE...]",
                )?;
                relationships.push(parse_group(v).map_err(|e| e.to_string())?);
            }
            "--on-error" => {
                let v = crate::parse_error::flag_value(&mut args, "--on-error", "fail or skip")?;
                let policy = match v.as_str() {
                    "fail" => OnError::Fail,
                    "skip" => OnError::Skip,
                    other => {
                        return Err(format!("invalid --on-error '{other}': use fail or skip").into())
                    }
                };
                crate::parse_error::set_once("import", &mut on_error, "--on-error", policy)?;
            }
            "--null" => {
                let v = crate::parse_error::flag_value(&mut args, "--null", "the null text")?;
                crate::parse_error::set_once("import", &mut null, "--null", v.clone())?;
            }
            "--max-rows" => {
                let v = crate::parse_error::flag_value(&mut args, "--max-rows", "a count")?;
                let n = crate::row_cap::parse_max_rows(v)
                    .map_err(|e| format!("invalid --max-rows {e}"))?;
                crate::parse_error::set_once("import", &mut max_rows, "--max-rows", n)?;
            }
            other => return Err(ParseError::unexpected("import", other)),
        }
    }
    let database = database.ok_or_else(|| "import requires --database".to_string())?;
    if relate_storage::is_memory_uri(&database) {
        return Err("import cannot target :memory: (--database must persist)".into());
    }
    if nodes.is_empty() {
        return Err("import requires at least one --nodes TAG=FILE[,FILE...]".into());
    }
    Ok(ImportCmd {
        options: Options {
            database,
            nodes,
            relationships,
            on_error: on_error.unwrap_or(OnError::Fail),
            check,
            progress: true,
            null,
            graph_type,
        },
        json,
        pretty,
        max_rows,
    })
}

/// Run `import`. Returns the process exit code.
pub fn run(cmd: ImportCmd) -> i32 {
    // stdout is read once: the output mode and the agent-mode ladder decide
    // on the same fact.
    let tty = std::io::stdout().is_terminal();
    let machine = cmd.json || !tty;
    // The rejected-row list is capped like a result under an agent harness
    // (ADR-0196): the one `--max-rows` / `RELATE_MAX_ROWS` / agent-mode
    // derivation; the total always counts every rejected row.
    let agent_on = match crate::agent_mode::effective_agent_mode_from_env(None, tty) {
        Ok(mode) => mode.is_on(),
        Err(e) => {
            crate::print_error(format_args!("{e}"));
            return 2;
        }
    };
    let max_rows = match crate::row_cap::effective_max_rows_from_env(cmd.max_rows, agent_on) {
        Ok(cap) => cap,
        Err(e) => {
            crate::print_error(format_args!("{e}"));
            return 2;
        }
    };
    let mode = if machine {
        Output::Json { pretty: cmd.pretty }
    } else {
        Output::Human
    };
    match run_import(&cmd.options) {
        Ok(report) => {
            print_report(&report, mode, max_rows);
            0
        }
        Err(e) => report_failure(&e, mode),
    }
}

/// How a result is written: one JSON object, or a human summary.
#[derive(Clone, Copy)]
enum Output {
    Json { pretty: bool },
    Human,
}

fn emit_json(value: &serde_json::Value, pretty: bool) {
    if pretty {
        println!(
            "{}",
            serde_json::to_string_pretty(value).expect("plain JSON")
        );
    } else {
        println!("{value}");
    }
}

fn print_report(report: &Report, mode: Output, max_rows: Option<usize>) {
    let listed = report.listed(max_rows);
    if listed.truncated {
        crate::print_error(format_args!(
            "warning: rejected-row list truncated at {} of {}; pass --max-rows N for more",
            listed.rows.len(),
            report.rejected_total
        ));
    }
    if let Output::Json { pretty } = mode {
        emit_json(&report.to_json(max_rows), pretty);
        return;
    }
    // File content (labels, types, rejection text) reaches a terminal only
    // through the shared sanitizer.
    let show = |s: &str| sanitize_error_text(s);
    let verb = if report.check {
        "would import"
    } else {
        "imported"
    };
    println!(
        "{verb} {} nodes and {} relationships into {} in {} ms",
        report.nodes,
        report.relationships,
        show(&report.store),
        report.elapsed_ms
    );
    for (label, n) in &report.nodes_by_label {
        println!("  (:{}) {n}", show(label));
    }
    for (ty, n) in &report.relationships_by_type {
        println!("  -[:{}]-> {n}", show(ty));
    }
    if report.rejected_total > 0 {
        println!("rejected {} rows:", report.rejected_total);
        for r in listed.rows {
            println!("  {}:{}: {}", show(&r.file), r.line, show(&r.reason));
        }
    }
}

/// The CLI class and envelope `kind` of each typed import failure.
fn classify(e: &ImportError) -> (ErrorClass, ErrorFamily) {
    match e {
        ImportError::Usage(_) => (ErrorClass::Usage, ErrorFamily::Argument),
        ImportError::Validation { .. } => (ErrorClass::Validation, ErrorFamily::Argument),
        ImportError::Conflict(_) => (ErrorClass::Conflict, ErrorFamily::Conflict),
        ImportError::Fatal(_) => (ErrorClass::Fatal, ErrorFamily::Io),
    }
}

fn report_failure(e: &ImportError, mode: Output) -> i32 {
    let (class, family) = classify(e);
    match mode {
        // One diagnostic per failure: the envelope in machine mode, the
        // human line on a terminal.
        Output::Json { pretty } => {
            emit_json(&command_envelope(class, family, &e.to_string()), pretty)
        }
        Output::Human => crate::print_error(format_args!("Error: {e}")),
    }
    class.exit_code()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args;

    #[test]
    fn parse_requires_database_and_nodes() {
        assert!(parse_import_args(&args(&["--nodes", "A=a.csv"]))
            .unwrap_err()
            .to_string()
            .contains("--database"));
        assert!(parse_import_args(&args(&["-d", "./g"]))
            .unwrap_err()
            .to_string()
            .contains("--nodes"));
    }

    #[test]
    fn parse_accepts_repeated_groups_and_flags() {
        let cmd = parse_import_args(&args(&[
            "--database",
            "./g",
            "--nodes",
            "City=City.csv",
            "--nodes",
            "Country=a.csv,b.csv",
            "--relationships",
            "isPartOf=r.csv",
            "--on-error",
            "skip",
            "--check",
            "--json",
            "--max-rows",
            "5",
        ]))
        .unwrap();
        let o = &cmd.options;
        assert_eq!((o.nodes.len(), o.relationships.len()), (2, 1));
        assert_eq!(o.nodes[1].files, ["a.csv", "b.csv"]);
        assert!(o.check && cmd.json && o.on_error == OnError::Skip);
        assert_eq!(cmd.max_rows, Some(5));
    }

    #[test]
    fn parse_rejects_bad_values_memory_and_unknown_flags() {
        let base = ["--nodes", "A=a.csv"];
        let with = |extra: &[&str]| {
            let mut v: Vec<&str> = base.to_vec();
            v.extend_from_slice(extra);
            parse_import_args(&args(&v)).unwrap_err()
        };
        assert!(with(&["-d", ":memory:"]).to_string().contains(":memory:"));
        assert!(with(&["-d", "g", "--on-error", "maybe"])
            .to_string()
            .contains("fail or skip"));
        assert_eq!(
            with(&["-d", "g", "--bogus"]),
            ParseError::unexpected("import", "--bogus")
        );
        assert!(with(&["-d", "g", "-d", "h"])
            .to_string()
            .contains("only once"));
    }

    #[test]
    fn a_url_with_an_equals_sign_is_a_file_not_a_tag() {
        let cmd = parse_import_args(&args(&["-d", "g", "--nodes", "https://h/x.csv?a=b"])).unwrap();
        assert_eq!(cmd.options.nodes[0].tag, "");
        assert_eq!(cmd.options.nodes[0].files, ["https://h/x.csv?a=b"]);
    }
}
