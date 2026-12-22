### Fixed

- Relationships with `{id, amount, ts}` properties now store them through the general packed property record (ADR-1007), fixing `null` reads when no other entity carries those property names (#2396) and shrinking every relationship slot from 128 B to 56 B (#2403).
