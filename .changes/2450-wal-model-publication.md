### Notes

- The WAL state-machine reference model now publishes a real checkpoint
  (also after a power cut) and draws a kill inside an append, a sync or a
  rotation, so the published checkpoint LSN and suffix-only loss are
  checked beside the LSN and resident-record digest (ADR-0268).
