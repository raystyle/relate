//! Env-backed engine open-knob flag family (`--durability-mode`, memory
//! limits, `--max-traversal-depth`, `--safe`/`--no-safe`).

use crate::help::HelpScope;

use super::{parse_authored_value, parse_value, take_value, FlagMatch, SessionFlags};

pub(super) fn apply(
    arg: &str,
    args: &[String],
    i: &mut usize,
    state: &mut SessionFlags,
    scope: HelpScope,
) -> FlagMatch {
    match arg {
        "--durability-mode" => {
            let value = take_value(
                args,
                i,
                arg,
                scope,
                "a value (full, everysecond, or snapshot)",
            );
            state.knobs.durability_mode = Some(parse_value(arg, value, |v| {
                v.parse::<relate::DurabilityMode>()
            }));
        }
        "--logical-graph-size-limit" => {
            let value = take_value(args, i, arg, scope, "a SIZE (bytes or mb/mib/gb/gib)");
            state.knobs.logical_graph_size_limit =
                Some(parse_value(arg, value, relate::parse_memory_limit));
        }
        "--expression-memory-limit" => {
            let value = take_value(
                args,
                i,
                arg,
                scope,
                "a SIZE (bytes, mb/mib/gb/gib, or none)",
            );
            state.knobs.expression_memory_limit = Some(parse_value(
                arg,
                value,
                relate::parse_expression_memory_limit,
            ));
        }
        "--concurrent-logical-workspace-limit" => {
            let value = take_value(args, i, arg, scope, "a SIZE (bytes or mb/mib/gb/gib)");
            state.knobs.concurrent_logical_workspace_limit =
                Some(parse_value(arg, value, relate::parse_memory_limit));
        }
        "--max-traversal-depth" => {
            let desc = format!(
                "a hop count (1 through {})",
                relate::MAX_TRAVERSAL_DEPTH_CEILING
            );
            let value = take_value(args, i, arg, scope, &desc);
            let n = parse_authored_value(|| {
                value
                    .parse::<u32>()
                    .map_err(|_| {
                        relate::Error::semantic(format!("invalid {arg}: '{value}' is not a number"))
                    })
                    .and_then(|n| relate::require_traversal_depth(arg, n))
            });
            state.knobs.max_traversal_depth = Some(n);
        }
        "--safe" | "--no-safe" => {
            state.knobs.safe = Some(arg == "--safe");
        }
        _ => return FlagMatch::Unknown,
    }
    FlagMatch::Applied
}
