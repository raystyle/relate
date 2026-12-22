### Fixed

- New WAL segments are now directory-synced upon creation (or upon the first
  durability barrier after relaxed rotation), preventing acknowledged commits
  from vanishing after power loss under strict POSIX or producing segment holes
  under directory-operation reordering.
