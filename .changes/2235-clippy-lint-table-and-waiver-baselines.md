### Notes

- The workspace now carries one clippy lint table and a root `clippy.toml`
  (ADR-0963): fourteen lints that had no sites are denied outright, and nine
  more are denied with each existing site waived in place by an
  `#[expect(lint, reason = "...")]`. A later change gates the waiver count so
  it only shrinks.
