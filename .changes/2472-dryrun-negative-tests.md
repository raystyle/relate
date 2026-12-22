### Notes

- The release dry-run's archive-build and sdist-install legs, and the per-PR unversioned-dependency case, now have seeded-failure suites (`make test-release-dryrun-seeded`): the gates are proven to fail on a seeded archive-only build failure, an unversioned path dependency, wrong sdist answers, a missing sdist build input, an unimportable package and a wrong sdist count.

- The sdist install leg of the release dry-run reported "found 1" when maturin left no sdist (an unmatched glob counted as one entry); it now reports "found 0", and a kept work directory no longer counts an earlier run's sdist.
