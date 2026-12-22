//! The LOAD CSV flag family (ADR-0081, ADR-0723): `--load-csv-dir`,
//! `--load-csv-max-bytes`, `--load-csv-remote` — one sub-parser beside the
//! parse loop's other extracted families (`env`, `snapshot_format`), so
//! `flags.rs` stays under the repo's 1k-line file budget while the family
//! grows.

use crate::help::HelpScope;

use super::{parse_authored_value, take_value, FlagMatch, SessionFlags};

pub(super) fn apply(
    arg: &str,
    args: &[String],
    i: &mut usize,
    state: &mut SessionFlags,
    scope: HelpScope,
) -> FlagMatch {
    match arg {
        "--load-csv-dir" => {
            state.load_csv_dir = Some(std::path::PathBuf::from(take_value(
                args, i, arg, scope, "a path",
            )));
            FlagMatch::Applied
        }
        "--load-csv-max-bytes" => {
            let value = take_value(args, i, arg, scope, "a SIZE (bytes or mb/mib/gb/gib)");
            let n = parse_authored_value(|| relate::parse_load_csv_max_bytes(arg, value));
            state.load_csv_max_bytes = Some(n);
            FlagMatch::Applied
        }
        "--load-csv-remote" => {
            state.load_csv_remote = true;
            FlagMatch::Applied
        }
        _ => FlagMatch::Unknown,
    }
}
