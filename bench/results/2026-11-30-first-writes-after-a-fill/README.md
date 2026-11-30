# Results of 2026-11-30: the first writes after a table was filled

Not a release run. In
[`../2026-11-30-ci-runner-puts-queued-behind-a-sync/`](../2026-11-30-ci-runner-puts-queued-behind-a-sync/)
two of eight rounds had one write of 36 and 112 ms in the first row
after the server was filled, from 8 clients, and nothing counted there
said why: the counts of that row could not be told from the fill's. This
run fills a fresh server the same way and counts the first row apart
from the fill, to see whether the fill leaves something the first
writes then wait for.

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

So the 36 and 112 ms of the earlier run are not explained by these
counts. They were seen on a runner whose syncs took up to 351 ms. On a
runner of the same kind the same day, Valkey's first rows had one write
of 37 and of 253 ms
([`../2026-11-30-ci-runner-bound-on-held-puts/`](../2026-11-30-ci-runner-bound-on-held-puts/)).
Neither machine here had a sync that long, so what a stall of the disk
of that length does to the first row is still not measured.
