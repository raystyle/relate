### Fixed
- A pre-verb `-d`/`--database` before `clone`, `extension` or `agent-context` is now a usage error (`clone takes no --database flag`, exit 2) instead of being silently ignored with exit 0.
