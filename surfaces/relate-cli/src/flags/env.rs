//! The env-var default resolvers (ADR-0390, ADR-0463, ADR-0452, LABS-610,
//! ADR-0477, ADR-0470): each flag's `Option` slot resolves against its
//! `RELATE_*` variable here, one fail-open convention (blank is unset, a
//! present-but-bad value is the caller's `Err`) for every knob — the flag
//! policy half; the raw read and the value triage live in [`crate::env`],
//! the crate-root env module. Extracted
//! from `flags.rs` (the parser) — the `lifecycle`/`snapshot_format`/`usage`
//! submodule precedent — so both files stay under the repo's 1k-line file
//! budget; these resolvers have zero argv coupling. Call every resolver
//! only after help, version, and lifecycle commands have exited, so those
//! no-side-effect paths never read the variables.

pub(crate) use crate::env::flag_or_env;
pub(crate) use crate::env::semantic_message;

/// The one engine-seam resolver body (REL8-2806 review): flag wins, else
/// the variable through the engine's pub setting seam, errors mapped to
/// the CLI's plain-String shape. The knobs with a flag-arm pre-check
/// (workspace) or a non-engine parse (safe mode) keep their own bodies.
fn resolve<T>(
    flag: Option<T>,
    name: &'static str,
    seam: fn(Result<String, std::env::VarError>) -> relate::Result<Option<T>>,
) -> Result<Option<T>, String> {
    flag_or_env(flag, || {
        seam(crate::env::raw_env(name)).map_err(semantic_message)
    })
}

/// The env-var default for `--logical-graph-size-limit`, the fallible core
/// (ADR-0390): reads `RELATE_LOGICAL_GRAPH_SIZE_LIMIT` when
/// `--logical-graph-size-limit` was omitted; a bad value is the caller's
/// error (`invalid RELATE_LOGICAL_GRAPH_SIZE_LIMIT: …`), so the query
/// path prints and exits 2 through `parse_value`'s message shape while
/// `serve`'s setup fails through its own `Err(code)` contract (never a bare
/// `process::exit` that bypasses the command's telemetry flush). Call this
/// only after help, version, and lifecycle commands have exited, so those
/// paths do not read the variable.
pub(crate) fn logical_graph_size_limit_from_env_checked(
    logical_graph_size_limit: Option<u64>,
) -> Result<Option<u64>, String> {
    // The engine owns the env contract (blank is unset, a bad or
    // non-UTF-8 value fails open naming the variable): the one parse is
    // the pub setting seam's, like every sibling knob.
    resolve(
        logical_graph_size_limit,
        "RELATE_LOGICAL_GRAPH_SIZE_LIMIT",
        relate::logical_graph_size_limit_from_setting,
    )
}

/// The env-var default for `--expression-memory-limit` (ADR-0463): reads
/// `RELATE_EXPRESSION_MEMORY_LIMIT` when the flag was omitted. Unset or
/// blank keeps the engine default (handled by the engine's resolver); a bad
/// value is the caller's error. Call this only after help, version, and
/// lifecycle commands have exited.
pub(crate) fn expression_memory_limit_from_env_checked(
    expression_memory_limit: Option<u64>,
) -> Result<Option<u64>, String> {
    // The engine owns the env contract: blank is unset, and a present but
    // unusable value (bad UTF-8 or a bad size) fails open, never silently
    // falling back to the default.
    resolve(
        expression_memory_limit,
        "RELATE_EXPRESSION_MEMORY_LIMIT",
        relate::expression_limit_from_setting,
    )
}

/// The env-var default for `--concurrent-logical-workspace-limit`
/// (ADR-0452), the sibling of [`logical_graph_size_limit_from_env_checked`].
/// A positive value turns admission on. Unset or blank leaves it off.
/// `0` and a value that does not parse are the caller's error. Call this
/// only after help, version, and lifecycle commands have exited.
pub(crate) fn concurrent_logical_workspace_limit_from_env_checked(
    concurrent_logical_workspace_limit: Option<u64>,
) -> Result<Option<u64>, String> {
    let flag = concurrent_logical_workspace_limit
        .map(|n| relate::require_positive_memory_limit("--concurrent-logical-workspace-limit", n))
        .transpose()
        .map_err(semantic_message)?;
    // The engine owns the env contract (blank is off, a bad or non-UTF-8
    // value fails open) — the shared resolver body, like every sibling.
    resolve(
        flag,
        "RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT",
        relate::workspace_limit_from_setting,
    )
}

/// The env-var default for `--max-traversal-depth` (LABS-610), the sibling
/// of the two limit resolvers above. The flag's value wins; otherwise
/// `RELATE_MAX_TRAVERSAL_DEPTH`; otherwise the engine default. A value
/// outside 1 through `MAX_TRAVERSAL_DEPTH_CEILING` (10000) is the caller's
/// error, as is a value that does not parse. Unset or blank is the default.
/// Call this only after help, version, and lifecycle commands have exited.
pub(crate) fn max_traversal_depth_from_env_checked(
    max_traversal_depth: Option<u32>,
) -> Result<Option<u32>, String> {
    // The flag was range-checked at parse (flags' and serve_args' one
    // delegation to the engine's enforcer), so the arm passes through.
    // The engine owns the env contract (blank is unset, a bad or non-UTF-8
    // value fails open naming the variable): the one parse is the pub
    // setting seam's, like the durability/expression siblings.
    resolve(
        max_traversal_depth,
        "RELATE_MAX_TRAVERSAL_DEPTH",
        relate::max_traversal_depth_from_setting,
    )
}

/// The safe-mode ladder (LABS-680, ADR-0477): the explicit `--safe` /
/// `--no-safe` wins, then `RELATE_SAFE_MODE` (`1` or `0`), then off.
/// Unset or blank is off; any other value is a usage error naming the
/// variable, the same contract as the sibling limit resolvers. Call this
/// only after help, version, and lifecycle commands have exited.
pub(crate) fn safe_mode_from_env_checked(safe: Option<bool>) -> Result<bool, String> {
    Ok(flag_or_env(safe, || crate::env::bool_env("RELATE_SAFE_MODE"))?.unwrap_or(false))
}

/// The env-var default for `--durability-mode` (ADR-0470), the sibling of
/// [`max_traversal_depth_from_env_checked`]: the flag's value wins;
/// otherwise `RELATE_DURABILITY_MODE`; otherwise the option stays
/// `None` and the engine's own resolution applies the default (`full`) at
/// the open. The engine owns the setting contract (blank is unset, a bad
/// or non-UTF-8 value fails open naming the variable) —
/// [`relate::durability_mode_from_setting`] is that one parse, so the
/// CLI wrapper never re-states the mode vocabulary. Call this only after
/// help, version, and lifecycle commands have exited, so those paths do
/// not read the variable.
pub(crate) fn durability_mode_from_env_checked(
    durability_mode: Option<relate::DurabilityMode>,
) -> Result<Option<relate::DurabilityMode>, String> {
    resolve(
        durability_mode,
        "RELATE_DURABILITY_MODE",
        relate::durability_mode_from_setting,
    )
}

/// The six env-backed open knobs' flag slots (the parsed `Option`s), one
/// carrier so the query session (`main`) and `serve` resolve the same set
/// through the same call — never two six-item ladders that can drift.
#[derive(Default)]
pub(crate) struct OpenKnobFlags {
    pub logical_graph_size_limit: Option<u64>,
    pub expression_memory_limit: Option<u64>,
    pub concurrent_logical_workspace_limit: Option<u64>,
    pub max_traversal_depth: Option<u32>,
    pub safe: Option<bool>,
    pub durability_mode: Option<relate::DurabilityMode>,
}

/// The resolved six: post-ladder values, same names.
pub(crate) struct OpenKnobs {
    pub logical_graph_size_limit: Option<u64>,
    pub expression_memory_limit: Option<u64>,
    pub concurrent_logical_workspace_limit: Option<u64>,
    pub max_traversal_depth: Option<u32>,
    pub safe_mode: bool,
    pub durability_mode: Option<relate::DurabilityMode>,
}

impl OpenKnobs {
    /// The bundle onto the open: the knobs→`OpenOptions` mapping is one
    /// fact, applied by both surfaces (`main`'s literal and serve's
    /// `store_options`), never spread field-by-field per caller.
    pub(crate) fn apply(self, options: &mut relate::OpenOptions) {
        options.logical_graph_size_limit = self.logical_graph_size_limit;
        options.expression_memory_limit = self.expression_memory_limit;
        options.concurrent_logical_workspace_limit = self.concurrent_logical_workspace_limit;
        options.max_traversal_depth = self.max_traversal_depth;
        options.safe_mode = self.safe_mode;
        options.durability_mode = self.durability_mode;
    }
}

/// The one resolution of the six env-backed open knobs (flag, then
/// variable, then the engine default), called once per run by each
/// surface. Call only after help, version, and lifecycle commands have
/// exited, so those no-side-effect paths never read the variables.
pub(crate) fn resolve_open_knobs(flags: &OpenKnobFlags) -> Result<OpenKnobs, String> {
    Ok(OpenKnobs {
        logical_graph_size_limit: logical_graph_size_limit_from_env_checked(
            flags.logical_graph_size_limit,
        )?,
        expression_memory_limit: expression_memory_limit_from_env_checked(
            flags.expression_memory_limit,
        )?,
        concurrent_logical_workspace_limit: concurrent_logical_workspace_limit_from_env_checked(
            flags.concurrent_logical_workspace_limit,
        )?,
        max_traversal_depth: max_traversal_depth_from_env_checked(flags.max_traversal_depth)?,
        safe_mode: safe_mode_from_env_checked(flags.safe)?,
        durability_mode: durability_mode_from_env_checked(flags.durability_mode)?,
    })
}
