### Notes

- Every verification gate that can fail a PR or main now ends its failure with a remediation block: the rule behind it, how to fix it, and the escalation path where one exists (the public API and C ABI gates name the `api-break-approved` label as a maintainer's call). `cargo xtask check-guards` carries the text in each guard's table row; the script gates share `scripts/remediation.py` and `scripts/remediation.sh`.
