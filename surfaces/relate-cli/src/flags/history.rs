//! The statement-history flag (`--history`, ADR-0945).

use crate::help::HelpScope;
use crate::history::HistorySetting;

use super::{parse_value, take_value, FlagMatch, SessionFlags};

pub(super) fn apply(
    arg: &str,
    args: &[String],
    i: &mut usize,
    state: &mut SessionFlags,
    scope: HelpScope,
) -> FlagMatch {
    if arg != "--history" {
        return FlagMatch::Unknown;
    }
    let value = take_value(
        args,
        i,
        arg,
        scope,
        "a value (a file path, in-memory or disable)",
    );
    state.history = Some(parse_value(arg, value, HistorySetting::parse));
    FlagMatch::Applied
}
