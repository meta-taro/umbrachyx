# Results of 2026-12-01: the cells commits write enter the tree together

Not a release run. A table that keeps its history holds its cells in a
tree, and a write put its cell there at once: a walk down the tree for
the cell it replaces, another to put it in, and a copy of the leaf and
of every node above. The change lets the cells wait beside the tree,
read from there meanwhile, and has a thread kept for it put them in
many at a time (`docs/decisions.md`, "The cells commits write enter the
tree together"). Measured before and after, in turn.

## Machines

- A Linux container on a laptop: 2 processors (ARM), kernel 6.8, Rust
  1.99.1; Valkey 9.1.3's `valkey-benchmark` as the client, on the same
  two processors. Synthetic data only.
- `laptop-memory.txt`: Apple M4, macOS 26.6.2, Rust 1.98.0.
- `ci-runner-trial-commits.txt`: a shared runner of this repository's
  CI, four virtual CPUs (AMD EPYC 7763).

## Files

`before` is `0750e61`; `after` is the change.

| File | What |
|---|---|
| `ab.csv` | `bench/ab.sh before after 3`: a server of each in turn on a fresh log, three rounds (`old` is before). The rows of tables without history are in it too; the change does not touch them |
| `under-load.txt` | `under-load.sh`: while 50 clients send four million `SET`s 64 at a time, the rate, the wait at the median, of one in a hundred and the longest; and how long five `UMBRA.HISTORY` and five `SCAN 0 COUNT 10` took meanwhile, each with a new connection |
| `gets-after-writes.txt` | `gets-after-writes.sh`: `GET`s sent 16 at a time from 50 clients, twice, after the writes `ab.sh` makes first, and twice more after the server is restarted on the same log. `after-no-thread` is the change built so that whoever writes puts every cell in itself |
| `commits-without-the-thread.txt` | `commit_cost 1000000 1048576 sealed <group> [0]`: a commit in the process with no disk and no thread, cells put in after every record, as the library and the command line do. Both sides filled a commit a key |
| `laptop-memory.txt` | `--example memory_cost`: bytes held per key written once and per commit that overwrites one |
| `ci-runner-trial-commits.txt` | A first trial, before the change was built: cells kept in a map and put into the tree once `enter_together` of them waited, on the writing thread, with no reader looking beside the tree. `0` is the code before |

`ab.csv`, `gets-after-writes.txt` and `commits-without-the-thread.txt`
were taken one edit before the last: the listing of keys (`SCAN`) was
then changed to read the waiting cells in step with the tree instead of
copying the tree. `under-load.txt` is of the build with that edit.

## What it says

| | before | after |
|---|---|---|
| `SET`s sent 64 at a time from 50 clients, a second | 189,197–191,205 | 402,577–407,000 |
| the wait of one such write in a hundred | 24.5–25.3 ms | 15.1–15.8 ms |
| the longest wait under four million of them | 114.9–127.7 ms | 115.8–141.6 ms |
| durable `SET`s from 256 clients, a second | 113,186–113,636 | 127,389–134,680 |
| from 64 clients | 100,654–103,040 | 105,374–107,239 |
| from one client | 11,675–12,077 | 11,903–12,297 |
| `GET`s sent 16 at a time from 50 clients | 1,139,601–1,177,163 | 1,073,537–1,119,821 |
| `GET`s from 50 clients | 310,078–338,409 | 332,226–337,838 |
| resident memory after 3.5 million `SET`s, KiB | 2,238,192–2,239,100 | 2,407,876–2,416,292 |
| a commit in the process, one to a sync, no thread | 4,340–4,392 ns | 3,804–4,057 ns |
| the same, 64 to a sync | 4,057–4,128 ns | 3,579–3,684 ns |
| bytes a commit that overwrites a key leaves held | 723 | 755 |
| bytes a key written once takes | 314 | 346 |
| `UMBRA.HISTORY` while those writes pour in | 1.9–17.4 ms | 2.9–16.2 ms |
| `SCAN 0 COUNT 10` meanwhile | 0.6–3.1 ms | 4.1–16.6 ms |

- **Where it gains** is where the writing thread was the limit: writes
  sent many at a time. Half of that thread's work is now another
  thread's, and done for many cells at once. The clients here ran on
  the same two processors as the server.
- **Where it loses:**
  - 32 bytes a cell written, 7 to 8% of resident memory here.
  - `GET`s sent 16 at a time after many small writes: 2 to 9% fewer.
    `gets-after-writes.txt` narrows it: the same server restarted on
    its log reads as fast as the one before the change
    (1,139,601–1,177,163 against 1,119,194–1,153,403), and the build
    without the thread reads as before too (1,128,668–1,150,086
    against 1,139,601–1,157,407), where the change reads
    1,080,497–1,112,966. No cell was left beside the tree (checked
    with a build that printed how many waited). So it follows from two
    threads having made the leaves; why that costs a read was not
    found. Limiting the allocator to one arena did not remove it
    (tried, output not kept).
  - A listing of keys while writes pour in sorts the cells that wait,
    thousands of them, for every call.
- **Not shown here:** a machine with processors to spare, and x86
  beyond the first trial. In that trial, on the runner, a commit went
  from 6.5–6.9 µs to 5.0–5.1 with 32,768 cells entering together and
  4.4–4.6 with 131,072, all on one thread.
- Counted with a build that logged it, during five million writes sent
  64 at a time: the bound on waiting cells (1,048,576) was never
  reached; the thread came back 796 times and found 6,377 cells waiting
  at the median, 14,234 at most (output not kept).
