### Notes

- The per-PR release dry-run's crates-closure and packages legs fetch the locked registry dependencies in a named network step with cargo's bounded retry; crates-closure packaging then runs offline, so a packaging failure is never a network failure.
