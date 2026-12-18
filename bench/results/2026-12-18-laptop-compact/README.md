# Compacting a plain table's log, on a laptop (2026-12-18)

What `umbrachyx compact` does to the log of a table that keeps no
history, after five million `SET`s of 32-byte values over a space of
1,000,000 keys: the shape `bench/restart.sh` measures, on which the
release machine's log of a plain table was 455 MB.

- Machine: a laptop, Apple M4, macOS 26.6.2, the log on its internal SSD
- Rust 1.98.0, release build; valkey-benchmark 9.1.3 (`-c 50 -P 64`)
- Code: the branch `feat/compaction`, on top of `a60f7ec`
- Command: `compact-measure.sh` in this folder; its output is
  `output.txt`, unedited

| | Before | After |
|---|---|---|
| Bytes on disk | 455,043,945 (the log) | 90,382,523 (a base of 90,382,443 and a log of 80) |
| Opening the store (`umbrachyx tables`), three runs | 2.76 / 2.55 / 2.73 s | 0.60 / 0.70 / 0.72 s |

- The compaction itself took 6.94 s, the store closed.
- 993,210 keys were written at least once; the base keeps the last put
  of each, and the 2 records that were not puts (the table's declaration
  and the branch) as they were.
- A key read back its value afterwards.
- An earlier run the same day gave the same sizes and slower times, for
  a reason not found (opening 9.5 to 15.8 s
  before, 1.4 to 1.8 s after, compaction 23 s). Its output is not kept:
  the script then printed a private path and an account name, and was
  fixed and run again rather than its output edited.
- Times on a laptop are not those of the release machines. The ratio of
  bytes does not depend on the machine.

Not measured here: the release machines, and a table that keeps its
history, which compaction leaves as it is.
