# Results of 2026-11-30: how much may be answered ahead of the disk

Not a release run. One shared runner of this repository's CI, to see
what the bound on puts answered and not yet on disk costs writes that
are sent many at a time, and what a higher one gives.

## Machine

A CI runner of four virtual CPUs (AMD EPYC 9V74, two cores of two
threads), Ubuntu. A sync of the held puts took 20 to 40 ms there with
4 MiB held at most, and longer the more was written at once. Valkey
9.1.3 and its `valkey-benchmark` as the client, on the server's
machine. Synthetic data only, 32-byte values, a million keys. Shared
machines differ from run to run; everything here was measured in turn
within one run.

## Files

| File | What | Code |
|---|---|---|
| `bounds.csv` | `bounds.sh <binary> 5`: Valkey with `appendfsync everysec`, then a plain-async table with the bound at 4, 16 and 48 MiB, five rounds. Each row: writes a second, the median, 99th percentile and slowest in milliseconds, what the client and the server used of the processors, and the server's counts since it started | `8a113ce`, with the bound read from the environment and the counters, on a branch made for the trial |
| `bounds.sh` | The script as it ran | |

## What it says

`SET`s from 50 clients sending 64 at a time, lowest / median / highest
of five rounds:

| | A second | 99th percentile, ms | Times a round a put found no room |
|---|---|---|---|
| 4 MiB | 536,625 / 685,401 / 860,585 | 77.8 to 153.6 | 1,630 to 2,310 |
| 16 MiB | 665,336 / 987,167 / 1,015,744 | 61.6 to 80.0 | 1,000 to 1,198 |
| 48 MiB | 1,010,101 / 1,047,669 / 1,185,536 | 5.6 to 7.1 | 500 to 600 |
| Valkey, `appendfsync everysec` | 839,983 / 856,531 / 883,783 | 9.2 to 10.5 | |

- With 4 MiB the row is behind Valkey on this runner; with 48 it is
  ahead by a fifth at the median, and its 99th percentile is lower.
- A put still finds no room 500 to 600 times a round with 48 MiB, and
  the slowest write of a round took 116 to 387 ms with it (Valkey's 30
  to 53): a sync of that much took 240 to 290 ms on average here.
- The rows from 1, 8, 64 and 256 clients and the reads never reach the
  bound, and are the same with each.

What a higher bound costs is not in these files: after a failure up to
that many bytes of answered puts can be missing, and that much more
memory can be held.
