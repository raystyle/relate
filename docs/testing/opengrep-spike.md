# Opengrep spike: two rules over the Rust sources

Status: spike, not a gate. The rules live in `scripts/opengrep/rules.yml`; nothing
in CI runs them yet. Result of one local run (opengrep 2.2.0, `opengrep_osx_arm64`
whose sha256 `d7883ca8…6618` matches the release's published digest) over
`relate/`, `surfaces/`, `extensions/` and `clients/`.

## Run it

```sh
# download a release binary for your platform from github.com/opengrep/opengrep
# and verify its digest against the release page, then:
opengrep scan --config scripts/opengrep/rules.yml relate surfaces extensions clients
```

Opengrep reports "partially analyzed: 1 file" (`surfaces/relate-cli/src/serve_cmd.rs`
line 788, a construct its Rust parser does not read); the other files are covered.

## Rules and results

| Rule | Looks for | First draft | After narrowing |
| --- | --- | --- | --- |
| `relate-format-into-query` | `format!` with a Cypher keyword and a `{}` placeholder passed to `query`/`execute`/`run` | 340 (every `format!` that contains a Cypher keyword, prose error messages included) | **7** |
| `relate-log-secret` | `error!`/`warn!`/`info!`/`debug!`/`trace!`/`println!`/`eprintln!` naming an `auth_token`, `access_token`, `bearer`, `password`, `secret`, `credential` or `api_key` | 36 (matched `token` as in the resource-token ledger) | **0** (one false positive from a regex spanning lines, fixed by confining it to one line) |

The seven `relate-format-into-query` findings are each safe on inspection:

- `relate-mcp/src/product/schema.rs` (3): the label goes through `quote_identifier_always`.
- `relate-eggs/src/graph.rs` (2): integer node ids and a numeric constant.
- `relate/src/connection/stats_pump.rs`, `relate/src/test_opts.rs` (2): a test or bench label.

So the rule has no true finding today. Its value is as a ratchet: a new `format!` into a
query is a review prompt.

## What the spike shows

- A text-shaped rule needs the call shape (`conn.query(&format!(…))`) to stay quiet:
  the first draft's 340 findings were mostly error messages that mention `CREATE` or `MATCH`.
- The rule cannot tell a quoted identifier from a raw one. A gate needs either an `// nosem`
  allowlist for the quoted cases or a pattern that follows the value from
  `quote_identifier_always`; both are a per-site cost (7 today).
- Both rules are regular-expression based on metavariables, not taint tracking.
  Opengrep's taint mode for Rust would tie `format!` to a request-controlled source, and is
  the next thing to try.

## Recommendation

Do not gate yet. A gate needs: a CI install with a pinned digest (like
`scripts/install-cargo-deny.sh`), the seven sites annotated, and a decision on whether the
rule set is a ratchet (new findings fail) or a review aid. File that as a follow-up once
the owner wants the layer; the cargo-deny source gate (ADR-0989) is the part that
lands now.
