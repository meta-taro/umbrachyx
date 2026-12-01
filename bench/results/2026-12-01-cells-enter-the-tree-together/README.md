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

`before` is `0750e61`; `after` is the change (`9290612`), unless a row
says otherwise.

| File | What |
|---|---|
| `ab.csv` | `bench/ab.sh before after 3`: a server of each in turn on a fresh log, three rounds (`old` is before). The rows of tables without history are in it too; the change does not touch them |
| `under-load.txt` | `under-load.sh`: while 50 clients send four million `SET`s 64 at a time, the rate, the wait at the median, of one in a hundred and the longest; and how long five `UMBRA.HISTORY` and five `SCAN 0 COUNT 10` took meanwhile, each with a new connection |
| `gets-after-writes.txt` | `gets-after-writes.sh`: `GET`s sent 16 at a time from 50 clients, twice, after the writes `ab.sh` makes first, and twice more after the server is restarted on the same log. `after-no-thread` is the change built so that whoever writes puts every cell in itself: in `store/committer/tree.rs`, `CELLS_THAT_MAY_WAIT` set to 0 and the condition in `next_cells` to one that never holds |
| `commits-without-the-thread.txt` | `commit_cost 1000000 1048576 sealed <group> [0]`: a commit in the process with no disk and no thread, cells put in after every record, as the library and the command line do. Both sides filled a commit a key |
| `open.txt` | `open.sh before before after`: a log of three million `SET`s written by the code before, then opened three times by each: seconds for a command that opens it and prints the tables, and the most memory it held |
| `laptop-memory.txt` | `--example memory_cost`: bytes held per key written once and per commit that overwrites one |
| `ci-runner-ab.csv` | `bench/ab.sh before after 4` on the runner (AMD EPYC 7763), of the change as it is (`9290612`): four rounds |
| `ci-runner-trial-commits.txt` | A first trial, before the change was built: cells kept in a map and put into the tree once `enter_together` of them waited, on the writing thread, with no reader looking beside the tree. `0` is the code before. AMD EPYC 7763; commit `640e8d7` on a trial branch |
| `ci-runner-ab-writer-puts-in-up-to-64.csv` | `bench/ab.sh before after 4` on the runner (AMD EPYC 7763), of the change as first built (`f22aa1b`): with nothing queued, whoever wrote put in up to 64 cells itself. Writes from 64 clients lost a tenth there |
| `ci-runner-thresholds.csv` | `ci-runner-thresholds.sh` on the runner (AMD EPYC 9V45): the code before, that first build (`new`), and the same with the writer putting in up to 1,024 cells, none, or all of them, three rounds. The last column is the longest wait. A side's name has a comma in it and is not quoted. The build is `f22aa1b` with `ci-runner-thresholds.patch`, which lets the environment set the two thresholds and has the thread take even a few cells once it is awake |

## What it says

| | before | after |
|---|---|---|
| `SET`s sent 64 at a time from 50 clients, a second | 187,564–189,573 | 402,010–409,165 |
| the wait of one such write in a hundred | 24.8–25.4 ms | 15.5–15.7 ms |
| the longest wait under four million of them | 118.4–138.6 ms | 112.8–152.6 ms |
| durable `SET`s from 256 clients, a second | 111,919–114,811 | 134,228–138,408 |
| from 64 clients | 97,371–101,163 | 109,830–115,607 |
| from one client | 11,844–12,470 | 11,905–12,358 |
| `GET`s sent 16 at a time from 50 clients | 1,128,668–1,138,952 | 1,044,386–1,104,362 |
| `GET`s from 50 clients | 332,779–338,409 | 332,226–335,570 |
| resident memory after 3.5 million `SET`s, KiB | 2,229,532–2,230,252 | 2,380,752–2,383,608 |
| a commit in the process, one to a sync, no thread | 4,362–4,399 ns | 3,836–3,853 ns |
| the same, 64 to a sync | 4,044–4,077 ns | 3,565–3,580 ns |
| bytes a commit that overwrites a key leaves held | 723 | 755 |
| bytes a key written once takes | 314 | 346 |
| opening a log of three million `SET`s | 13.95–13.97 s | 7.72–7.93 s |
| the most memory held while opening it, KiB | 2,342,584–2,352,064 | 2,516,132–2,516,404 |
| `UMBRA.HISTORY` while those writes pour in | 1.5–17.1 ms | 2.1–26.7 ms |
| `SCAN 0 COUNT 10` meanwhile | 0.7–3.7 ms | 1.1–10.2 ms |

On the CI runner, `ci-runner-thresholds.csv`, the code before against
the rule the change ended with (`new, none here`: every waiting cell is
handed to the thread once nothing is queued):

| | before | after |
|---|---|---|
| durable `SET`s from 8 clients, a second | 22,873–23,063 | 31,990–33,069 |
| from 64 clients | 47,037–48,508 | 59,666–62,054 |
| from 256 clients | 61,031–72,727 | 71,839–78,740 |
| `SET`s sent 64 at a time from 50 clients | 104,493–113,475 | 218,150–247,249 |
| `GET`s sent 16 at a time from 50 clients | 1,083,424–1,318,392 | 1,025,641–1,244,555 |

And `ci-runner-ab.csv`, another runner (AMD EPYC 7763), four rounds of
the change as it is:

| | before | after |
|---|---|---|
| `SET`s sent 64 at a time from 50 clients, a second | 103,530–110,516 | 222,272–233,046 |
| durable `SET`s from 256 clients | 47,950–52,826 | 54,186–56,196 |
| from 64 clients | 39,635–41,305 | 43,403–45,966 |
| from one client | 4,973–5,139 | 5,004–5,031 |
| `GET`s sent 16 at a time from 50 clients | 829,876–838,574 | 814,001–830,565 |
| `GET`s from 50 clients | 72,490–74,794 | 70,998–80,678 |
| resident memory after 3.5 million `SET`s, KiB | 2,239,600–2,245,836 | 2,374,608–2,376,700 |

With the writer putting in up to 64 cells itself (`new`), the 8-client
row was 22,512–23,529 and the 64-client row 41,589–47,136: its answer
waited for the tree, and so did the next write. Handed over, a cell
goes into the tree while the next write is on its way to the disk.

- **Where it gains** is where the writing thread was the limit: writes
  sent many at a time. Half of that thread's work is now another
  thread's, and done for many cells at once. The clients here ran on
  the same two processors as the server.
- **Where it loses:**
  - 32 bytes a cell written, 7% of resident memory here.
  - `GET`s sent 16 at a time after many small writes: 2 to 8% fewer.
    `gets-after-writes.txt` narrows it: the same server restarted on
    its log reads as fast as the one before the change
    (1,126,761–1,176,471 against 1,121,705–1,170,275), and the build
    without the thread reads nearly as before (1,108,033–1,165,501
    against 1,130,582–1,168,224), where the change reads
    1,043,841–1,098,901. No cell was left beside the tree (checked
    with a build that printed how many waited). So it follows from two
    threads having made the leaves; why that costs a read was not
    found. Limiting the allocator to one arena did not remove it
    (tried, output not kept).
  - A listing of keys while writes pour in sorts the cells that wait,
    thousands of them, for every call.
  - Not timed: a question that needs a whole tree while writes pour
    in (`UMBRA.CELLS`, a diff across branches). It has the waiting
    cells put into a copy of the tree for each call.
- **Not shown here:** a machine with processors to spare and a disk
  of its own. In the first trial on the runner a commit went from
  6.5–6.9 µs to 5.0–5.1 with 32,768 cells entering together and
  4.4–4.6 with 131,072, all on one thread.
- Counted with a build that logged it (the first build), during five
  million writes sent 64 at a time: the bound on waiting cells (1,048,576) was never
  reached; the thread came back 796 times and found 6,377 cells waiting
  at the median, 14,234 at most (output not kept).
