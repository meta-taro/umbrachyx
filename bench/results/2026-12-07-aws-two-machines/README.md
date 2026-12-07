# Results of 2026-12-07 on AWS: the server on one machine, the client on another

Beside the release run of the same day
([`../2026-12-07-aws-m6id.xlarge/`](../2026-12-07-aws-m6id.xlarge/)),
at the same commit (`b42f862`). On the release machine the client and
the server share four virtual CPUs, and from 8 clients up the
one-threaded `valkey-benchmark` used most of a processor against both
servers, so those rows measured the client. Here the client has a
machine of its own (issue #8). Then, on the server's machine, `perf
stat` of one client's writes with history at `0750e61` and `b42f862`
(issue #57).

## Machines

Two EC2 instances in one availability zone of Tokyo, Ubuntu 24.04.5
with Linux 7.0: the server on an `m6id.xlarge` (4 virtual CPUs, 16 GiB,
the logs on its local NVMe disk), the client on an `m6id.2xlarge` (8
virtual CPUs). Rust 1.98.0, Valkey 9.1.3 for both the server and
`valkey-benchmark`. The servers listened on the server's private address
only. Synthetic data, 32-byte values, a million keys.

## Files

| File | What |
|---|---|
| `srv.sh` | What the server's machine ran: builds, then six servers on its private address, then, once the client was done, the `perf stat` rounds |
| `cli.sh` | What the client's machine ran: three rounds, each server in turn, a million writes 64 at a time first, then the rows |
| `two-machines.csv` | The rows, as `valkey-benchmark --csv` gave them (requests a second, p50 and p99 in ms) |
| `perf/` | `perf stat` of the server during 100,000 `SET`s from one client, after the 3.4 million writes `bench/ab.sh` makes first; three rounds, the builds in turn. `.txt` is `perf stat`, `.csv` the client |

The servers: a `plain-async` table and Valkey with `appendfsync
everysec`, which both answer before the disk; a table that keeps its
history and Valkey with `appendfsync always`, which both answer once the
write is synced. Each history round had a fresh server, since history
grows with every write. The history rows are smaller (fewer requests),
not fewer clients.

## Writes and reads, the client on its own machine

The median of three rounds, and the lowest and highest.

| A second | Plain-async | Valkey `everysec` |
|---|---|---|
| Writes, one client | **17,024** (15,662–18,222) | 14,824 (10,173–15,198) |
| Writes, 8 clients | **96,787** (96,656–105,641) | 83,153 (79,834–83,738) |
| Writes, 64 clients | 157,530 (156,372–158,781) | 155,497 (153,116–156,274) |
| Writes, 64 clients, a client of 4 threads | **266,596** (266,524–285,551) | 153,775 (148,082–159,923) |
| Writes, 256 clients, a client of 4 threads | **266,454** (266,383–266,454) | 166,445 (159,770–166,556) |
| Writes, 50 clients sending 64 at a time | **967,820** (912,721–967,937) | 709,408 (693,963–709,723) |
| `GET`s, 50 clients sending 16 at a time | **1,332,667** (1,332,667–1,390,579) | 1,102,840 (1,102,688–1,142,041) |

| A second | With history | Valkey `always` |
|---|---|---|
| Writes, one client | 5,151 (4,477–5,209) | 5,161 (4,855–5,284) |
| Writes, 8 clients | 17,046 (14,592–18,357) | **25,556** (20,060–25,737) |
| Writes, 64 clients | 49,771 (48,356–52,665) | **85,179** (80,593–90,432) |
| Writes, 64 clients, a client of 4 threads | 58,748 (53,955–60,511) | **86,881** (76,864–86,911) |
| Writes, 256 clients, a client of 4 threads | 86,790 (83,126–86,821) | **133,120** (133,120–133,156) |
| Writes, 50 clients sending 64 at a time | 150,580 (145,106–156,495) | **613,685** (613,497–614,251) |
| `GET`s, 50 clients sending 16 at a time | 666,001 (666,001–666,222) | **1,141,552** (1,140,901–1,141,552) |

- **A `plain-async` table is ahead of Valkey's `everysec` on every row
  but one**, and level on that one: 64 clients from a one-threaded
  client, where the client is the limit for both. With the client given
  four threads, two serving threads write 1.6 to 1.7 times what Valkey's
  one thread does.
- **A table that keeps its history is level with Valkey's `always` from
  one client and behind from 8 clients up**: by a third to a half one
  write at a time, about 4 times sent 64 at a time, and 1.7 times on
  `GET`s sent 16 at a time. Every commit there is applied by one thread.
- The rows sent many at a time ran for a few seconds each, and
  `valkey-benchmark` gives their rate from the elapsed time in
  milliseconds, which is why some rounds give the same number.

## One client's writes with history, `perf stat`

Issue #57: one client's writes with history were 5% slower at `c0c9de7`
than at `0750e61` after many writers, from the change that makes cells
enter the tree together on a thread of its own
([`../2026-12-04-aws-one-client/`](../2026-12-04-aws-one-client/)).
The counters of the processor (cycles, instructions, cache misses) are
not given to this kind of instance; the ones of the kernel are.

| 100,000 writes, after 3.4 million | `0750e61` | `b42f862` |
|---|---|---|
| Writes a second | 9,321–9,642 | 8,624–9,394 |
| Context switches | 400,043–401,661 | 500,056–500,219 |
| Moves to another processor | 1,201–1,430 | 144,375–154,590 |
| Processor time, ms | 17,031–17,241 | 19,408–20,286 |

Each write now costs one more switch, the tree's thread being woken, and
about one and a half moves of a thread to another processor, against
almost none before; the server spends 14 to 18% more processor time on
the same writes, round by round. That is where the 5% goes. Keeping the tree's thread on
one processor, or putting the cells in on the writer's thread when only
one writer is waiting, are the ways on; neither is tried here.
