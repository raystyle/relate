### Notes

- `scripts/load-perf.sh` reads the store back after each round and fails when it does not hold the expected node and relationship counts, so a timing is never reported for a load that dropped items.
