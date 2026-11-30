# Results of 2026-11-30: the first writes after a table was filled

Not a release run. In
[`../2026-11-30-ci-runner-puts-queued-behind-a-sync/`](../2026-11-30-ci-runner-puts-queued-behind-a-sync/)
two of eight rounds had one write of 36 and 112 ms in the first row
after the server was filled, from 8 clients, and nothing counted there
said why: the counts of that row could not be told from the fill's. This
run fills a fresh server the same way and counts the first row apart
from the fill, and then does it again with a build whose syncs are made
to stall.

**What it found: those writes waited because the puts held ahead of the
disk had reached their bound, which was 4 MiB then.** A sync that
stalls for 150 ms and more leaves no room for the puts that come
meanwhile. The bound is 48 MiB since, and with it the same stall makes
no write wait.

## Machines

- `ci-runner.csv`: a shared runner of this repository's CI, four
  virtual CPUs (AMD EPYC 7763), Ubuntu. A sync of 4 MiB of held puts
  took about 3 to 4 ms there.
- `container.csv`: a Linux container given two CPUs of an Apple M4
  laptop. Client and server share them; the writes a second are of
  that machine and not to be read beside the other file's.

Valkey 9.1.3's `valkey-benchmark` as the client, on the server's
machine. Synthetic data only, 32-byte values, a million keys.

## Files

| File | What | Code |
|---|---|---|
| `ci-runner.csv` | `first-writes.sh <binary> 16` | `8a113ce` with counters and the bound read from the environment, on a branch made for the trial |
| `container.csv` | `first-writes.sh <binary> 12` | the same |
| `first-writes.sh` | The script as it ran | |
| `container-stalled-sync.csv` | `stalled-sync.sh <binary> 5`, in the container: the rows sent at once, with every sync of held puts followed by a sleep of 0, 150 or 400 ms while the store is still held | the same, with that sleep |
| `stalled-sync.sh` | The script as it ran | |
| `stalled-sync.patch` | The sleep and the script's rounds, as a change to the trial branch's code | |

Each round starts a server on a fresh log with a plain-async table,
fills it from 50 clients sending 64 at a time, and then sends 300,000
`SET`s from 8 clients: at once (`at-once`) or a second later
(`paused`), with at most 4 MiB or 48 MiB of answered puts held ahead of
the disk. The server wrote its counts with the time whenever they
changed; the columns after `max_ms` are what it counted from the moment
the 8 clients started: whether held puts were being written at that
moment, how often during the fill a put had found the place beside the
store full (`full_before`), how often during the row (`full`,
`no_room`), how many puts were queued behind a taken turn, how many
looked for the place beside the store and did not find it in time, how
many syncs of held puts ended during the row, how long the first of
them took in microseconds and when it ended.

## What it says

The slowest write of the row, in milliseconds, and the first sync of
held puts that ended during it:

| | Rounds | Slowest write | First sync took |
|---|---|---|---|
| CI runner, 4 MiB, at once | 16 | 1.2 to 3.4 | 2.8 to 4.3 ms |
| CI runner, 4 MiB, a second later | 16 | 0.4 to 5.1 | 2.8 to 13.3 ms |
| CI runner, 48 MiB, at once | 16 | 1.2 to 3.7 | 38.8 to 64.0 ms |
| CI runner, 48 MiB, a second later | 16 | 1.1 to 4.2 | 7.4 to 12.2 ms |
| Container, 4 MiB, at once | 12 | 1.0 to 2.4 | 2.4 to 4.3 ms |
| Container, 4 MiB, a second later | 12 | 1.1 to 2.5 | 2.0 to 15.2 ms |
| Container, 48 MiB, at once | 12 | 0.8 to 3.0 | 34.4 to 84.4 ms |
| Container, 48 MiB, a second later | 12 | 1.2 to 2.5 | 27.2 to 44.0 ms |

- **The slow first write did not come back: none in 112 rounds.** No
  write of a first row took longer than 5.1 ms.
- **Nothing the fill left made a write wait.** During the fill a put
  found the place beside the store full up to 464 times a round with
  4 MiB; during the row, never, in any round. With 48 MiB the row's
  first sync wrote what the fill had left and took 34 to 84 ms, and the
  writes that came meanwhile were answered in 3.7 ms at most.
- In five rounds held puts were being written when the 8 clients
  started; their slowest writes were like the others'.

Neither machine had a sync as long as the earlier runner's, which took
up to 351 ms in the two rounds with the slow write and 73 to 155 ms in
the six without. So the syncs were made that long
(`container-stalled-sync.csv`, five rounds each):

| Sync stalled for | Bound | Slowest write of the row, ms | Rounds in which a put found no room |
|---|---|---|---|
| 0 ms | 4 MiB | 1.8 to 2.4 | 0 of 5 |
| 0 ms | 48 MiB | 1.0 to 2.2 | 0 of 5 |
| 150 ms | 4 MiB | 107.5 to 112.8 | 5 of 5 |
| 150 ms | 48 MiB | 1.7 to 3.3 | 0 of 5 |
| 400 ms | 4 MiB | 356.6 to 370.7 | 5 of 5 |
| 400 ms | 48 MiB | 12.9 to 23.7 | 5 of 5 |

- **With 4 MiB a stalled sync makes every client wait for the rest of
  it.** A sync starts once half the bound is held, so the puts that
  come meanwhile have 2 MiB at most; these clients fill that in well
  under 150 ms, and each then has one put queued behind the sync (the
  counts as read below). The
  row gave 141,978 to 143,266 writes a second where it gave 295,567 to
  314,795 without the stall. This is what the earlier runner showed.
- **With 48 MiB a stall of 150 ms made no write wait**, and the row
  gave what it gives without one. With 400 ms the count of puts that
  found no room was 16 in every round, where it was 208 with 4 MiB over
  13 syncs: read as one put of each of the 8 clients in one sync,
  counted twice because such a put looks twice, and that sync as the
  first, which writes what the fill, slowed by the same stalls, had
  left. That reading is from the counts and the code, and was not
  checked sync by sync.

The bound is what a failure can lose, so it stays a bound: a disk that
stalls for longer than these clients need to write half of it still
makes them wait.
