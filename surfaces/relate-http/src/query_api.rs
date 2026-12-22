//! The Query API v2 statement route: `POST /db/{databaseName}/query/v2`
//! (ADR-0232 §3). Request and response shapes are the charter's subset —
//! `statement` / `parameters` / `includeCounters` in,
//! `data.fields` / `data.values` / `bookmarks` / `counters` or
//! `errors[{code,message}]` out.

use serde_json::{json, Map, Value as Json};

use relate::Database;

use crate::http::{Request, RequestHead};
use crate::reply::{
    bad_request, error_envelope, invalid_request_body, Answer, AuthFailure, PendingStatement, Reply,
};
use crate::tx_registry::TxRegistry;
use crate::typed_params::{request_params, RequestDialect};
use crate::v2_envelope::ReplyBody;
use relate_error::{GQLSTATUS_DATABASE_NOT_FOUND, GQLSTATUS_GENERAL};

/// The request body: `statement` (required), `parameters` (optional object of
/// `$name` bindings), `includeCounters` (optional, default false) and
/// `maxExecutionTime` (optional, seconds: the statement's budget, ADR-0692).
/// Everything else the reference API carries (`accessMode`,
/// `impersonatedUser`, `txConfig`) is out of the charter subset and ignored
/// by serde.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatementRequest {
    pub statement: String,
    #[serde(default)]
    pub parameters: Option<Map<String, Json>>,
    #[serde(default)]
    pub include_counters: bool,
    #[serde(default)]
    pub max_execution_time: Option<f64>,
}

/// A request's `maxExecutionTime` (seconds) as the budget it asks for
/// (ADR-0692): absent is `None` (the server default applies), `0` asks for
/// no bound, and a negative, NaN or infinite value is a 400. The one decode
/// the statement route and the transaction routes share.
pub(crate) fn request_budget(seconds: Option<f64>) -> Result<Option<std::time::Duration>, Reply> {
    match seconds {
        None => Ok(None),
        Some(s) if s.is_finite() && s >= 0.0 => std::time::Duration::try_from_secs_f64(s)
            .map(Some)
            .map_err(|_| bad_request("maxExecutionTime is out of range")),
        Some(_) => Err(bad_request(
            "maxExecutionTime must be a non-negative number of seconds",
        )),
    }
}
/// Whether `handle` still has to call `check_authorization`.
pub(crate) enum CredentialGate {
    /// `read_admitted_request` already accepted the credential.
    Accepted,
    /// The gate skipped the check. A query route is still authenticated.
    Public,
}

/// An authentication failure in the Query API envelope.
fn auth_failure(auth: &relate_auth::AuthConfig, err: relate_auth::AuthError) -> Reply {
    AuthFailure::new(auth, err).into_reply()
}

/// Dispatch one parsed request against the database, authenticating first —
/// the same gate order as the MCP surface's `handle_http` (ADR-0232 §1: one
/// auth story, enforced identically on every request): a failed
/// `Authorization: Basic` check against `auth` is a 401 before any routing,
/// so an unauthenticated request learns nothing about routes. The one
/// deliberate exception is `GET /` — the discovery document is public, as
/// in Neo4j (tooling probes it before credentials exist). Then:
/// `POST /db/{databaseName}/query/v2` runs the statement; any other path is a
/// 404, any other method on the route is a 405, and the
/// managed-transaction routes (`…/tx`, `…/tx/{id}`, `…/tx/{id}/commit`)
/// follow ADR-0237. `bolt_direct` is advertised in the discovery document
/// only when this server actually has a Bolt endpoint.
///
/// The auto-commit route's statement is not run here: the answer carries it
/// pending, for the server to run while it writes (`crate::streamed`,
/// ADR-0682); [`Answer::materialize`] collects it instead.
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_pending(
    db: &Database,
    request: &Request,
    auth: &relate_auth::AuthConfig,
    bolt_direct: Option<&str>,
    txs: &TxRegistry,
    gate: CredentialGate,
    extension: Option<&dyn crate::HttpExtension>,
    timeout: relate::TimeoutPolicy,
) -> Answer {
    // The one discovery predicate, surface-owned (the public `GET /`
    // document is a Query API fact, not a wire-layer one): the gate calls it
    // through its probe parameter and carries the classification on Pass;
    // this route reads that carried flag as data. A direct caller (tests,
    // an embedding host) computes it with the predicate.
    // Discovery is the only public Query API route. An extension path may
    // be public too and is answered below. A query route stays
    // authenticated even if a caller marked it public (ADR-0428).
    // `Accepted` means the connection gate already called
    // `check_authorization`; calling it again would verify a Custom
    // credential twice.
    if is_discovery_probe(request) {
        return discovery_document(request, bolt_direct).into();
    }
    let must_check = match gate {
        CredentialGate::Accepted => false,
        CredentialGate::Public => is_query_route(&request.path),
    };
    if must_check {
        if let Err(err) = auth.check_authorization(request.header("authorization")) {
            return auth_failure(auth, err).into();
        }
    }
    let segments: Vec<&str> = request.path.split('/').filter(|s| !s.is_empty()).collect();
    let ["db", database, "query", "v2", rest @ ..] = segments.as_slice() else {
        if let Some(reply) = extension.and_then(|extension| extension.handle(request)) {
            return reply.into();
        }
        return not_found().into();
    };
    // Content negotiation: the response content type is negotiated from
    // the request's Accept header (order-insensitive: any vnd-family entry
    // wins wherever it appears) — Neo4j Browser's
    // driver hard-fails on a bare application/json answer when it asked
    // for the Query API v2 media type. The body shape never changes, and
    // the negotiated media type decides the value encoding at the one
    // success-envelope constructor. Only entries outside the vnd, json and
    // wildcard families (e.g. `application/xml`) get a 406 — the versioned
    // `…vN.N+json`/`+jsonl` spellings are served the typed envelope.
    let Some(media_type) =
        crate::reply::negotiated_media_type(request.header_list("accept").as_deref())
    else {
        return crate::reply::not_acceptable().into();
    };
    // The arms' guards are fallible replies, so the route returns them
    // as `Err` and this one fold turns them into the reply: every arm's
    // `?` keeps the guard order the arm states, without a match per
    // guard (the owner lookup alone would otherwise be spelled once per
    // branch).
    match route(db, request, auth, database, rest, media_type, txs, timeout) {
        Ok(answer) => answer,
        Err(reply) => reply.into(),
    }
}

/// The routed arms of the Query API surface, each guard as `?`: the
/// caller owns discovery, authentication and content negotiation, so an
/// `Err` here is always a reply the arm decided (400/404/405/406).
#[allow(clippy::too_many_arguments)]
fn route(
    db: &Database,
    request: &Request,
    auth: &relate_auth::AuthConfig,
    database: &str,
    rest: &[&str],
    media_type: crate::reply::ResponseMediaType,
    txs: &TxRegistry,
    timeout: relate::TimeoutPolicy,
) -> Result<Answer, Reply> {
    match rest {
        // The auto-commit statement route: POST-only, its parameter
        // dialect resolved by the arm's one guard.
        [] => {
            let dialect = post_dialect(request)?;
            let body = parse_statement_body(&request.body)?;
            // `{databaseName}` selects one of the ADR-0116 fixed
            // namespaces; an unknown name fails with the engine's 42N00
            // DatabaseNotFound.
            let conn = db
                .connect_namespace(database)
                .map_err(|e| crate::reply::namespace_connect_failure(&e))?;
            // A class-less request-side decode rejection is the route's
            // GQLSTATUS_GENERAL 400; the statement itself runs when the
            // reply is written (ADR-0682).
            let params = request_params(dialect, body.parameters.as_ref())
                .map_err(|message| bad_request(&message))?;
            let limit = timeout.resolve(request_budget(body.max_execution_time)?);
            Ok(Answer::pending(PendingStatement {
                conn,
                statement: body.statement,
                params,
                include_counters: body.include_counters,
                media_type,
                limit,
            }))
        }
        // The managed-transaction routes (ADR-0237). Every statement-
        // carrying arm is POST-only through the same one guard.
        ["tx"] => {
            let dialect = post_dialect(request)?;
            let owner = tx_owner(auth, request)?;
            crate::tx::begin(
                db,
                database,
                &request.body,
                media_type,
                txs,
                owner.as_deref(),
                dialect,
                timeout,
            )
            .map(Answer::Ready)
        }
        ["tx", id] => {
            // The method dispatch comes first so the arm's guard order
            // matches its siblings: a statement-carrying request resolves
            // its dialect before the owner is consulted (a 400 outranks a
            // 401), the body-less DELETE consults no dialect at all.
            match request.method.as_str() {
                "POST" => {
                    let dialect = resolve_dialect(request)?;
                    let owner = tx_owner(auth, request)?;
                    crate::tx::run(
                        id,
                        &request.body,
                        media_type,
                        txs,
                        owner.as_deref(),
                        dialect,
                        timeout,
                    )
                    .map(Answer::Ready)
                }
                "DELETE" => {
                    let owner = tx_owner(auth, request)?;
                    crate::tx::rollback(id, txs, media_type, owner.as_deref()).map(Answer::Ready)
                }
                _ => Err(method_not_allowed()),
            }
        }
        ["tx", id, "commit"] => {
            let dialect = post_dialect(request)?;
            let owner = tx_owner(auth, request)?;
            crate::tx::commit(
                id,
                &request.body,
                media_type,
                txs,
                owner.as_deref(),
                dialect,
                timeout,
            )
            .map(Answer::Ready)
        }
        _ => Err(not_found()),
    }
}

/// The auto-commit statement body: the ADR-0860 integer check on the text,
/// then the strict parse — the sibling of `tx::parse_tx_body`.
fn parse_statement_body(body: &[u8]) -> Result<StatementRequest, Reply> {
    relate_model::serde_value::check_integer_tokens(body).map_err(bad_request)?;
    serde_json::from_slice(body).map_err(invalid_request_body)
}

/// Resolve the owner from the verified credential and the host-declared
/// owner header before a managed transaction is opened or accessed.
fn tx_owner(auth: &relate_auth::AuthConfig, request: &Request) -> Result<Option<String>, Reply> {
    let credential = request
        .header("authorization")
        .and_then(relate_auth::presented_credential);
    let header_value = auth.owner_header().and_then(|name| request.header(name));
    auth.transaction_owner(credential.as_deref(), header_value)
        .map_err(|err| auth_failure(auth, err))
}

/// The POST-only statement guard: the one method check a statement-
/// carrying route arm performs, with the ADR-0425 dialect resolution
/// folded into it — a non-POST is the arm's 405, a POST resolves its
/// parameter dialect through [`resolve_dialect`]. One guard, so no arm
/// carries a method check its enclosing match has already answered.
fn post_dialect(request: &Request) -> Result<RequestDialect, Reply> {
    if request.method != "POST" {
        return Err(method_not_allowed());
    }
    resolve_dialect(request)
}

/// Resolve the request dialect, mapping missing or unsupported media types
/// to the route's 400/GQLSTATUS_GENERAL error (ADR-0425).
fn resolve_dialect(request: &Request) -> Result<RequestDialect, Reply> {
    crate::typed_params::request_dialect(request.header("content-type"))
        .map_err(|message| crate::reply::bad_request(&message))
}

/// The 405 envelope: one helper every route arm shares, so a new route
/// never re-spells the guard.
fn method_not_allowed() -> Reply {
    error_envelope(405, GQLSTATUS_GENERAL, "method not allowed")
}

/// The 404 envelope for an unknown path: one helper beside
/// [`method_not_allowed`]; the engine's DatabaseNotFound code, not a
/// re-spelled literal.
fn not_found() -> Reply {
    error_envelope(404, GQLSTATUS_DATABASE_NOT_FOUND, "not found")
}

/// The discovery document at `GET /` (public, as in Neo4j): the query
/// endpoint URL (absolute via the `Host` header when present, root-relative
/// otherwise), the `neo4j_version`/`neo4j_edition` pair clients sniff for,
/// and `bolt_direct` only when this server actually has a Bolt endpoint
/// (`serve` has no `--bolt` today, so the field is absent — the wiring is
/// there for a future one to fill). Kept deliberately minimal.
fn discovery_document(request: &Request, bolt_direct: Option<&str>) -> Reply {
    // One URL prefix, both members formatted from it: no substring surgery
    // on the client-controlled `Host` value.
    let base = request
        .header("host")
        .map(|host| format!("http://{host}"))
        .unwrap_or_default();
    let mut doc = ReplyBody::new([
        (
            "query",
            Json::String(format!("{base}/db/{{databaseName}}/query/v2")),
        ),
        // The tx routes exist (ADR-0237), so the document advertises them.
        (
            "transaction",
            Json::String(format!("{base}/db/{{databaseName}}/query/v2/tx")),
        ),
        (
            "neo4j_version",
            Json::String(env!("CARGO_PKG_VERSION").to_string()),
        ),
        ("neo4j_edition", Json::String("community".to_string())),
        // No SSO here: the fixed empty OIDC list keeps Neo4j Browser from
        // probing (and failing) SSO provider discovery.
        ("auth_config", json!({"oidc_providers": []})),
    ]);
    if let Some(bolt) = bolt_direct {
        doc.insert_member("bolt_direct", Json::String(bolt.to_string()));
    }
    Reply::json(200, doc)
}

/// Whether `head` is the public `GET /` discovery probe: the one predicate,
/// surface-owned. Its callers: the pre-body auth gate (`read_admitted_request`, via the
/// surface's probe parameter) and the route above. The reply-encoding policy
/// does not call it — it consumes the gate's carried `public` flag as data.
/// The public discovery document is a Query API route fact, so it lives
/// beside the route, not in the shared wire module: ADR-0232's discovery
/// document is reachable before credentials exist (tooling probes it), and
/// ADR-0385 §2 keeps it outside the compressed seam, so it carries neither
/// gzip nor `Vary`.
pub(crate) fn is_discovery_probe(head: &RequestHead) -> bool {
    head.method == "GET" && head.path == "/"
}

/// Whether `path` is a Query API route (`/db/{database}/query/v2` and its
/// transaction suffixes). An extension's `is_public` answer does not apply
/// here (ADR-0428).
pub(crate) fn is_query_route(path: &str) -> bool {
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    matches!(segments.as_slice(), ["db", _, "query", "v2", ..])
}

// The tests live in `query_api_tests` — one concern per file, reached
// through this module. The shared whole-body view lives beside the body
// type it reads (`v2_envelope::tests::body_json`).
#[cfg(test)]
#[path = "query_api_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "parameter_missing_tests.rs"]
mod parameter_missing_tests;

#[cfg(test)]
#[path = "notifications_tests.rs"]
mod notifications_tests;

#[cfg(test)]
#[path = "negotiation_tests.rs"]
mod negotiation_tests;

// The typed request dialect's value-contract tests, split from
// `negotiation_tests.rs` by concern (the media-type suite there, the
// typed-parameter contracts here).
#[cfg(test)]
#[path = "typed_params_tests.rs"]
mod typed_params_tests;

#[cfg(test)]
#[path = "plan_tests.rs"]
mod plan_tests;

// The managed-transaction flow tests, split by concern from one 858-line
// file: expiry and the honest deadline, the cap and its reservations, and
// the lease-concurrency tests beside their start_slow harness. The shared
// fixtures (registry, reply helpers, expires, the first-observer assertion)
// stay in `query_api::tests`.
#[cfg(test)]
#[path = "tx_expiry_tests.rs"]
mod tx_expiry_tests;

#[cfg(test)]
#[path = "tx_cap_tests.rs"]
mod tx_cap_tests;

#[cfg(test)]
#[path = "tx_lease_tests.rs"]
mod tx_lease_tests;

#[cfg(test)]
#[path = "statement_timeout_tests.rs"]
mod statement_timeout_tests;
