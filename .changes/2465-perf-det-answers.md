### Notes

- `perf-det` now checks the counted execution of each query against the suite's expected rows (ADR-1010), after the counts are read: a query that answers wrongly reports no counts and fails the run. The recorded counts are unchanged.
