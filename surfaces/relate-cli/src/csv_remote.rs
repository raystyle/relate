//! `--load-csv-remote`: the CLI's fetcher behind a remote `LOAD CSV` source
//! (ADR-0723). The engine owns the hook ([`relate::CsvRemote`]) and every
//! error's wording; this module is the host half — a capped, redirect-aware
//! GET through [`crate::url_fetch`] (the `--fetch-params` / remote-`--load`
//! posture, ADR-0267), told apart from the engine only by a closed set of
//! failures.
//!
//! Only `relate query` calls [`from_flag`]. `relate serve` has its own
//! argument parser and store options, so a query arriving over Bolt, HTTP or
//! MCP can never reach a fetcher: remote sources are a capability of the
//! process the user typed the statement into.
//!
//! The flag parses in every build (ADR-0270); a build without the
//! `load-csv-remote` feature fails closed when it is passed, like
//! `--fetch-params` without its feature.

use std::sync::Arc;

/// The fetcher to hand the engine for `--load-csv-remote`: `None` when the
/// flag is absent, the CLI's fetcher when it is present and compiled in, and
/// the fail-closed message when it is present in a build without it.
pub(crate) fn from_flag(enabled: bool) -> Result<Option<Arc<dyn relate::CsvRemote>>, String> {
    if !enabled {
        return Ok(None);
    }
    imp::fetcher().map(Some)
}

#[cfg(feature = "load-csv-remote")]
mod imp {
    use std::sync::Arc;
    use std::time::Duration;

    use relate::RemoteFailure;

    use crate::url_fetch::{self, FetchFailure, FetchLimits, TransportKind};

    /// One global timeout per request, redirects and body included — the
    /// bound every CLI-process fetch carries (ADR-0267). The engine's byte
    /// limit is the cap; this is the only other knob, and it is the host's.
    const TIMEOUT: Duration = Duration::from_secs(60);

    #[derive(Debug)]
    struct HttpRemote;

    pub(super) fn fetcher() -> Result<Arc<dyn relate::CsvRemote>, String> {
        Ok(Arc::new(HttpRemote))
    }

    impl relate::CsvRemote for HttpRemote {
        fn fetch(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, RemoteFailure> {
            url_fetch::get(url, &limits(url, max_bytes)).map_err(failure)
        }
    }

    /// The knobs for one source. An `https` source pins every redirect hop to
    /// `https`, so a redirect to plaintext is refused (the remote-database
    /// fetch's posture); an `http` source the user typed is not pinned.
    fn limits(url: &str, max_bytes: u64) -> FetchLimits {
        FetchLimits {
            cap_bytes: max_bytes,
            timeout: TIMEOUT,
            https_only: crate::plaintext::is_https(url),
        }
    }

    /// The shared fetch's failures onto the engine's closed set. The engine
    /// words each one itself, so nothing here — no URL, host or transport
    /// text — can reach a client.
    fn failure(failure: FetchFailure) -> RemoteFailure {
        match failure {
            FetchFailure::Status(status) => RemoteFailure::Status(status),
            FetchFailure::ExceededCap => RemoteFailure::ExceededLimit,
            FetchFailure::Transport { kind, .. } => match kind {
                TransportKind::Timeout => RemoteFailure::Timeout,
                TransportKind::Redirect => RemoteFailure::Redirect,
                TransportKind::Other => RemoteFailure::Unreachable,
            },
            // A body that broke off mid-read. (`Write` is the streaming
            // form's sink failure; the buffered `get` never raises it.)
            FetchFailure::Read(_) | FetchFailure::Write(_) => RemoteFailure::Unreachable,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn an_https_source_pins_every_redirect_hop_and_an_http_source_does_not() {
            for url in [
                "https://example.org/a.csv",
                "HTTPS://example.org/a.csv",
                "Https://example.org/a.csv",
            ] {
                assert!(limits(url, 1).https_only, "{url}");
            }
            for url in ["http://example.org/a.csv", "HTTP://example.org/a.csv", ""] {
                assert!(!limits(url, 1).https_only, "{url:?}");
            }
        }

        #[test]
        fn the_engines_byte_limit_is_the_fetch_cap() {
            assert_eq!(
                limits("https://example.org/", 8_388_608).cap_bytes,
                8_388_608
            );
            assert_eq!(limits("https://example.org/", 5).cap_bytes, 5);
        }

        #[test]
        fn every_fetch_failure_maps_to_one_engine_failure() {
            for (fetch, remote) in [
                (FetchFailure::Status(404), RemoteFailure::Status(404)),
                (FetchFailure::ExceededCap, RemoteFailure::ExceededLimit),
                (
                    FetchFailure::Transport {
                        kind: TransportKind::Timeout,
                        detail: "timeout".into(),
                    },
                    RemoteFailure::Timeout,
                ),
                (
                    FetchFailure::Transport {
                        kind: TransportKind::Redirect,
                        detail: "too many redirects".into(),
                    },
                    RemoteFailure::Redirect,
                ),
                (
                    FetchFailure::Transport {
                        kind: TransportKind::Other,
                        detail: "host not found".into(),
                    },
                    RemoteFailure::Unreachable,
                ),
                (
                    FetchFailure::Read("reset".into()),
                    RemoteFailure::Unreachable,
                ),
                (
                    FetchFailure::Write("full".into()),
                    RemoteFailure::Unreachable,
                ),
            ] {
                assert_eq!(failure(fetch), remote);
            }
        }
    }
}

#[cfg(not(feature = "load-csv-remote"))]
mod imp {
    use std::sync::Arc;

    pub(super) fn fetcher() -> Result<Arc<dyn relate::CsvRemote>, String> {
        Err(
            "--load-csv-remote is not compiled into this build (enable the \"load-csv-remote\" feature)"
                .into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flag_absent_hands_the_engine_no_fetcher() {
        assert!(from_flag(false).unwrap().is_none());
    }

    #[cfg(feature = "load-csv-remote")]
    #[test]
    fn the_flag_present_hands_the_engine_the_fetcher() {
        assert!(from_flag(true).unwrap().is_some());
    }

    #[cfg(not(feature = "load-csv-remote"))]
    #[test]
    fn without_the_feature_the_flag_fails_closed() {
        let error = from_flag(true).err().unwrap();
        assert!(error.contains("not compiled into this build"), "{error}");
        assert!(error.contains("load-csv-remote"), "{error}");
    }
}
