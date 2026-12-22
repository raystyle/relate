# Memory meter oracle

`relate/relate/tests/meter_oracle.rs` (with `tests/meter_oracle/`) measures
what the statement memory meter says a statement retained against what a
counting global allocator saw the process hold, per plan operator and per
scale. It is a test-only harness: it ships nothing and changes no engine
behavior. It is its own test binary because it installs a
`#[global_allocator]` ([`test-binaries.md`](test-binaries.md)).

## What it measures

For each corpus case (`meter_oracle/corpus.rs`) at four scales (2,000,
8,000, 16,000 and 32,000 rows):

- **real plain**: the allocator's live-byte high-water of a plain run of
  the statement, above the window's start. No `PROFILE` bookkeeping is in it.
- **baseline**: the same for `RETURN 1` on the same graph (about 11 KB).
- **net**: `real plain - baseline`, clamped at zero. Every ratio and every
  flatness verdict reads net.
- **meter**: the statement ledger's exact peak, read from the `PROFILE`
  run's `statement_peak_working_set_bytes`.

Plain and `PROFILE` are separate runs because the meter is only readable
from `PROFILE`, and `PROFILE` allocates its own bookkeeping; the plain run
is the honest allocator figure. Units differ (allocator request bytes
against the engine's logical size model), so a constant factor between them
is expected; the growth shape across scales is what is compared.

## Running it

```sh
cargo test -p relate --test meter_oracle -- --nocapture
RELATE_METER_REPORT=/tmp/meter.json cargo test -p relate --test meter_oracle
```

The table and the growth table print to stdout; `RELATE_METER_REPORT` also
writes the JSON report. The test holds one `#[test]` that runs everything
serially (a sibling test thread would allocate inside a window), so the
pure checks of the detector are plain functions that test calls first.

## Classification

Every plan operator (`relate_ir::Clause` kind, plus `UNION` arms and the
expression retainers) is classified exhaustively in
`meter_oracle/classify.rs`:

- **Breaker**: declared by ADR-0555 to retain in proportion to input (sort,
  collect, distinct, join build side, aggregate, the write set). Reported,
  never asserted.
- **NonBreaker**: must not retain in proportion to input rows.
- **NotRetaining**: holds no state that grows with the input.
- **NoCase**: may retain, but no hermetic case exercises it yet.

## Determinism

The test runs every statement on one query thread
(`relate_core::with_query_threads(1, ..)`, the typed override; the
`RELATE_QUERY_THREADS` environment variable is not read), over a fixed
fixture, with the workspace's counting allocator. Each plain run records
three figures: the live-byte peak above the window start, the allocation
count and the total bytes requested. The count and the byte sum are tied to
the workload, not to when memory is freed.

Ten runs each of the full test, on macOS (arm64) and in a Linux container
(arm64 native, `rust:1.99-bookworm`) and on GitHub-hosted x86_64 runners
(`ubuntu-latest` and `linux-4-core-x86`, the lanes CI gates on), give identical peak, count and bytes for
every asserted case. The tables follow.

Not identical from run to run, in both environments: `VarLengthExpand`
(peak differs by up to 2.3 KB at 16,000 rows, count by about 40 of 2.2
million) and `PatternComprehension` (peak by 8 B at 2,000 rows on macOS, its
meter by about 700 B at the larger scales). Both are listed not-flat cases;
the gate reads only their verdict, which has a margin of 100% or more, so the
jitter cannot flip it. The source is not identified (suspected: hash-seeded
iteration order inside the operator); no test-side option fixes a hash
seed, and the executor is not changed here. Several Breakers (`CreateBulk`,
`InTransactions`, `UnionDistinct` and others) vary too; they are reported,
never asserted.

### Measured variance (10 runs per platform, net peak in bytes)

macOS arm64:

| case | scales | peak (net) min..max | count min..max | bytes min..max | identical |
|---|---|---|---|---|---|
| UnwindStream | 2000 | 168035 | 8225 | 625872 | yes |
| UnwindStream | 16000 | 172593 | 64351 | 4804019 | yes |
| ScanFilter | 2000 | 10400 | 290 | 34196 | yes |
| ScanFilter | 16000 | 12192 | 427 | 41942 | yes |
| SubqueryScalar | 2000 | 182456 | 112641 | 7030537 | yes |
| SubqueryScalar | 16000 | 182594 | 896767 | 55714260 | yes |
| LoadCsv | 2000 | 433377 | 31403 | 1508900 | yes |
| LoadCsv | 16000 | 663380 | 255526 | 11939217 | yes |
| LimitWindow | 2000 | 32313 | 272 | 70520 | yes |
| LimitWindow | 16000 | 259001 | 270 | 411718 | yes |
| TopKSmall | 2000 | 83725 | 20214 | 1633028 | yes |
| TopKSmall | 16000 | 261460 | 160251 | 12895172 | yes |
| OptionalMatch | 2000 | 90015 | 44208 | 2138614 | yes |
| OptionalMatch | 16000 | 261981 | 352616 | 16917650 | yes |
| PatternComprehension | 2000 | 42009..42017 | 194115 | 13049454 | NO |
| PatternComprehension | 16000 | 259031 | 1552360 | 104320998 | yes |
| VarLengthExpand | 2000 | 742643..742651 | 273601..273606 | 13136293..13136416 | NO |
| VarLengthExpand | 16000 | 5829091..5830827 | 2191897..2191933 | 105093861..105094841 | NO |
| Quantifier | 2000 | 72616 | 6196 | 544084 | yes |
| Quantifier | 16000 | 520620 | 48196 | 4142309 | yes |

Linux arm64 (container):

| case | scales | peak (net) min..max | count min..max | bytes min..max | identical |
|---|---|---|---|---|---|
| UnwindStream | 2000 | 172518 | 8225 | 625840 | yes |
| UnwindStream | 16000 | 172641 | 64351 | 4803987 | yes |
| ScanFilter | 2000 | 10464 | 290 | 34188 | yes |
| ScanFilter | 16000 | 12256 | 427 | 41942 | yes |
| SubqueryScalar | 2000 | 182424 | 112640 | 6998425 | yes |
| SubqueryScalar | 16000 | 182554 | 896766 | 55458148 | yes |
| LoadCsv | 2000 | 433221 | 31401 | 1508508 | yes |
| LoadCsv | 16000 | 663224 | 255524 | 11938825 | yes |
| LimitWindow | 2000 | 32377 | 272 | 70480 | yes |
| LimitWindow | 16000 | 259065 | 270 | 411686 | yes |
| TopKSmall | 2000 | 83765 | 20214 | 1632980 | yes |
| TopKSmall | 16000 | 261508 | 160251 | 12895124 | yes |
| OptionalMatch | 2000 | 90055 | 44208 | 2138582 | yes |
| OptionalMatch | 16000 | 262045 | 352616 | 16917626 | yes |
| PatternComprehension | 2000 | 42033 | 194124 | 13002250 | yes |
| PatternComprehension | 16000 | 259095 | 1552369 | 103937666 | yes |
| VarLengthExpand | 2000 | 742699..742707 | 273614..273619 | 13137227..13137350 | NO |
| VarLengthExpand | 16000 | 5828075..5830363 | 2191910..2191932 | 105094731..105095343 | NO |
| Quantifier | 2000 | 72672 | 6196 | 544076 | yes |
| Quantifier | 16000 | 520676 | 48196 | 4142301 | yes |

x86_64 Linux (`linux-4-core-x86`, 10 runs; `ubuntu-latest` gives the same
numbers, with PatternComprehension's 8 B jitter at 2,000 rows as on macOS):

| case | scales | peak (net) min..max | count min..max | bytes min..max | identical |
| UnwindStream | 2000 | 172534 | 8225 | 626080 | yes |
| UnwindStream | 16000 | 172657 | 64351 | 4804227 | yes |
| ScanFilter | 2000 | 10464 | 290 | 34316 | yes |
| ScanFilter | 16000 | 12256 | 427 | 42062 | yes |
| SubqueryScalar | 2000 | 182440 | 112640 | 6999601 | yes |
| SubqueryScalar | 16000 | 182570 | 896766 | 55459324 | yes |
| LoadCsv | 2000 | 433253 | 31401 | 1509012 | yes |
| LoadCsv | 16000 | 663256 | 255524 | 11939329 | yes |
| LimitWindow | 2000 | 32377 | 272 | 70736 | yes |
| LimitWindow | 16000 | 259065 | 270 | 411942 | yes |
| TopKSmall | 2000 | 83781 | 20214 | 1681004 | yes |
| TopKSmall | 16000 | 261508 | 160251 | 13279148 | yes |
| OptionalMatch | 2000 | 90071 | 44208 | 2170622 | yes |
| OptionalMatch | 16000 | 262061 | 352616 | 17173666 | yes |
| PatternComprehension | 2000 | 42049 | 194131 | 13018533 | yes |
| PatternComprehension | 16000 | 259095 | 1552198 | 104002783 | yes |
| VarLengthExpand | 2000 | 742891 | 273617..273622 | 13440772..13440895 | NO |
| VarLengthExpand | 16000 | 5821916 | 2191699..2191721 | 107403200..107403812 | NO |
| Quantifier | 2000 | 72680 | 6196 | 544204 | yes |
| Quantifier | 16000 | 520684 | 48196 | 4142429 | yes |

Every budgeted case is identical run to run on x86_64 and inside its budget
as it stands (peak growth 123 / 1,792 / 130 / 230,003 B; allocations per
extra row 4.009 / 0.0098 / 56.009 / 16.009; bytes per extra row 298.4 / 0.553 /
3,461 / 745.0, in the order UnwindStream, ScanFilter, SubqueryScalar,
LoadCsv), so no per-arch row is needed.

## The flatness assertion

Per NonBreaker, exactly one of three homes (checked by `check_list`):

- **Excluded**: `ExpandCount`. Its plain and `PROFILE` runs take different
  paths (the plain net is 0 bytes at every scale), a harness artifact.
- **Known not flat**: `meter_oracle/flatness.rs`, `KNOWN_NOT_FLAT`, each row
  with a ticket and a reason. A ratchet that only shrinks: a listed case
  whose net peak measures flat under the report's predicate (`net(8n) <=
  net(n) * 1.5 + 64 KiB`, `Growth::flat` in `report.rs`) fails the test and
  names its ticket, so the fix PR removes the row; adding a row is a
  regression, not a fix.
- **Budgeted**: `BUDGETS`, for the cases that must stay flat
  (`UnwindStream`, `ScanFilter`, `SubqueryScalar`, `LoadCsv`). From `n` to
  `8n` (14,000 extra rows) the net peak may grow by a small per-case slack
  (8 KiB, 4 KiB, 4 KiB and 256 KiB), the allocation count by at most a
  per-extra-row rate and the requested bytes by at most a per-extra-row rate.
  The rates are the measured ones plus under 1%, the larger of the two
  platforms: macOS and Linux arm64 differ by tens of bytes in the rates and
  by up to 4.5 KB in a net peak, so one table covers both and the gate
  chooses nothing by `cfg`. A rate, not a growth factor, because a factor
  stays near 8x whatever each row costs.
  A NonBreaker with no home fails until it gets a budget.

`LoadCsv`'s slack is large on purpose: its net peak grows by about 230 KB
between the scales (16 B per extra row), so the reader holds more of the file
than one row. That is a finding, tracked outside this file; its count and
byte rates are tight.

### What the gate catches

Two temporary mutations of `UnwindSource::pull` (never committed) turn it
red: retaining every element (caught by the net peak), and one extra boxed
allocation per row (caught by the count and byte rates, not the peak).

### Blind spot

The report's 1.5x + 64 KiB predicate, which still decides the not-flat
ratchet, is blunt: 8n - n is 14,000 rows, so growth of `g` bytes per extra row
passes while `g <= (0.5 * base + 65,536) / 14,000`: 4.68 B/row from a zero
base, 4.79 B/row from a 3,000 B base. So 4 B/row (56,000 B) is not detected
by it and 6 B/row (84,000 B) is. `detector_checks.rs` pins both. The budgets
are the tight gate; the blind spot only bounds how far a listed case can
drift before the "remove it" message fires.

### Caveats

The figures come from one machine per platform, the build profile the tests
use, and one allocator. A change of toolchain or of the standard library's
collections can move the rates by a few bytes: re-measure, then re-set the
budget in the same PR, with the new numbers in its description. Never
loosen a budget to make a run pass.

### Fixing a listed case

Fix the operator, run the test, and remove the row from `KNOWN_NOT_FLAT` in
the same PR. If the fixed case should then stay flat, give it a `Budget` in
the same change.

## ADR status

The statement meter is governed by a proposed ADR (ADR-0969). This oracle
asserts only the ADR-0555 flatness rule for NonBreakers; it asserts no
ratio between meter and allocator.
