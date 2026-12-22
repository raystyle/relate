# Property-layout benchmark

`testing/relate-property-bench` measures the candidate per-node property
record layouts of
[ADR-0909](../adr/0909-packed-row-property-records.md) over the real
property data of a store. It reads every node's `properties(n)` through the
public `relate` facade (read-only), interns key names to dense ids in
first-seen order, drops nulls and encodes each node in every layout.

Layouts (`--layout`):

| Name | Record |
| --- | --- |
| `today` | two power-of-two vectors (`u32` key ids, 32 B `Value` slots), one `Arc<str>` per string |
| `interleaved-varint` | `count`, then `key varint, tag, payload` per property, keys ascending; a point read scans forward |
| `sorted-keys-offset-table` | header, sorted keys, one tag byte each, an offset table, then the payload; width-graded keys and offsets; a point read binary-searches the keys |

Values other than null, boolean, integer, float and string (lists, maps,
temporal, point, ...) are stored as their debug text so every layout sees
scalars; the count is reported as `coerced_values`.

## Usage

```bash
cargo run --release -p relate-property-bench -- --store <store-dir> --json
```

One line is printed per layout. With `--json` each line is a JSON object:

```json
{"layout":"today","nodes":5400000,"sampled_nodes":200000,"coerced_values":0,
 "bytes_per_node":{"analytic":0.0,"allocator_adjusted":0.0},
 "point_read_ns":{"0-2":0.0,"9":0.0,"50+":null},"gather_compare_ns":0.0}
```

- `bytes_per_node.analytic`: bytes the layout defines (record bytes; for
  `today`, capacity times `4 + size_of::<Value>()` plus string content),
  summed over every node.
- `bytes_per_node.allocator_adjusted`: live heap bytes of the encoded
  sample as seen by the counting allocator
  (`relate_test_support::counting_alloc`), plus the record handles, per
  node. Allocator rounding below the requested size is not visible.
- `point_read_ns`: median ns of an owned point read (one key per node) over
  nodes of 0-2, exactly 9, and 50 or more properties; `null` when the
  sample has no node of that width.
- `gather_compare_ns`: median ns per 1024-node morsel to read the most
  common integer key from each record (no allocation) and count values
  above the morsel's mean, with no data-dependent branch per row.

## Flags

| Flag | Default | Meaning |
| --- | --- | --- |
| `--store <DIR>` | one of `--store`/`--pokec` required | store directory with Parquet checkpoints, opened read-only; conflicts with `--pokec` |
| `--pokec <NODES>` | none | use the synthetic pokec fixture with that many `:User` nodes instead of a store |
| `--layout <NAME>` | every layout | run only one of `today`, `interleaved-varint`, `sorted-keys-offset-table` |
| `--json` | off | print one JSON object per layout instead of a text line |
| `--sample <N>` | `200000` | nodes retained (evenly strided) for the allocator and timing measurements; analytic bytes always cover every node |
| `--help` | | print usage |

Environment variables: none are read by the benchmark itself; the store
open honours the engine's own (`RELATE_PREVIEW`, `RELATE_PATTERN_ENGINE`).

`cargo test -p relate-property-bench` round-trips every layout against the
`Value` reference on a synthetic 10k-node set.
