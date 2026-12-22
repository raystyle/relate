//! Open-time option resolution: environment defaults for the snapshot codec,
//! memory limit, checkpoint interval, the commit durability policy
//! (ADR-0470), and the ADR-0209 bulk-write batch knobs. Checkpoint
//! execution stays in [`crate::checkpoint`].

use std::sync::Arc;
use std::time::Duration;

use relate_core::{
    parse_expression_memory_limit, parse_memory_limit, parse_positive_memory_limit,
    require_positive_memory_limit, require_traversal_depth, ParsedPreview, PreviewFeatures,
    PreviewSources, ResolvedPreview, MAX_TRAVERSAL_DEPTH,
};
use relate_executor::PatternEngine;
use relate_storage::{CodecOpenConfig, SnapshotCodecKind};

use crate::{DurabilityMode, Error, OpenOptions, Result, DEFAULT_CHECKPOINT_INTERVAL_SECS};

/// Read a non-blank environment value, folding unset, blank, and
/// `VarError::NotUnicode` into `None`. The preview resolver intentionally
/// does not use this helper: it folds `NotUnicode` into `None`, while
/// [`resolve_preview_features`] must fail open on a present-but-invalid
/// value (ADR-0371), so it reads `std::env::var` directly through
/// [`preview_features_from_setting`].
fn env_setting(key: &str) -> Option<String> {
    match std::env::var(key) {
        Ok(s) if !s.trim().is_empty() => Some(s),
        _ => None,
    }
}

/// The snapshot codec this open requests and the codec-specific
/// open-time configuration it carries (ADR-0460, ADR-0834), resolved in
/// one pass: the configuration (the markdown vault's body properties, or
/// the folder codec), then the requested codec (the option, else
/// `RELATE_SNAPSHOT_FORMAT`) — judged against the configuration through
/// the configuration's own codec match, or, with none requested, the
/// codec the configuration selects (a folder codec opens only a folder
/// store).
pub(crate) fn resolve_codec_and_config(
    opts: &OpenOptions,
) -> Result<(Option<SnapshotCodecKind>, Option<CodecOpenConfig>)> {
    let config = resolve_codec_config(opts)?;
    let requested = match opts.snapshot_codec {
        Some(kind) => Some(kind),
        None => env_setting("RELATE_SNAPSHOT_FORMAT")
            .map(|s| s.parse())
            .transpose()?,
    };
    let codec = match (&config, requested) {
        (Some(config), Some(requested)) => {
            config.ensure_matches(requested)?;
            Some(requested)
        }
        (Some(config), None) => config.selected_codec(),
        (None, requested) => requested,
    };
    Ok((codec, config))
}

/// The codec-specific open-time configuration this open carries: the
/// markdown vault's body properties (ADR-0460), or the folder codec
/// (ADR-0834). Both at once is the body configuration set on the
/// folder store the folder codec selects — refused with the
/// configuration's own set-but-ignored error.
fn resolve_codec_config(opts: &OpenOptions) -> Result<Option<CodecOpenConfig>> {
    if let Some(codec) = &opts.folder_codec {
        crate::folder_codec::check_name(codec.info())?;
    }
    let bodies = resolve_markdown_bodies(opts)?.map(CodecOpenConfig::MarkdownBodies);
    match (&opts.folder_codec, bodies) {
        (Some(_), Some(bodies)) => Err(bodies.mismatch_error(SnapshotCodecKind::Folder)),
        (Some(codec), None) => Ok(Some(CodecOpenConfig::Folder(
            relate_storage::FolderOpen::new(Arc::clone(codec)),
        ))),
        (None, bodies) => Ok(bodies),
    }
}

/// The markdown vault's body-property configuration (ADR-0460): the
/// `OpenOptions` value wins, else `RELATE_MARKDOWN_BODY_PROPERTIES`
/// parses with the flag's grammar — a bad value fails open with the
/// same error the flag's parse gives; unset or blank is `None`, the
/// sidecar manifest's recorded configuration.
pub(crate) fn resolve_markdown_bodies(
    opts: &OpenOptions,
) -> Result<Option<relate_storage::MarkdownBodyProperties>> {
    if let Some(bodies) = &opts.markdown_body_properties {
        return Ok(Some(bodies.clone()));
    }
    markdown_bodies_from_setting(std::env::var("RELATE_MARKDOWN_BODY_PROPERTIES"))
}

/// The one environment-value triage the variable-backed resolvers
/// share: unset, blank, and whitespace are `None`; a value that is not
/// valid UTF-8 fails open naming the variable — an invalid value is
/// never silently ignored, the preview-feature contract
/// ([`preview_features_from_setting`]). Pure in the raw result, so
/// tests never touch the process environment.
fn present_env_value(
    name: &'static str,
    raw: std::result::Result<String, std::env::VarError>,
) -> Result<Option<String>> {
    relate_core::present_env_value(raw)
        .map_err(|_| crate::Error::semantic(format!("invalid {name}: value is not valid UTF-8")))
}

/// The markdown vault's body-property configuration from an already-read
/// `RELATE_MARKDOWN_BODY_PROPERTIES` value. Unset, blank, and
/// whitespace are `None` (the sidecar manifest's recorded configuration
/// governs); a present value parses with the flag's grammar. Pure in the
/// raw result, so tests never touch the process environment.
fn markdown_bodies_from_setting(
    raw: std::result::Result<String, std::env::VarError>,
) -> Result<Option<relate_storage::MarkdownBodyProperties>> {
    let Some(spec) = present_env_value("RELATE_MARKDOWN_BODY_PROPERTIES", raw)? else {
        return Ok(None);
    };
    Ok(Some(relate_storage::MarkdownBodyProperties::parse(&spec)?))
}

/// The LOAD CSV per-file byte cap (ADR-0081) from an already-read
/// `RELATE_LOAD_CSV_MAX_BYTES` value: unset, blank, and whitespace are
/// `None` (the 8 MiB default); a present value uses the SIZE grammar of
/// the CLI flag and the same 1..=64 MiB range the typed option enforces,
/// so a bad value — or one that is not valid UTF-8 — fails the open
/// naming the variable, never a silent fall-back to the default. Pure in
/// the raw result, so tests never touch the process environment.
pub(crate) fn load_csv_max_bytes_from_setting(
    raw: std::result::Result<String, std::env::VarError>,
) -> Result<Option<u64>> {
    const NAME: &str = "RELATE_LOAD_CSV_MAX_BYTES";
    let Some(raw) = present_env_value(NAME, raw)? else {
        return Ok(None);
    };
    relate_executor::parse_load_csv_max_bytes(NAME, raw.trim()).map(Some)
}

/// The LOAD CSV per-file byte cap (ADR-0081), resolved once at open: the
/// typed `OpenOptions` value wins — range-checked through the one
/// enforcer, naming the field, the sibling knobs' shape
/// ([`resolve_max_traversal_depth`]) — then `RELATE_LOAD_CSV_MAX_BYTES`,
/// then `None` (the 8 MiB default, which `CsvPolicy::new` applies). The
/// root's own ladder (`OpenOptions.load_csv_dir`, then
/// `RELATE_LOAD_CSV_DIR`) for the cap; the direct `CsvPolicy::new`
/// constructor keeps the generic invalid-configuration refusal for
/// executor-level callers.
pub(crate) fn resolve_load_csv_max_bytes(opts: &OpenOptions) -> Result<Option<u64>> {
    match opts.load_csv_max_bytes {
        Some(n) => relate_executor::require_load_csv_max_bytes("load_csv_max_bytes", n).map(Some),
        None => load_csv_max_bytes_from_setting(std::env::var("RELATE_LOAD_CSV_MAX_BYTES")),
    }
}

/// A renamed limit variable must not resolve as unset. Unset is unlimited,
/// so a deployment still using the old name would open uncapped.
fn reject_renamed_env(old: &str, new: &str) -> Result<()> {
    renamed_env_error(old, new, std::env::var(old))
}

fn renamed_env_error(
    old: &str,
    new: &str,
    raw: std::result::Result<String, std::env::VarError>,
) -> Result<()> {
    match raw {
        Err(std::env::VarError::NotPresent) => Ok(()),
        Ok(value) if value.trim().is_empty() => Ok(()),
        _ => Err(crate::Error::semantic(format!(
            "{old} is set but ignored; set {new}"
        ))),
    }
}

/// Old `CYPHERLITE_*` names whose mechanical `CYPHERLITE_`→`RELATE_`
/// spelling is itself a retired name (the pre-rename engine had already
/// renamed them once): each names its current spelling directly, so the
/// guard never points at a knob the engine also rejects.
// Only the native environment scan reaches this; wasm32 has no
// environment to rename.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn current_spelling(old: &str) -> Option<&'static str> {
    match old {
        "CYPHERLITE_MEMORY_LIMIT" => Some("RELATE_LOGICAL_GRAPH_SIZE_LIMIT"),
        "CYPHERLITE_TOKEN_ADMISSION" => Some("RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT"),
        "CYPHERLITE_CONCURRENT_PEAK_TOKEN_LIMIT" => {
            Some("RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT")
        }
        _ => None,
    }
}

/// The product rename (ADR-0517): every `CYPHERLITE_*` knob became
/// `RELATE_*`. A still-set old name must not resolve as unset — unset is
/// the unlimited/default arm for the limit and safety knobs, so an
/// upgraded deployment would silently lose its configuration. One prefix
/// scan reuses the pair guard's fold; the prefix test is case-insensitive
/// because Windows environment lookup is, and three knobs the pre-rename
/// engine had already renamed once are guided to their *current*
/// spelling, not the mechanical intermediate the engine also rejects.
// The wasm32 early return leaves the native scan and its tail
// unreachable there by construction, so the lint is scoped to this fn.
#[cfg_attr(target_arch = "wasm32", allow(unreachable_code))]
pub fn reject_cypherlite_env() -> Result<()> {
    // The scan iterates the whole environment. wasm32 has none —
    // `std::env::vars_os` is unsupported there and panics (the per-name
    // `std::env::var` reads every other resolver makes resolve as unset on
    // wasm) — and with no environment no `CYPHERLITE_*` name can be set,
    // so the guard is vacuously clean in the browser build.
    #[cfg(target_arch = "wasm32")]
    return Ok(());
    #[cfg(not(target_arch = "wasm32"))]
    for (raw_name, raw_value) in std::env::vars_os() {
        let Some(name) = raw_name.to_str() else {
            continue;
        };
        let upper = name.to_ascii_uppercase();
        if !upper.starts_with("CYPHERLITE_") {
            continue;
        }
        let new = current_spelling(&upper)
            .map(str::to_string)
            .unwrap_or_else(|| upper.replacen("CYPHERLITE_", "RELATE_", 1));
        let raw = match raw_value.to_str() {
            Some(value) => Ok(value.to_string()),
            None => Err(std::env::VarError::NotUnicode(raw_value)),
        };
        renamed_env_error(&upper, &new, raw)?;
    }
    Ok(())
}

pub(crate) fn resolve_memory_limit(opts: &OpenOptions) -> Result<u64> {
    reject_renamed_env("RELATE_MEMORY_LIMIT", "RELATE_LOGICAL_GRAPH_SIZE_LIMIT")?;
    match opts.logical_graph_size_limit {
        Some(n) => Ok(n),
        None => Ok(logical_graph_size_limit_from_setting(std::env::var(
            "RELATE_LOGICAL_GRAPH_SIZE_LIMIT",
        ))?
        .unwrap_or(0)),
    }
}

/// The live graph + index cap from an already-read
/// `RELATE_LOGICAL_GRAPH_SIZE_LIMIT` value (ADR-0390). Unset, blank, and
/// whitespace are `None` (unlimited); a present value uses
/// [`parse_memory_limit`] — a bad value is that error, the same rejection
/// as `--logical-graph-size-limit`, and a value that is not valid UTF-8
/// fails open naming the variable, the sibling resolvers' contract
/// ([`present_env_value`]). Pure in the raw result, so tests never touch
/// the process environment.
pub fn logical_graph_size_limit_from_setting(
    raw: std::result::Result<String, std::env::VarError>,
) -> Result<Option<u64>> {
    from_setting("RELATE_LOGICAL_GRAPH_SIZE_LIMIT", raw, parse_memory_limit)
}

/// The load thread count: the option's `Some` value wins, then
/// `RELATE_LOAD_THREADS`, then the machine's available parallelism. Zero and
/// invalid values fail the open in the fail-before-lease preflight.
pub(crate) fn resolve_load_threads(opts: &OpenOptions) -> Result<relate_core::LoadThreads> {
    relate_core::resolve_load_threads(opts.load_threads)
}

/// The traversal-depth admission limit from an already-read
/// `RELATE_MAX_TRAVERSAL_DEPTH` value (LABS-610). Unset, blank, and
/// whitespace are `None` (the caller applies [`MAX_TRAVERSAL_DEPTH`]). A
/// present value must parse as an integer and pass
/// [`require_traversal_depth`]; a bad value — or one that is not valid
/// UTF-8 — fails open naming the variable, the same contract as the other
/// setting-seam resolvers ([`present_env_value`]). Pure in the raw result,
/// so tests never touch the process environment.
pub fn max_traversal_depth_from_setting(
    raw: std::result::Result<String, std::env::VarError>,
) -> Result<Option<u32>> {
    const NAME: &str = "RELATE_MAX_TRAVERSAL_DEPTH";
    let Some(raw) = present_env_value(NAME, raw)? else {
        return Ok(None);
    };
    // The reason only; the `invalid <name>:` prefix is the shared wrap's.
    let n = raw
        .trim()
        .parse::<u32>()
        .map_err(|_| crate::Error::semantic(format!("'{raw}' is not a number")))
        .map_err(|e| invalid_named(NAME, e))?;
    require_traversal_depth(NAME, n).map(Some)
}

/// The traversal-depth admission limit (LABS-610, ADR-0466): the flag's
/// `Some` value wins, then `RELATE_MAX_TRAVERSAL_DEPTH`, then the
/// default. A bad value fails the open before the store lease, the same
/// fail-before-lease contract as the memory limit.
pub(crate) fn resolve_max_traversal_depth(opts: &OpenOptions) -> Result<u32> {
    match opts.max_traversal_depth {
        Some(n) => require_traversal_depth("max_traversal_depth", n),
        None => Ok(
            max_traversal_depth_from_setting(std::env::var("RELATE_MAX_TRAVERSAL_DEPTH"))?
                .unwrap_or(MAX_TRAVERSAL_DEPTH),
        ),
    }
}

/// Resolve the per-allocation expression cap (ADR-0463): an explicit
/// [`OpenOptions`] value wins; `None` reads
/// `RELATE_EXPRESSION_MEMORY_LIMIT` (`SIZE`, or `none`/`0` for no cap);
/// unset keeps the generous engine default — never silently off.
pub(crate) fn resolve_expression_memory_limit(opts: &OpenOptions) -> Result<Option<u64>> {
    let configured = match opts.expression_memory_limit {
        Some(n) => Some(n),
        None => expression_limit_from_setting(std::env::var("RELATE_EXPRESSION_MEMORY_LIMIT"))?,
    };
    Ok(match configured {
        // The SIZE grammar's `none`/`0` opt-out is `None` end to end.
        Some(0) => None,
        Some(n) => Some(n),
        None => Some(relate_executor::EXPRESSION_BUDGET_BYTES),
    })
}

/// The largest memo budget (whole MiB) whose byte form fits a `u64`.
const MAX_MEMO_BUDGET_MIB: u64 = u64::MAX >> 20;

/// Resolve the executor memo budget in whole MiB (ADR-0657): an explicit
/// [`OpenOptions`] value wins, then `RELATE_EXPRESSION_MEMO_BUDGET`, then
/// the default. A bad value fails the open naming the setting.
pub(crate) fn resolve_expression_memo_budget(opts: &OpenOptions) -> Result<u64> {
    match opts.expression_memo_budget {
        Some(mib) => require_memo_budget("expression_memo_budget", mib),
        None => expression_memo_budget_from_setting(std::env::var("RELATE_EXPRESSION_MEMO_BUDGET")),
    }
}

/// The memo budget from the raw `RELATE_EXPRESSION_MEMO_BUDGET` read:
/// unset or blank is the default; otherwise a plain non-negative integer
/// of MiB (no sign, no unit). Pure in the raw result, so tests never touch
/// the process environment.
pub(crate) fn expression_memo_budget_from_setting(
    raw: std::result::Result<String, std::env::VarError>,
) -> Result<u64> {
    const NAME: &str = "RELATE_EXPRESSION_MEMO_BUDGET";
    let Some(raw) = present_env_value(NAME, raw)? else {
        return Ok(relate_executor::DEFAULT_MEMO_BUDGET_MIB);
    };
    let mib = raw.trim().parse::<u64>().map_err(|_| {
        crate::Error::semantic(format!(
            "invalid {NAME} '{raw}': expected a non-negative whole number of MiB"
        ))
    })?;
    require_memo_budget(NAME, mib)
}

fn require_memo_budget(name: &str, mib: u64) -> Result<u64> {
    if mib > MAX_MEMO_BUDGET_MIB {
        return Err(crate::Error::semantic(format!(
            "invalid {name} {mib}: exceeds {MAX_MEMO_BUDGET_MIB} MiB"
        )));
    }
    Ok(mib)
}

/// Bytes from the raw `RELATE_EXPRESSION_MEMORY_LIMIT` read: `None`
/// (unset or blank) leaves the engine default to the caller; `none`/`0` is
/// the explicit no-cap opt-out. A present-but-unusable value (bad UTF-8 or a
/// bad size) fails open, like [`workspace_limit_from_setting`].
pub fn expression_limit_from_setting(
    raw: std::result::Result<String, std::env::VarError>,
) -> Result<Option<u64>> {
    from_setting(
        "RELATE_EXPRESSION_MEMORY_LIMIT",
        raw,
        parse_expression_memory_limit,
    )
}

/// The one present→parse→wrap flow the named setting seams share:
/// [`present_env_value`]'s triage, the knob's parse, the [`invalid_named`]
/// wrap. A seam with a post-parse gate (the traversal depth's range
/// enforcer) keeps its own body — the gate's error is already authored.
fn from_setting<T>(
    name: &'static str,
    raw: std::result::Result<String, std::env::VarError>,
    parse: impl FnOnce(&str) -> Result<T>,
) -> Result<Option<T>> {
    let Some(raw) = present_env_value(name, raw)? else {
        return Ok(None);
    };
    parse(raw.trim())
        .map(Some)
        .map_err(|e| invalid_named(name, e))
}

/// The `invalid <name>: <reason>` wrap the named setting seams share —
/// one spelling, so two knobs' bad-value errors cannot drift.
fn invalid_named(name: &str, e: Error) -> Error {
    match e {
        crate::Error::Semantic(msg) => crate::Error::semantic(format!("invalid {name}: {msg}")),
        other => other,
    }
}

/// A positive u64 env knob with the memory limit's contract: a set value
/// that does not parse fails open with the same semantic error; zero is
/// rejected (these knobs gate on `>= threshold`, where 0 would batch
/// everything). Pure in the raw value, like [`parse_memory_limit`],
/// so tests never touch the process environment.
fn positive_u64_setting(name: &str, raw: Option<&str>, default: u64) -> Result<u64> {
    match raw {
        Some(raw) => raw
            .parse::<u64>()
            .ok()
            .filter(|v| *v > 0)
            .ok_or_else(|| crate::Error::semantic(format!("invalid {name} '{raw}'"))),
        None => Ok(default),
    }
}

/// The per-commit WAL payload cap (ADR-0650): the
/// `OpenOptions::wal_payload_limit` option with the
/// `RELATE_WAL_PAYLOAD_LIMIT` fallback, unset keeping the 256 MiB default
/// (`Error::WAL_PAYLOAD_CAP_BYTES`). A present-but-invalid value fails open
/// naming the source the value came from — the same contract as every
/// memory knob, never a silent fall-back to the default. The cap is
/// bounded by the WAL frame format's own record-length field
/// (`MAX_RECORD_PAYLOAD`), so a value the format cannot encode is refused
/// at resolution.
pub(crate) fn resolve_wal_payload_limit(opts: &OpenOptions) -> Result<u64> {
    resolved_wal_payload_limit(
        opts.wal_payload_limit,
        std::env::var("RELATE_WAL_PAYLOAD_LIMIT"),
    )
}

/// The pure core of [`resolve_wal_payload_limit`]: the option, the
/// already-read environment value, and the default. Each source's parse
/// failure and frame-bound refusal name that source — the field or the
/// variable the operator actually set — and unset-everywhere keeps the
/// 256 MiB default.
fn resolved_wal_payload_limit(
    option: Option<u64>,
    setting: std::result::Result<String, std::env::VarError>,
) -> Result<u64> {
    match option {
        Some(n) => bounded_wal_payload_limit(
            require_positive_memory_limit("wal_payload_limit", n)?,
            "wal_payload_limit",
        ),
        None => match wal_payload_limit_from_setting(setting)? {
            Some(cap) => bounded_wal_payload_limit(cap, "RELATE_WAL_PAYLOAD_LIMIT"),
            None => Ok(relate_core::Error::WAL_PAYLOAD_CAP_BYTES),
        },
    }
}

/// Refuse a cap the WAL frame format cannot encode (ADR-0650), through
/// relate-storage's one check — the same comparison, bound and refusal
/// sentence its own constructors run — so the two spellings cannot drift;
/// the source label names where the value came from.
fn bounded_wal_payload_limit(cap: u64, source: &str) -> Result<u64> {
    relate_storage::check_payload_cap(cap, source).map(|()| cap)
}

fn positive_size_from_setting(
    name: &'static str,
    raw: std::result::Result<String, std::env::VarError>,
) -> Result<Option<u64>> {
    match present_env_value(name, raw)? {
        Some(raw) => parse_positive_memory_limit(name, &raw).map(Some),
        None => Ok(None),
    }
}

/// The `RELATE_WAL_PAYLOAD_LIMIT` value: unset, blank, and whitespace are
/// `Ok(None)` (the caller keeps the default); a present value uses
/// [`parse_positive_memory_limit`], the same `SIZE` grammar as every memory
/// knob, and a bad value fails naming the variable. Pure in the raw value,
/// so tests never touch the process environment.
fn wal_payload_limit_from_setting(
    raw: std::result::Result<String, std::env::VarError>,
) -> Result<Option<u64>> {
    positive_size_from_setting("RELATE_WAL_PAYLOAD_LIMIT", raw)
}

/// The ADR-0209 bulk-write batching knobs, resolved once at open from
/// `RELATE_BULK_BATCH_THRESHOLD` / `RELATE_BULK_BATCH_BUDGET`
/// (tests set them to exercise batching on small graphs). Set-but-bad
/// values fail open, never silently fall back.
pub(crate) fn resolve_bulk_batch_limits() -> Result<(u64, u64)> {
    let threshold = positive_u64_setting(
        "RELATE_BULK_BATCH_THRESHOLD",
        env_setting("RELATE_BULK_BATCH_THRESHOLD").as_deref(),
        relate_executor::DEFAULT_BATCH_THRESHOLD,
    )?;
    let budget = positive_u64_setting(
        "RELATE_BULK_BATCH_BUDGET",
        env_setting("RELATE_BULK_BATCH_BUDGET").as_deref(),
        relate_executor::DEFAULT_BATCH_BUDGET,
    )?;
    Ok((threshold, budget))
}

/// A concurrent logical-workspace pool from an already-read
/// `RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT` value (ADR-0452).
///
/// Unset, blank, and whitespace leave admission off (`Ok(None)`). A
/// present value uses [`relate_core::parse_positive_memory_limit`],
/// the same `SIZE` grammar as the live-graph cap. `0`, a bad SIZE, and a
/// value that is not valid UTF-8 fail open naming the variable. This
/// takes the [`std::env::var`] result so a present-but-unusable value is
/// never treated as unset. Pure in that result, so tests never touch the
/// process environment.
pub fn workspace_limit_from_setting(
    raw: std::result::Result<String, std::env::VarError>,
) -> Result<Option<u64>> {
    positive_size_from_setting("RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT", raw)
}

/// Token admission limits (ADR-0452). A positive concurrent
/// logical-workspace limit turns the pool on. Unset leaves it off. The
/// engine does not invent a default capacity.
pub(crate) fn resolve_token_limits(opts: &OpenOptions) -> Result<crate::token_budget::TokenLimits> {
    reject_renamed_env(
        "RELATE_CONCURRENT_PEAK_TOKEN_LIMIT",
        "RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT",
    )?;
    reject_renamed_env(
        "RELATE_TOKEN_ADMISSION",
        "RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT",
    )?;
    let capacity = match opts.concurrent_logical_workspace_limit {
        Some(n) => Some(require_positive_memory_limit(
            "concurrent_logical_workspace_limit",
            n,
        )?),
        None => workspace_limit_from_setting(std::env::var(
            "RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT",
        ))?,
    }
    .map(|n| std::num::NonZeroU64::new(n).expect("positive memory limit validators reject zero"));
    Ok(crate::token_budget::TokenLimits { capacity })
}

pub(crate) fn preview_features_from_setting(
    raw: std::result::Result<String, std::env::VarError>,
) -> Result<ParsedPreview> {
    Ok(PreviewFeatures::parse_env(
        present_env_value(relate_core::PREVIEW_ENV_VAR, raw)?.as_deref(),
    ))
}

pub(crate) struct PreflightPreview {
    env: ParsedPreview,
    option: PreviewFeatures,
}

impl PreflightPreview {
    pub(crate) fn union_with(&self, config: &relate_storage::StoreConfig) -> PreviewFeatures {
        PreviewSources::new(
            self.env.features(),
            config.preview().features(),
            self.option,
        )
        .union()
    }

    pub(crate) fn complete(self, config: &relate_storage::StoreConfig) -> ResolvedPreview {
        ResolvedPreview::new(&self.env, config.preview(), self.option)
    }
}

pub(crate) fn resolve_preflight_preview(opts: &OpenOptions) -> Result<PreflightPreview> {
    Ok(PreflightPreview {
        env: preview_features_from_setting(std::env::var(relate_core::PREVIEW_ENV_VAR))?,
        option: opts.preview,
    })
}

/// Pre-open preview features known before opening `uri` (ADR-0371, ADR-0719, ADR-0931):
/// resolves `RELATE_PREVIEW` (failing loud only on non-UTF-8), joins `opts.preview`,
/// and peeks any directory-store `relate.yaml` through [`relate_storage::peek_preflight_config`].
/// Returns `Ok(None)` when `uri` names a `.rl` bundle or a remote scheme (both may carry store
/// config that only open reads), and `Ok(Some(features))` for existing directory stores,
/// memory URIs, or nonexistent local paths.
#[doc(hidden)]
pub fn preflight_preview_features(
    uri: &str,
    opts: &OpenOptions,
) -> Result<Option<PreviewFeatures>> {
    let preflight = resolve_preflight_preview(opts)?;
    let Some(declared) = relate_storage::peek_preflight_config(uri)? else {
        return Ok(None);
    };
    Ok(Some(preflight.union_with(&declared)))
}

/// The diagnostic pattern-engine switch (ADR-0519) from an already-read
/// `RELATE_PATTERN_ENGINE` value. Unset, blank, and whitespace are
/// [`PatternEngine::Auto`] (today's routing exactly); a present value
/// parses with [`PatternEngine::from_str`]'s grammar — `auto`, `nfa`, or
/// `walk` — and a value that is not one of the three fails open naming
/// the variable and all three, never a silent fallback. A value that is
/// not valid UTF-8 fails open naming the variable, the preview-feature
/// contract ([`present_env_value`]). Pure in the raw result, so tests
/// never touch the process environment.
pub(crate) fn pattern_engine_from_setting(
    raw: std::result::Result<String, std::env::VarError>,
) -> Result<PatternEngine> {
    let Some(value) = present_env_value("RELATE_PATTERN_ENGINE", raw)? else {
        return Ok(PatternEngine::Auto);
    };
    value
        .parse()
        .map_err(|cause| Error::semantic(format!("invalid RELATE_PATTERN_ENGINE: {cause}")))
}

/// The diagnostic pattern-engine switch (ADR-0519):
/// `RELATE_PATTERN_ENGINE`, read once at open — the
/// `RELATE_PARSER` precedent's resolution site and precedence. See
/// [`pattern_engine_from_setting`] for the contract.
pub(crate) fn resolve_pattern_engine() -> Result<PatternEngine> {
    pattern_engine_from_setting(std::env::var("RELATE_PATTERN_ENGINE"))
}

/// The LOAD CSV root from the ladder's chosen raw value (ADR-0081): blank
/// is unset ([`relate_core::is_blank_env_value`], the one blank test), so a
/// blank typed option and a blank variable both leave local files denied; a
/// set value is a path as written, so a path that is not valid UTF-8 stays
/// usable. Pure in the raw value.
pub(crate) fn load_csv_dir_from_setting(
    raw: Option<std::ffi::OsString>,
) -> Option<std::path::PathBuf> {
    raw.filter(|v| !relate_core::is_blank_env_value(v))
        .map(std::path::PathBuf::from)
}

/// The LOAD CSV root (ADR-0081), resolved once at open: the typed
/// `OpenOptions.load_csv_dir` wins, then `RELATE_LOAD_CSV_DIR`, then `None`
/// (local files denied); blank at either rung is unset
/// ([`load_csv_dir_from_setting`]).
pub(crate) fn resolve_load_csv_dir(opts: &OpenOptions) -> Option<std::path::PathBuf> {
    load_csv_dir_from_setting(
        opts.load_csv_dir
            .clone()
            .map(Into::into)
            .or_else(|| std::env::var_os("RELATE_LOAD_CSV_DIR")),
    )
}

/// The timed-checkpoint period from an already-read
/// `RELATE_CHECKPOINT_INTERVAL_SECS` value. Unset, blank, and whitespace
/// are `None` (the default governs); a present value is whole seconds
/// (`0` disables the timer) and one that is not fails the open naming the
/// variable and the value — never a silent default. Pure in the raw
/// result, so tests never touch the process environment.
pub(crate) fn checkpoint_interval_from_setting(
    raw: std::result::Result<String, std::env::VarError>,
) -> Result<Option<Duration>> {
    from_setting("RELATE_CHECKPOINT_INTERVAL_SECS", raw, |value| {
        value.parse::<u64>().map(Duration::from_secs).map_err(|_| {
            Error::semantic(format!(
                "expected a whole number of seconds (0 disables), got '{value}'"
            ))
        })
    })
}

/// The timed-checkpoint period: the option's value wins, then
/// `RELATE_CHECKPOINT_INTERVAL_SECS`, then the 300 s default. A set value
/// that does not parse fails the open (in the fail-before-lease
/// preflight), the contract every value variable carries.
pub(crate) fn resolve_checkpoint_interval(opts: &OpenOptions) -> Result<Duration> {
    match opts.checkpoint_interval {
        Some(d) => Ok(d),
        None => Ok(checkpoint_interval_from_setting(std::env::var(
            "RELATE_CHECKPOINT_INTERVAL_SECS",
        ))?
        .unwrap_or(Duration::from_secs(DEFAULT_CHECKPOINT_INTERVAL_SECS))),
    }
}

/// The commit durability policy (ADR-0077) from an already-read
/// `RELATE_DURABILITY_MODE` value (ADR-0470). Unset, blank, and
/// whitespace are `None` (the `OpenOptions` value, then the default
/// `full`, govern); a present value parses with
/// [`DurabilityMode::from_str`]'s grammar — a bad value fails with the
/// variable named, and a value that is not valid UTF-8 fails open naming
/// the variable, the preview-feature contract
/// ([`present_env_value`]). Pure in the raw result, so tests never touch
/// the process environment.
pub fn durability_mode_from_setting(
    raw: std::result::Result<String, std::env::VarError>,
) -> Result<Option<DurabilityMode>> {
    let Some(value) = present_env_value("RELATE_DURABILITY_MODE", raw)? else {
        return Ok(None);
    };
    value
        .parse()
        .map(Some)
        .map_err(|cause| Error::semantic(format!("invalid RELATE_DURABILITY_MODE: {cause}")))
}

/// The commit durability policy (ADR-0077, ADR-0470): the option's
/// `Some(mode)` wins, then `RELATE_DURABILITY_MODE`, then
/// [`DurabilityMode::default`] (`full`) — the same ladder as
/// [`resolve_checkpoint_interval`]: a set value that does not parse fails
/// the open (in the fail-before-lease preflight),
/// never a silent default.
pub(crate) fn resolve_durability_mode(opts: &OpenOptions) -> Result<DurabilityMode> {
    Ok(match opts.durability_mode {
        Some(mode) => mode,
        None => durability_mode_from_setting(std::env::var("RELATE_DURABILITY_MODE"))?
            .unwrap_or_default(),
    })
}

#[cfg(test)]
#[path = "open_config/tests.rs"]
mod tests;
#[cfg(test)]
mod cypherlite_env_guard_tests {
    use super::current_spelling;

    #[test]
    fn double_renamed_knobs_name_their_current_spelling() {
        assert_eq!(
            current_spelling("CYPHERLITE_MEMORY_LIMIT"),
            Some("RELATE_LOGICAL_GRAPH_SIZE_LIMIT")
        );
        assert_eq!(
            current_spelling("CYPHERLITE_TOKEN_ADMISSION"),
            Some("RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT")
        );
        assert_eq!(
            current_spelling("CYPHERLITE_CONCURRENT_PEAK_TOKEN_LIMIT"),
            Some("RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT")
        );
        assert_eq!(current_spelling("CYPHERLITE_PREVIEW"), None);
    }
}
