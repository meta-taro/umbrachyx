# Listing the changes waiting names a hundred tables at most

`UMBRA.PENDING` named every table a change touched, with how many keys
each. A table is a key's part before the first `/`, so a change whose
keys hold no `/` counts each key as a table: a change of a million
`valkey-benchmark` keys answered with 19 MB (issue #60). The answer now
names the hundred tables with the most keys, in name order, and adds two
fields: `keys`, every key the change touches, and `tables_more`, how
many tables were left out.

## What ran

- Machine: an Apple M4 laptop; a Linux container under colima, 2
  processors, 4 GiB (kernel 6.8.0-117-generic, aarch64).
- Rust 1.99.1, Valkey 9.1.3 (`valkey-benchmark`, `valkey-cli`).
- `develop`: `c0c9de7` (no change to `crates/` since, up to `a7d6ade`).
  `capped`: the change, on `a7d6ade`.
- `pending-stages.sh`, the same script as in
  `bench/results/2026-12-02-pending-without-walking-the-line/`: a branch
  served and written to with `SET`s of 1,000,000 keys sent 64 at a time
  from 50 clients, each one commit; `UMBRA.PENDING` twice and
  `UMBRA.BRANCHES` once after 100,000, 1,000,000 and 5,000,000 commits.
  Each answer is given as microseconds and the bytes it answered with.
- `develop-and-the-change.txt`: three rounds, the builds taking turns,
  with nothing else running on the laptop.
- `first-run-beside-the-tests.txt`: three rounds run first, while the
  laptop was also running the test suite for most of them. Kept as it
  came out; the table below does not use it.

## What it gave

| | `develop` | `capped` |
|---|---|---|
| answer, 100,000 commits | 1.8 MB | 2,127 B |
| answer, 1,000,000 commits | 12.0 MB | 2,129 B |
| answer, 5,000,000 commits | 18.9 MB | 2,129 B |
| `UMBRA.PENDING`, 100,000 commits, ms | 46–49 | 23–25 |
| the same, 1,000,000 commits, ms | 325–377 | 183–238 |
| the same, 5,000,000 commits, ms | 564–637 | 338–415 |

- The answer no longer grows with the tables a change touches.
- The time left is finding the change's keys and checking them for
  conflicts, which grows with the keys the change touched; that is
  needed to count them and to say whether the change would conflict.
