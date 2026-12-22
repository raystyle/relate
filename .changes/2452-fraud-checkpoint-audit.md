### Notes

- `fraud-checkpoint` now audits its checkpoint (ADR-1010): the node, relationship, account and transfer counts and the total transfer volume taken before the checkpoint must be what the live store and a store reopened from the checkpoint answer. The report and the frozen envelope are unchanged.
