//! The CLI's environment-read policy, one home: the raw process read
//! (`real_env`), the set-and-non-empty half every base read shares
//! (`non_empty`), and the boolean-knob policy (`env_bool`). Crate root,
//! beside `home_dir`/`config_dir`: the readers span the crate (the flag
//! resolvers in `flags::env`, the config directory, the eggs' banner and
//! prompt, the agent-mode ladder, the row cap, `--width`, telemetry's
//! invoker, the agent catalog), so no feature module owns another's
//! environment read.

/// The process environment, read raw — the crate's one real-env read.
/// Lossy by design: a present-but-non-UTF-8 value folds to absent
/// (`.ok()`), so the injected seams (agent detection, config dir, banner
/// and prompt style, home dir) treat an unreadable value as unset; the
/// value-backed knobs that must distinguish absent from unreadable take
/// the `Result` themselves ([`env_bool`], the engine's setting seams).
/// Every seam taking an injected `&dyn Fn(&str) -> Option<String>`
/// binds this in production, so the closure is never re-spelled.
pub(crate) fn real_env(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

/// One environment read's shared half: set and non-empty. An empty value
/// never names a base — it is how shells and CI runners spell "cleared".
pub(crate) fn non_empty(env: &dyn Fn(&str) -> Option<String>, key: &str) -> Option<String> {
    env(key).filter(|v| !v.is_empty())
}

/// The set-and-non-empty process-env read: [`non_empty`] over
/// [`real_env`]'s raw read, so a blank value names nothing.
pub(crate) fn non_empty_env(key: &str) -> Option<String> {
    non_empty(&real_env, key)
}

/// [`env_bool`] against the process environment: the one read spelled
/// once, so no call site spells the variable twice.
pub(crate) fn bool_env(name: &'static str) -> Result<Option<bool>, String> {
    env_bool(name, std::env::var(name))
}

/// The raw read with its `Result` intact — the value-backed knobs' read
/// (`flags::env::resolve` reads through here, so the module's own header's
/// claim holds: every process read is this module's). Seams that must
/// distinguish absent from unreadable take the `Result`; the rest take
/// [`real_env`]'s lossy fold.
pub(crate) fn raw_env(key: &str) -> Result<String, std::env::VarError> {
    std::env::var(key)
}

/// The engine's [`relate::Error::Semantic`] payload, without the
/// `semantic error:` display prefix the CLI's `Error:` line would repeat.
pub(crate) fn semantic_message(err: relate::Error) -> String {
    match err {
        relate::Error::Semantic(msg) => msg,
        other => other.to_string(),
    }
}

/// The one ladder rung every env-backed knob shares: a supplied flag wins
/// and the variable is never read (a decided flag beside a bad value
/// stands); absent, the env read resolves. The flag arm's own validation
/// is the caller's — done before the call, so this helper never re-checks.
pub(crate) fn flag_or_env<T>(
    flag: Option<T>,
    env: impl FnOnce() -> Result<Option<T>, String>,
) -> Result<Option<T>, String> {
    match flag {
        Some(_) => Ok(flag),
        None => env(),
    }
}

/// The 1/0 boolean env policy every boolean knob shares (ADR-0407's
/// `RELATE_AGENT_MODE`, ADR-0477's `RELATE_SAFE_MODE`, the eggs'
/// `RELATE_BANNER`): the fail-open triage (unset or blank is `None`; a
/// present-but-not-UTF-8 value is the caller's error naming the variable —
/// the engine's `present_env_value` convention), then `1` is on, `0` is
/// off, anything else is the caller's error — one
/// spelling, so the knobs cannot drift (the NotUnicode axis included: the
/// raw read arrives as its `Result`, never `.ok()`-folded). The error
/// text is the wording the knobs already shipped ("neither 1 nor 0") —
/// a dedup preserves error text, never rewords it. Pure in the raw
/// result, so tests never touch the process environment.
pub(crate) fn env_bool(
    name: &'static str,
    raw: Result<String, std::env::VarError>,
) -> Result<Option<bool>, String> {
    // One match over the raw read: the terminal axes return, the value
    // decodes in place (no intermediate Option, one trim).
    match raw {
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err(format!("invalid {name}: value is not valid UTF-8"))
        }
        Ok(raw) => match raw.trim() {
            "" => Ok(None),
            "1" => Ok(Some(true)),
            "0" => Ok(Some(false)),
            other => Err(format!("invalid {name}: '{other}' is neither 1 nor 0")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::env_bool;

    /// The 1/0 policy's decision table, pure in the raw read: unset and
    /// blank are unset, `1`/`" 1 "`/`0` resolve, any other value and a
    /// non-UTF-8 one are the caller's error naming the variable.
    #[test]
    fn env_bool_decision_table() {
        let var = std::env::var("RELATE_DEFINITELY_UNSET_XYZZY");
        assert_eq!(env_bool("RELATE_DEFINITELY_UNSET_XYZZY", var), Ok(None));
        assert_eq!(
            env_bool("X", Ok("  ".to_string())),
            Ok(None),
            "blank is unset"
        );
        assert_eq!(env_bool("X", Ok("1".to_string())), Ok(Some(true)));
        assert_eq!(env_bool("X", Ok(" 0 ".to_string())), Ok(Some(false)));
        assert_eq!(
            env_bool("X", Ok("yes".to_string())),
            Err("invalid X: 'yes' is neither 1 nor 0".to_string())
        );
        assert_eq!(
            env_bool(
                "X",
                Err(std::env::VarError::NotUnicode(std::ffi::OsString::new()))
            ),
            Err("invalid X: value is not valid UTF-8".to_string()),
            "the NotUnicode axis reaches every caller, never a silent unset"
        );
    }
}
