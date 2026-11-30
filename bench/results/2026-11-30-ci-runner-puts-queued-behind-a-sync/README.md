# Results of 2026-11-30: which puts still waited a sync's length, counted

Not a release run. After a put to a plain-async table was answered
through the sync of the puts before it
([`../2026-11-26-puts-through-a-sync/`](../2026-11-26-puts-through-a-sync/)),
one round in four still had a write that waited as long as a sync
takes. Two builds with counters in them, each run once on a shared
runner of this repository's CI, to see which puts those were and
whether a change removes them.

## Machines

Two runners of four virtual CPUs, one for each file, and not alike:
shared machines are given as they come.

- `before.csv`: Intel Xeon Platinum 8370C. A sync of the held puts
  took about 5 ms, 15 to 24 ms at the longest.
- `after.csv`: AMD EPYC 9V74. A sync took 19 to 39 ms on average over a
  row, and 181 to 351 ms at the longest.

So nothing here compares the two files' writes a second. What carries
over is how the slowest write of a row stands to the length of a sync
on the same machine, and the counts.

## Files

| File | What | Code |
|---|---|---|
| `before.csv` | `counts.sh <binary> 8`: eight rounds of the rows, the server with its default serving threads. The last column is the server's counts since it started; a row's share is the difference from the row before | `c417f2a` with the counters |
| `after.csv` | The same with the change | `0dd82f3` with the counters |
| `counts.sh` | The script as it ran, from a branch made for the trial | |

The counters are in neither commit named: they were on that branch
only. In `before.csv` `turn_long` counts puts that were queued because
the turn was taken for a write that may wait for the disk, and
`turn_busy` those that looked 100 microseconds for a turn another
serving thread kept. In `after.csv` `queued_taken` counts both, and
`looked_for_aside_in_vain` puts that found held puts being written and
no place beside the store within 100 microseconds.

## What it says

Before, from 64 clients, 46 to 61 puts in a row of about 22 syncs were
queued behind a turn that waited for the disk: two or three for each
sync. A sync of the held puts takes the turn, writes what is queued,
and only then makes the place beside the store where puts are answered
meanwhile; a put that looks in between finds a long turn and queues.
Nothing else that could make a put wait was counted even once in those
rows: no put found the store full or the place beside it full, and no
write held the store through a sync of its own.

The slowest write of a row, in milliseconds, eight rounds:

| | Before (a sync about 5, at most 15 to 24) | After (a sync 19 to 39, at most 181 to 351) |
|---|---|---|
| 64 clients | 2.9 to 4.1 in five rounds, 12.6 to 14.0 in three | 1.0 to 3.6 in all eight |
| 256 clients | 4.6 to 4.7 in four, 13.6 to 16.5 in four | 3.3 to 5.1 in all eight |
| 8 clients | 1.9 to 5.2 in all eight | 0.6 to 3.1 in six, 35.7 and 111.6 in two |
| One client | 0.5 to 3.9 | 0.3 to 2.2 |
| 50 clients sending 64 at a time | 8.6 to 19.9 | 82 to 194 |

- **From 64 and 256 clients no write waited a sync's length with the
  change**, on a machine whose syncs were four to eight times longer.
- **Not explained:** with the change 25 to 46 puts a row still looked
  for the place beside the store and did not find it in time, yet no
  write of those rows took longer than 5.1 ms. And two of the eight
  first rows after the server was filled had a write of 36 and 112 ms.
  (Since: the two slow writes waited because the bound, 4 MiB then,
  was reached during a sync that took over 300 ms. The puts that looked
  in vain were not followed further; by the order of the code, the turn
  they found taken writes what is queued before it starts its sync,
  which would take them with it. See
  [`../2026-11-30-first-writes-after-a-fill/`](../2026-11-30-first-writes-after-a-fill/).)
- **Sent 64 at a time on the slower disk, writes still wait**, one in a
  hundred for 77 to 84 ms. There the place beside the store was full
  about 2,100 to 2,600 times a round: at 900,000 writes a second more
  comes during a sync of 20 ms and more, and far more during one of
  181 to 351 ms, than may be held ahead of the disk. That is the bound
  doing what it is for, and what a higher bound would cost and give has
  not been measured since puts were answered through a sync.
