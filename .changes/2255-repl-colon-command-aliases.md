### Added

- The shell commands now also answer to their `cypher-shell` spelling, a leading `:` in place of the `.` (`:begin`, `:commit`, `:rollback`, `:param`, `:history`, `:exit`, `:help`, and the dot-only commands too), so a `cypher-shell` script runs through `relate` unchanged and a `:begin` … `:commit` block is one transaction. The `cypher-shell` commands with no counterpart (`:use`, `:source`, `:connect`, `:disconnect`, `:impersonate`, `:access-mode`, `:sysinfo`) stop the run with an error naming the command instead of a parse error.
