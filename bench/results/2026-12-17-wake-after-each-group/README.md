# Results of 2026-12-17: the serving threads are woken after each written group

Not a release run. Under clients that each wait for their reply, the
thread that writes the `SET`s wrote every group queued before it woke
the serving threads, so the replies of a group already on disk waited
for the syncs of the groups behind it. These runs try two changes to
how it wakes them, and keep both (`docs/decisions.md`, under the
serving threads).

## Machines

Runners of the public GitHub CI (`ubuntu-latest`), 4 virtual processors
that are 2 cores, x86, shared with others; the log on the runner's disk,
Valkey 9.1.3 built from its tag, `valkey-benchmark` as the client on the
same machine. Each run got whichever processor the runner had
(`machine.txt` in each folder). Synthetic keys and values only. The
release machines were not measured.

## Files

| File | What |
|---|---|
| `trial.yml` | The workflow that ran them: builds the commit before the trial commit as `after` and the one before that as `before`, and Valkey |
| `trial-ab.sh` | 200,000 `SET`s of 32-byte values over a million keys from 8, 16, 32, 64, 128 and 256 clients, on `before`, `after` and Valkey in turn, three rounds, with the processor time and context switches each server used over them (`perf stat`) |
| `ci-wake-only/` | `before`: the server as it was; `after`: the writing thread wakes only the serving threads with `SET`s out. Intel Xeon 6975P-C |
| `ci-each-group-1/`, `ci-each-group-2/` | `before`: wakes only the threads with `SET`s out, once the queue is written; `after`: also wakes them after each group. The same commit run twice: AMD EPYC 9V74, then AMD EPYC 9V45 |

In each folder, `rates.csv` has the `SET`s a second of each row (variant,
clients, round, rate), and `<variant>-c<clients>-r<round>.txt` the counts.

## What it says

Medians of three rounds, `SET`s a second.

**Waking only the threads with `SET`s out** (`ci-wake-only/`) changed
nothing measurable: every row within 2%, and the same processor time and
context switches.

| clients | before | after | Valkey |
|---|---|---|---|
| 8 | 70,423 | 70,897 | 34,728 |
| 16 | 81,599 | 82,169 | 60,114 |
| 32 | 96,759 | 96,946 | 91,743 |
| 64 | 105,876 | 108,167 | 112,296 |
| 128 | 117,371 | 118,203 | 138,217 |
| 256 | 129,032 | 127,877 | 153,965 |

**Waking after each group** (`ci-each-group-2/`, whose rounds agree):

| clients | before | after | change | Valkey |
|---|---|---|---|---|
| 8 | 30,377 | 33,080 | +9% | 17,868 |
| 16 | 45,096 | 55,850 | +24% | 30,331 |
| 32 | 53,677 | 73,855 | +38% | 48,721 |
| 64 | 60,551 | 77,912 | +29% | 67,204 |
| 128 | 63,633 | 82,440 | +30% | 85,179 |
| 256 | 62,325 | 78,094 | +25% | 85,800 |

From 16 clients the slowest round after is faster than the fastest
before. From 128 clients the server switched contexts about a third as
often (about 105,000 and 159,000 times over the 200,000 `SET`s before,
40,000 and 43,000 after) and used 8 to 19% more processor time for them,
as it did from 8 clients; from 32 and 64 clients it used 6 to 13% less.
In `ci-each-group-1/` the disk gave rates that differed up to two and a
half times between rounds of the same row; every median was higher
after, by 15 to 75%.
