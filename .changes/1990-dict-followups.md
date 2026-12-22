### Notes

- Engine: the scope walk chooses its binding policy in one helper, and the
  vortex store build asserts that a live node's label and keys are interned
  instead of skipping them. Internal: no behaviour, disk format or API change.
