# Example: set, list and clear parameters in the shell

Pipe the commands, or type them at the prompt. The expression after
`.param` is evaluated once by the engine, so `date()` stays a date:

```bash
printf '%s\n' \
  ".param {n: 3, day: date('2024-03-14')}" \
  ".param next => \$n + 1" \
  ".param" \
  "RETURN \$next AS next, \$day = date('2024-03-14') AS typed;" \
  ".param clear" \
  ".param" | relate query --database :memory: --jsonl
```

The listing line is `{day: date('2024-03-14'), n: 3, next: 4}`, the
statement prints `{"next":4,"typed":true}`, and the last `.param` prints
`{}`. A launch-time `--param n=1` is the same set: `.param {n: 2}` replaces
it and `.param clear` drops it. The CLI integration tests in
`surfaces/relate-cli/tests/integration/e2e_param_cmd.rs` run these forms
against the binary.
