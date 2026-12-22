### Added

- A byte array now stores as a node or relationship property, durably
  through the write-ahead log and checkpoints; a list holding one is still
  refused with a type error, as in Neo4j. Byte arrays cross every surface
  as bytes — Python `bytes`, JavaScript `Uint8Array`, Go `[]byte`, Java
  `byte[]`, Swift `Data`, .NET `byte[]`, base64 on the wire — instead of a
  list of integers. A store that holds a byte array needs a binary that
  reads value encoding 7; one that holds none is unaffected.
