### Notes

- CI: every rust-cache step now saves only from the default branch (the plain variant of `setup-rust-ci` and the nightly and lab workflows saved from pull requests, where an entry is readable by that PR alone and evicts `main`'s from the 10 GB pool), `perf-det`'s data set restores and saves from the default branch only, and a guard fails any cache step that could save from a pull request. No product change.
