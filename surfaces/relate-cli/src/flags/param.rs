//! Parameter-binding flag family (`--param`, `--fetch-params`).

use crate::help::HelpScope;
use crate::params;

use super::{parse_value, take_value, FlagMatch, SessionFlags};

pub(super) fn apply(
    arg: &str,
    args: &[String],
    i: &mut usize,
    state: &mut SessionFlags,
    scope: HelpScope,
) -> FlagMatch {
    match arg {
        "-param" | "--param" => {
            let value = take_value(args, i, arg, scope, "a value (name=value)");
            let (k, v) = parse_value("--param value", value, params::parse_param_pair);
            state.assignments.insert(k, params::Assignment::Param(v));
        }
        "--fetch-params" => {
            let value = take_value(
                args,
                i,
                arg,
                scope,
                "a value (NAME=SOURCE, a URL or file path)",
            );
            let (name, source) = parse_value(
                "--fetch-params value",
                value,
                params::parse_fetch_assignment,
            );
            state
                .assignments
                .insert(name, params::Assignment::Source(source));
        }
        _ => return FlagMatch::Unknown,
    }
    FlagMatch::Applied
}
