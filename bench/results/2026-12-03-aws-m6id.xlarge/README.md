# Results of 2026-12-03 on AWS: every benchmark and robustness test at `c0c9de7`

`bench/cloud.sh aws-m6id.xlarge /mnt/nvme/bench` on the machine the
releases are measured on, at the head of `develop` (`c0c9de7`), after
the changes since the last run there (2026-11-26): writes with history
entering the tree together, commits in fewer bytes, branches named
without walking their line, and the list of changes waiting no longer
walking each branch.

## Machine

EC2 `m6id.xlarge` in Tokyo, 4 virtual CPUs (Intel Xeon Platinum 8375C),
16 GiB, Ubuntu 24.04.5 with Linux 7.0, the logs on the local NVMe disk.
Rust 1.98.0, Valkey 9.1.3, Dolt 2.6.2, PostgreSQL 16.15. Client and
servers on the one machine. Synthetic data only. `machine.txt` is from
the machine.

## Files

| File | What |
|---|---|
| `run-1/` to `run-3/` | `bench/umbrachyx.sh`, `bench/valkey.sh`, `bench/postgres.sh`, `bench/connections.sh`, `bench/memory.sh`, `bench/mixed.sh`, the Dolt comparison (`compare.md`, `dolt.csv`) |
| `everysec.csv` | `bench/everysec.sh`: a `plain-async` table and Valkey with `appendfsync everysec`, each on a fresh server, in turn, three rounds |
| `backup-same-disk.csv`, `backup-other-disk.csv` | `bench/backup.sh`: writes with and without the server keeping a backup, the backup on the log's disk (three rounds) and on the boot disk (one) |
| `restart.csv` | `bench/restart.sh`: opening a log of five million writes |
| `robustness.txt` | The crash, failover, log-crash and ten-thousand-seed tests |
| `colocated.txt` | `bench/colocated.sh`: rows next to noisy neighbours, then 100 kills next to them |
| `colocated-out-of-memory.txt` | The third part of `bench/colocated.sh`, run on its own afterwards (see below) |

## Robustness

Every test passed.

- Killed mid-write, 100 rounds each: 2,565,726 acknowledged writes kept
  and none lost where every commit is synced; for a `plain-async` table,
  1,710,278 kept and 121,191 lost, all of them after the last sync, as
  that table promises.
- The primary killed, 100 rounds each: every acknowledged write was on
  the replica (1,275,053 in plain text, 542,573 over TLS).
- The log killed 1,000 times: 69,733 acknowledged writes, none lost.
- Ten thousand seeds of each simulation: all seven passed.
- Next to the neighbours: the server answered throughout; 100 kills kept
  every acknowledged write that was synced (569,690, none lost); out of
  memory with 1 GiB it stopped after 297,024 acknowledged writes, said it
  was out of memory, and every one of them was there when it started
  again.

**`colocated.txt` ends with `FAILED: the crash test did not pass`, but
the test passed** (`test result: ok. 2 passed; 0 failed`). The script
looked for `ok. 1 passed`, written when the test file had one test; it
has two now. So the script stopped before its third part. That part was
then run on its own on the same machine, with the setup of the script
and its third part cut out of it unchanged
(`awk '/^# The neighbours/{skip=1} /^echo "# 3\. out of memory/{skip=0} !skip'`),
into `colocated-out-of-memory.txt`. The check in `bench/colocated.sh`
now takes any number of passed tests and no failed one.

## Numbers worth reading first

Three rounds; the ranges are the lowest and highest of them.

A `plain-async` table beside Valkey with `appendfsync everysec`
(`everysec.csv`), both answering before the disk and syncing within a
second:

| Row | Umbrachyx | Valkey | |
|---|---|---|---|
| 1 client, `SET` | 56,243–57,937 | 32,895–35,829 | 1.6–1.8× |
| 8 clients, `SET` | 109,609–110,416 | 145,843–149,551 | 26% lower; **the client was saturated** |
| 64 clients, `SET` | 125,000–156,006 | 145,391–154,131 | from 19% lower to 7% higher; **the client was saturated** |
| 256 clients, `SET` | 111,982–142,207 | 142,288–150,105 | 5–25% lower; **the client was saturated** |
| 50 clients, 64 at a time, `SET` | 1,230,769–1,244,555 | 637,552–672,495 | 1.8–1.9× |
| 50 clients, 16 at a time, `GET` | 1,207,001–1,310,616 | 1,098,298–1,213,592 | 0–19% higher; the client was saturated in two of the three Umbrachyx rounds |

The last column of `everysec.csv` is how much of one processor the
client used. In the rows from 8, 64 and 256 clients it was 0.90–0.99
for both servers: the one-threaded `valkey-benchmark`, on the same
machine, was at its limit, so those rows say how fast the client could
go against each server rather than how fast the server is. On
2026-11-26, with the client on a machine of its own, Umbrachyx had 1.6×
Valkey's writes from 64 clients
(`bench/results/2026-11-26-aws-m6id.xlarge-speed/two-machines.csv`).
These rows need that set-up again before they say which server is
faster.

Writes with history, every commit synced (`backup-*.csv`, no backup),
beside Valkey with `appendfsync always` (`run-*/valkey.csv`), the
setting that promises the same:

| Row | Umbrachyx | Valkey, `always` |
|---|---|---|
| 8 clients | 42,827–43,962 | |
| 64 clients | 65,488–68,855 | 97,895 (run 1) |
| 256 clients | 74,442–76,336 | 120,846 (run 1) |
| 50 clients, 64 at a time | 190,024–201,005 | 677,966 (run 1) |

Keeping a backup (`backup-*.csv`) leaves the writes with history where
they were. For the `plain-async` table, sending 64 at a time, the
slowest write was 168–185 ms without a backup and 16–857 ms with one in
that script; `everysec.csv`, which starts a fresh server for each row,
has 9–11 ms.

Opening a log of five million writes (`restart.csv`): 32.82 s with
history, 2.87 s for a `plain` table.
