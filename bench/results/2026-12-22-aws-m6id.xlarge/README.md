# Results of 2026-12-22 on AWS: `develop` after 0.3.0

`bench/cloud.sh aws-m6id.xlarge /mnt/nvme/bench` on the machine the
releases are measured on, at commit `518129e`, the head of `develop`
fifteen days after 0.3.0. Not a release: it measures what the changes
to the serving threads and the tree since 0.3.0 did on the release
machine, beside the 0.3.0 run in
[`../2026-12-07-aws-m6id.xlarge/`](../2026-12-07-aws-m6id.xlarge/).

## Machine

EC2 `m6id.xlarge` in Tokyo, 4 virtual CPUs (Intel Xeon Platinum 8375C),
16 GiB, Ubuntu 24.04.5 with Linux 7.0, the logs on the local NVMe disk.
Rust 1.98.0, Valkey 9.1.3, Dolt 2.6.2, PostgreSQL 16.16. Client and
servers on the one machine. Synthetic data only. `machine.txt` is from
the machine.

The machine was started at 14:34 Japan time and the run began at 14:41.
The first try sent preparing the disk, fetching the code and the run to
the background as one line, and `sudo` in it stopped to wait for the
terminal; the shell was closed and the run started again on its own,
which took those minutes.

## Files

| File | What |
|---|---|
| `run-1/` to `run-3/` | `bench/umbrachyx.sh`, `bench/valkey.sh`, `bench/postgres.sh`, `bench/connections.sh`, `bench/memory.sh`, `bench/mixed.sh`, the Dolt comparison (`compare.md`, `dolt.csv`) |
| `everysec.csv` | `bench/everysec.sh`: a `plain-async` table and Valkey with `appendfsync everysec`, each on a fresh server, in turn, three rounds |
| `backup-same-disk.csv`, `backup-other-disk.csv` | `bench/backup.sh`: writes with and without the server keeping a backup |
| `restart.csv` | `bench/restart.sh`: opening a log of five million writes |
| `robustness.txt` | The crash, failover, log-crash and ten-thousand-seed tests |
| `colocated.txt` | `bench/colocated.sh`: rows next to noisy neighbours, then 100 kills next to them, then out of memory |

## Robustness

Every test passed.

- Killed mid-write, 100 rounds each: 2,949,020 acknowledged writes kept
  and none lost where every commit is synced; for a `plain-async` table,
  1,703,668 kept and 117,220 lost, all after the last sync, as that
  table promises.
- The primary killed, 100 rounds each: every acknowledged write was on
  the replica (1,351,059 in plain text, 543,522 over TLS).
- The log killed 1,000 times: 80,361 acknowledged writes, none lost.
- Ten thousand seeds of each simulation: all seven passed.
- Next to the neighbours: the server answered throughout; 100 kills kept
  every acknowledged write that was synced (709,277, none lost); out of
  memory with 1 GiB it stopped after 298,112 acknowledged writes, said
  it was out of memory, and every one of them was there when it started
  again.

## Numbers

Three runs; the median, with the lowest and highest where the runs
spread. The 0.3.0 column is the median of the same files from
2026-12-07.

Tables that keep their history, every write synced before it is
answered, beside Valkey with `appendfsync always` and PostgreSQL
(`umbrachyx.csv`, `valkey.csv`, `postgres.csv`, `connections.csv`):

| A second | `develop` | 0.3.0 | Valkey `always` | PostgreSQL |
|---|---|---|---|---|
| Writes, one client | **11,162** | 9,458 | 6,677 | 10,703 |
| Writes, 8 clients | **49,751** | 43,346 | 26,011 | 32,745 |
| Writes, 64 clients | 89,807 | 67,797 | **98,184** | 41,712 |
| Writes, 256 clients | 101,833 | 76,104 | **116,414** | 29,699 |
| Writes, 50 clients sending 64 at a time | 298,329 | 197,883 | **640,205** | |
| The same with fewer keys, without and with a token | 222,222 / 56,041 | 179,905 / 45,348 | | |
| `GET`s, one client | **55,006** | 55,310 | 38,095 | 27,835 |
| `GET`s, 50 clients | 136,612 (116,414–156,740) | 145,349 | **152,672** | 69,260 |
| `GET`s, 50 clients sending 16 at a time | 980,392 | 1,062,699 | **1,219,512** | |
| `GET`s while 50 clients write | **19,365** | 24,004 | 1,820 | 3,702 |
| `GET` p99 while 50 clients write | **0.42 ms** | 0.49 ms | 0.98 ms | 0.86 ms |
| `GET` p99, 1,000 / 5,000 / 10,000 connections | **9.6 / 48 / 111 ms** | 8.6 / 51 / 100 ms | 13.5 / 70 / 189 ms | |

- Writes from 64 clients are 91% of Valkey's and from 256 clients 87%;
  at 0.3.0 they were 68% and 65%. Sent 64 at a time, 47% (31% at 0.3.0).
- Reads went the other way on two rows: 50 clients sending 16 at a time
  8% fewer than at 0.3.0, and reads while 50 clients write 19% fewer
  (still about ten times Valkey's). 50 clients sending one at a time
  spread from 116,414 to 156,740 over the runs.

Tables that keep no history: a plain table against Valkey with
`appendfsync always` (`umbrachyx.csv`, `valkey.csv`), and a
`plain-async` table against `everysec`, each on a fresh server in turn
(`everysec.csv`):

| A second | Plain | 0.3.0 | Valkey `always` | Plain-async | 0.3.0 | Valkey `everysec` |
|---|---|---|---|---|---|---|
| Writes, one client | **13,550** | 11,538 | 6,677 | **57,176** | 57,208 | 33,990 |
| Writes, 8 clients | **72,359** | 49,652 | 26,011 | 110,132 | 113,379 | **144,718** |
| Writes, 64 clients | **107,875** | 95,102 | 98,184 | **151,378** | 148,810 | 143,844 |
| Writes, 256 clients | 101,317 | 109,230 | **116,414** | 130,685 | 138,045 | **143,062** |
| Writes, 50 clients sending 64 at a time | **773,994** | 637,755 | 640,205 | **1,217,286** | 1,243,781 | 665,779 |
| `GET`s, 50 clients sending 16 at a time | **1,287,830** | 1,311,475 | 1,219,512 | **1,260,239** | 1,303,781 | 1,185,536 |

The `plain-async` rows from 8, 64 and 256 clients measure the
one-threaded client as much as the servers: in `everysec.csv` it used
0.95 to 0.99 of a processor against Valkey.

Reads and writes mixed, 50 clients, operations a second (`mixed.csv`):

| Reads | With history | Plain | Valkey `always` | Plain-async | Valkey `everysec` |
|---|---|---|---|---|---|
| 95% | 153,090 | **174,422** | 83,962 | **186,624** | 106,900 |
| 80% | 133,155 | **173,614** | 79,530 | **183,583** | 104,941 |
| 50% | 124,541 | **160,880** | 75,120 | **177,906** | 101,414 |

Memory (`memory.csv`, 200,000 keys written twice, run 1): each
overwrite held 622 bytes with history, 579 in a latest-value table, 11
in a plain table and 17 in Valkey.

Opening a log of five million writes (`restart.csv`): 21.80 s with
history, 2.84 s for a plain table; 31.34 s and 2.82 s at 0.3.0.

Diffs and loading against Dolt (`compare.md`, `dolt.csv`, a million
records): a diff of ten changes in two commits took 2.10 to 2.21 µs
against Dolt's 315 to 321 µs, and loading took 2.0 to 2.1 s against 7 s.
