//! Output-formatting flag family (`--mode`/`--format`, format shortcuts,
//! `--noheader`, `--pretty`, `--timings`, `--width`, `--max-rows`).

use relate_formatter::Mode;

use crate::help::HelpScope;
use crate::print_error;

use super::{parse_value, take_value, FlagMatch, SessionFlags};

pub(super) fn apply(
    arg: &str,
    args: &[String],
    i: &mut usize,
    state: &mut SessionFlags,
    scope: HelpScope,
) -> FlagMatch {
    match arg {
        "-json" | "--json" => state.mode = Some(Mode::Json),
        "-csv" | "--csv" => state.mode = Some(Mode::Csv),
        "-markdown" | "--markdown" => state.mode = Some(Mode::Markdown),
        "-jsonl" | "--jsonl" => state.mode = Some(Mode::Jsonl),
        "--toon" => state.mode = Some(Mode::Toon),
        "-noheader" | "--noheader" => state.no_header = true,
        "--pretty" => state.pretty = true,
        "--timings" => state.timings = true,
        "--width" => {
            let value = take_value(args, i, arg, scope, "a value (a terminal width in columns)");
            state.width = Some(parse_value(arg, value, crate::width::parse_width));
        }
        "--max-rows" => {
            let value = take_value(args, i, arg, scope, "a value (a row count; 0 = unlimited)");
            state.max_rows = Some(parse_value(arg, value, crate::row_cap::parse_max_rows));
        }
        "-mode" | "--mode" | "--format" => {
            let value = take_value(
                args,
                i,
                arg,
                scope,
                &format!("a value (one of: {})", Mode::names()),
            );
            match Mode::parse(value) {
                Some(m) => state.mode = Some(m),
                None => {
                    print_error(format!(
                        "Error: invalid mode '{value}' (expected one of: {})",
                        Mode::names()
                    ));
                    std::process::exit(2);
                }
            }
        }
        _ => return FlagMatch::Unknown,
    }
    FlagMatch::Applied
}
