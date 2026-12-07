# Results of 2026-12-07 on AWS: the release run for 0.3.0

`bench/cloud.sh aws-m6id.xlarge /mnt/nvme/bench` on the machine the
releases are measured on, at commit `b42f862`, the head of `develop`
that became 0.3.0 (the commits after it change documents and the
version number only).

## Machine

EC2 `m6id.xlarge` in Tokyo, 4 virtual CPUs (Intel Xeon Platinum 8375C),
16 GiB, Ubuntu 24.04.5 with Linux 7.0, the logs on the local NVMe disk.
Rust 1.98.0, Valkey 9.1.3, Dolt 2.6.2, PostgreSQL 16.15. Client and
servers on the one machine. Synthetic data only. `machine.txt` is from
the machine.

The machine was started at 13:59 Japan time and the run began 23 minutes
later: the person at the screen was asked to confirm the machine's host
key and to hand the console over, and it took that long to be seen.

## Files

| File | What |
|---|---|
| `run-1/` to `run-3/` | `bench/umbrachyx.sh`, `bench/valkey.sh`, `bench/postgres.sh`, `bench/connections.sh`, `bench/memory.sh`, `bench/mixed.sh`, the Dolt comparison (`compare.md`, `dolt.csv`) |
| `everysec.csv` | `bench/everysec.sh`: a `plain-async` table and Valkey with `appendfsync everysec`, each on a fresh server, in turn, three rounds |
| `backup-same-disk.csv`, `backup-other-disk.csv` | `bench/backup.sh`: writes with and without the server keeping a backup, the backup on the log's disk (three rounds) and on the boot disk (one) |
| `restart.csv` | `bench/restart.sh`: opening a log of five million writes |
| `robustness.txt` | The crash, failover, log-crash and ten-thousand-seed tests |
| `colocated.txt` | `bench/colocated.sh`: rows next to noisy neighbours, then 100 kills next to them, then out of memory |

## Robustness

Every test passed.

- Killed mid-write, 100 rounds each: 2,590,671 acknowledged writes kept
  and none lost where every commit is synced; for a `plain-async` table,
  1,712,903 kept and 120,529 lost, all of them after the last sync, as
  that table promises.
- The primary killed, 100 rounds each: every acknowledged write was on
  the replica (1,273,673 in plain text, 532,457 over TLS).
- The log killed 1,000 times: 79,158 acknowledged writes, none lost.
- Ten thousand seeds of each simulation: all seven passed.
- Next to the neighbours: the server answered throughout; 100 kills kept
  every acknowledged write that was synced (574,878, none lost); out of
  memory with 1 GiB it stopped after 296,000 acknowledged writes, said it
  was out of memory, and every one of them was there when it started
  again.

## Numbers

Three runs; the median, and the lowest and highest where they matter.

Tables that keep their history, every write synced before it is
answered, beside Valkey with `appendfsync always` and PostgreSQL:

| A second | Umbrachyx | Valkey `always` | PostgreSQL |
|---|---|---|---|
| `GET` while 50 clients write, p50 / p99 | **0.023 / 0.487 ms** | 0.591 / 0.967 ms | 0.193 / 0.832 ms |
| `GET`s while 50 clients write | **24,004** | 1,845 | 3,984 |
| `GET` p99, 1,000 / 5,000 / 10,000 connections | **8.6 / 51 / 100 ms** | 12.7 / 100 / 141 ms | |
| `GET`s, one client | **55,310** | 37,864 | 27,513 |
| Writes, one client | 9,458 | 6,804 | **11,061** |
| Writes, 8 clients | **43,346** | 26,212 | 33,549 |
| Writes, 64 clients | 67,797 | **100,351** | 42,503 |
| Writes, 256 clients | 76,104 | **117,855** | 32,021 |
| `GET`s, 50 clients | 145,349 | **160,256** | 69,715 |
| `GET`s, 50 clients sending 16 at a time | 1,062,699 | **1,248,440** | |
| Writes, 50 clients sending 64 at a time | 197,883 | **648,508** | |
| The same with fewer keys, without and with a token | 179,905 / 45,348 | | |

Tables that keep no history, against the Valkey setting that promises
the same:

| A second | Plain | Valkey `always` | Plain-async | Valkey `everysec` |
|---|---|---|---|---|
| Writes, one client | **11,538** | 6,804 | **58,038** | 34,223 |
| Writes, 8 clients | **49,652** | 26,212 | **165,700** | 157,604 |
| Writes, 64 clients | 95,102 | **100,351** | 150,489 | **165,289** |
| Writes, 256 clients | 109,230 | **117,855** | 117,716 | **127,959** |
| Writes, 50 clients sending 64 at a time | 637,755 | **648,508** | **1,239,926** | 665,336 |
| `GET`s, 50 clients sending 16 at a time | **1,311,475** | 1,248,440 | **1,323,627** | 1,229,256 |

The rows from 8, 64 and 256 clients against `everysec` say how fast the
client went, not the server: in `everysec.csv` the one-threaded
`valkey-benchmark` on the same machine used 0.91 to 0.99 of a processor
against both servers. With the client on a machine of its own the same
day, a `plain-async` table was ahead of `everysec` on every row
([`../2026-12-07-aws-two-machines/`](../2026-12-07-aws-two-machines/)).

Reads and writes mixed, 50 clients, operations a second (`bench/mixed.sh`):

| Reads | With history | Plain | Valkey `always` | Plain-async | Valkey `everysec` |
|---|---|---|---|---|---|
| 95% | 142,130 | **176,566** | 85,683 | **185,757** | 107,992 |
| 80% | 134,456 | **153,678** | 81,476 | **184,006** | 106,092 |
| 50% | 97,073 | **133,442** | 75,799 | **177,720** | 101,072 |

Memory (`bench/memory.sh`, 200,000 keys written twice): each overwrite
held 612 to 634 bytes with history, 579 to 610 in a latest-value table,
5 to 16 in a plain table, and 16 to 17 in Valkey.

Opening a log of five million writes (`restart.csv`): 31.34 s with
history, 2.82 s for a plain table. On 2026-11-17 it took 57.5 s and 3.3 s.

Diffs and loading against Dolt (`compare.md`, `dolt.csv`, a million
records): a diff of ten changes in two commits took 2.40 to 2.47 µs
against Dolt's 293 to 318 µs, and loading took 3.0 to 3.2 s against 7 s.

Writes beside a backup the server keeps (`backup-*.csv`): with history,
the same as without one. A `plain-async` table sending 64 at a time gave
1,245,244 writes a second without a backup and 780,065 with one on the
log's disk, its slowest write going from 18–60 ms to 543–829 ms; with
the backup on another disk, 1,201,201 and 1,170,732, the slowest 178 and
16 ms.
