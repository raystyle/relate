//! Test-only split-admission seams for driving concurrent updates between
//! plan admission and snapshot pinning.

use std::collections::BTreeMap;

use web_time::Instant;

use super::attempt::RetryHost;
use super::cache::CacheUse;
use super::Connection;
use crate::{CancelToken, Error, QueryResult, Result, Value};

impl Connection {
    pub(crate) fn run_with_between_admit_and_pin(
        &mut self,
        cypher: &str,
        params: BTreeMap<String, Value>,
        between: impl FnOnce(),
    ) -> Result<QueryResult> {
        let admission = self.admit_statement(cypher, &params, CacheUse::Query, Instant::now())?;
        between();
        let token = CancelToken::new();
        self.run_admitted(
            admission,
            cypher,
            &params,
            &token,
            RetryHost::ThisThread,
            None,
        )
        .result?
        .into_result()
    }

    pub(crate) fn run_with_between_admit_and_pin_inline_hit(
        &mut self,
        cypher: &str,
        params: BTreeMap<String, Value>,
        between: impl FnOnce(),
    ) -> Result<QueryResult> {
        let admission = self
            .admit_hit_only(cypher, &params, Instant::now())?
            .ok_or_else(|| Error::internal("expected cached raw hit"))?;
        between();
        let token = CancelToken::new();
        self.run_admitted(
            admission,
            cypher,
            &params,
            &token,
            RetryHost::inline_hit(),
            None,
        )
        .result?
        .into_result()
    }

    pub(crate) fn plan_stale_after_between(
        &mut self,
        cypher: &str,
        params: &BTreeMap<String, Value>,
        between: impl FnOnce(),
    ) -> bool {
        let admission = self
            .admit_statement(cypher, params, CacheUse::Query, Instant::now())
            .unwrap();
        between();
        let read = self.inner.read_guard().unwrap();
        admission
            .facts
            .plan
            .is_stale_under_guard(&self.inner, &read)
    }
}
