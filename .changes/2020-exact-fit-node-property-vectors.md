### Notes

- A node built from a property map now holds its property vectors at exact
  capacity instead of the next power of two (ADR-0929): a 10-property node
  drops from 576 to 360 bytes, a 3-property node from 144 to 108. Growth
  stays on the reservation ladder.
