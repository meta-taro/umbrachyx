# Results of 2026-12-07 on Google Cloud: the release run for 0.3.0

`bench/cloud.sh gcp-n2-standard-4 /mnt/nvme/bench` on the second of the
two machines a release is measured on, at the commit measured on AWS
the same day (`b42f862`,
[`../2026-12-07-aws-m6id.xlarge/`](../2026-12-07-aws-m6id.xlarge/)).

## Machine

Compute Engine `n2-standard-4` in `asia-northeast1-b` (Tokyo), on demand:
4 virtual CPUs (Intel Xeon, 2.8 GHz), 16 GB, Ubuntu 24.04.5 with Linux
7.0 (GCP kernel). The logs and every other server's data on one 375 GB
local SSD (NVMe, ext4). Rust 1.98.0, Valkey 9.1.3, Dolt 2.6.2,
PostgreSQL 16.15. Client and servers on the one machine. Synthetic data
only. `machine.txt` is from the machine. The files are named as in the
AWS folder.

## Robustness

Every test passed.

- Killed mid-write, 100 rounds each: 1,425,299 acknowledged writes kept
  and none lost where every commit is synced; for a `plain-async` table,
  1,603,913 kept and 117,138 lost, all of them after the last sync.
- The primary killed, 100 rounds each: every acknowledged write was on
  the replica (525,402 in plain text, 257,089 over TLS).
- The log killed 1,000 times: 34,652 acknowledged writes, none lost.
- Ten thousand seeds of each simulation: all seven passed.
- Next to the neighbours: the server answered throughout; 100 kills kept
  every acknowledged write that was synced (402,546, none lost); out of
  memory with 1 GiB it stopped after 303,360 acknowledged writes, said it
  was out of memory, and every one of them was there when it started
  again.

## Numbers

Three runs, the median. A sync takes longer on this disk than on AWS's,
so every row that waits for one is lower here, for every server.

| A second | Umbrachyx, history | Valkey `always` | PostgreSQL |
|---|---|---|---|
| `GET` while 50 clients write, p50 / p99 | **0.031 / 0.431 ms** | 1.167 / 3.487 ms | 0.072 / 0.788 ms |
| `GET`s while 50 clients write | **19,283** | 797 | 7,550 |
| `GET` p99, 1,000 / 5,000 / 10,000 connections | **15 / 76 / 144 ms** | 21 / 145 / 265 ms | |
| `GET`s, one client | **45,579** | 29,551 | 19,995 |
| Writes, one client | **4,643** | 2,996 | 3,961 |
| Writes, 8 clients | **18,756** | 11,484 | 17,257 |
| Writes, 64 clients | 36,199 | **43,029** | 25,454 |
| Writes, 256 clients | 43,141 | **71,633** | 22,525 |
| `GET`s, 50 clients | 99,900 | **104,822** | 51,362 |
| `GET`s, 50 clients sending 16 at a time | 784,929 | **967,586** | |
| Writes, 50 clients sending 64 at a time | 151,883 | **492,005** | |

| A second | Plain | Valkey `always` | Plain-async | Valkey `everysec` |
|---|---|---|---|---|
| Writes, one client | **4,636** | 2,996 | **46,948** | 27,949 |
| Writes, 8 clients | **20,625** | 11,484 | 76,307 | **105,485** |
| Writes, 64 clients | 43,678 | 43,029 | 101,061 | **106,838** |
| Writes, 256 clients | 53,064 | **71,633** | 76,365 | **89,246** |
| Writes, 50 clients sending 64 at a time | 485,555 | **492,005** | **1,089,918** | 557,880 |

In `everysec.csv` the client used 0.95 to 0.99 of a processor in the
rows from 8, 64 and 256 clients, against both servers: as on AWS, those
rows measured the client.

Reads and writes mixed, 50 clients, operations a second:

| Reads | With history | Plain | Valkey `always` | Plain-async | Valkey `everysec` |
|---|---|---|---|---|---|
| 95% | 98,602 | **118,576** | 51,360 | **124,771** | 78,987 |
| 80% | 80,871 | **98,387** | 48,302 | **124,195** | 77,132 |
| 50% | 53,557 | **71,376** | 44,183 | **119,997** | 73,634 |

Memory, per overwrite: 612 to 623 bytes with history, 589 to 611 in a
latest-value table, 13 to 23 in a plain table, 16 to 17 in Valkey.
Opening five million writes: 40.65 s with history, 2.46 s for a plain
table. A diff of ten changes in two commits: 2.78 to 2.92 µs against
Dolt's 424 to 451 µs; loading a million records 4.4 to 4.6 s against
10 s.

Beside a backup on the log's disk, writes with history were where they
were without one; a `plain-async` table sending 64 at a time gave
953,390 a second where it gave 1,081,081, its slowest write 165 to 232
ms where it was 20 to 21.
