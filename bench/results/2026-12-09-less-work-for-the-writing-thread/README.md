# Results of 2026-12-09: less work for the thread that writes

Not a release run. With 50 clients sending writes 64 at a time to a
table that keeps its history, one thread applies every commit, and how
fast it does decides how many writes a second the server answers. The
change takes four things off that thread that it did for every write
(`docs/decisions.md`, "The thread that writes does less for each
write"). Measured before and after, in turn. Also here: a trial of
having cells enter the tree in larger batches, which was not taken.

## Machines

- A Linux container on a laptop: 2 processors (ARM), Debian 12, kernel
  6.8.0-117-generic, Rust 1.98.0; Valkey 9.1.3's `valkey-benchmark` as
  the client, on the same two processors. Synthetic data only. The
  laptop was running another build's tests at times, so each side was
  measured in turn.
- The laptop itself: Apple M4, macOS 26.6.2, Rust 1.98.0. A sync to its
  disk takes most of the writing thread's time there, so less work
  between syncs shows little.

- A shared GitHub Actions runner: 4 processors (AMD EPYC 9V74, x86),
  Ubuntu 24.04 (`ci-x86-machine.txt`). Both builds ran on the one
  runner in turns, three rounds, a fresh log each time: a million keys
  written, then `valkey-benchmark` `SET`s with 32-byte values. CI
  runners differ by about a third from one to the next, so only the
  two sides of this run are compared with each other.

The release machines were not measured.

## Files

`before` is `be961c6`. `after` is the change, the commit that adds this
folder.

| File | What |
|---|---|
| `container-ab.txt` | `ab.sh 3 before after` in the container: a server of each in turn on a fresh log, a million keys written, then two million `SET`s from 50 clients sending 64 at a time. Writes a second, and the processor time of the writing thread, the tree thread and the whole server over them, in clock ticks (100 a second) |
| `container-rest-trial.txt` | `SCAN=1 ab.sh 1 after-resting` with `UMBRACHYX_REST_MS` set to each value: the change with `rest-trial.patch`, one round each. The last three numbers are a `SCAN 0 COUNT 10` asked 200 times while writes pour in: the average, the 95th and the 99th percentile, in milliseconds |
| `container-threshold-trial.txt` | A first trial, on `be961c6`: the number of cells that must wait before they are handed over while writes are queued (`ENTER_TOGETHER`, 8,192) read from the environment as `T`, one round each with an earlier form of `ab.sh` (`set_p64` is writes a second, `all_ticks` the whole server; these `SCAN`s were asked during three million more writes). The last four lines are two more runs that also counted what entered the tree: how many times cells entered, how many cells in all, and the microseconds that took |
| `rest-trial.patch` | The trial: once the tree thread has brought a tree, it rests that many milliseconds before it takes the cells written meanwhile |
| `ci-x86-ab.csv` | On the CI runner, each side in turn: the row, writes a second, and the processor ticks of the writing thread (`resp_commits`) and the tree thread over it. `history-p64` is 50 clients sending 64 at a time to a table with history, `history-c64` and `history-c8` are 64 and 8 clients sending one at a time, `plain-p64` is the first row on a table without history |
| `laptop-ab.txt` | The same row on the laptop, three rounds in turn, writes a second only (macOS has no `/proc`) |
| `laptop-commit-cost.txt` | `commit_cost 1000000 2000000 sealed 3200 8192`, each side three times in turn: nanoseconds a commit of one key costs in the process, with no disk and no thread, cells entering the tree once more than 8,192 wait |
| `laptop-naming-a-commit.txt` | `cargo test --release -p umbrachyx --lib what_naming_a_commit_costs -- --ignored --nocapture`: nanoseconds to name a write of one key with its fields hashed one by one and gathered, three runs of two million |

## What it says

In the container, three rounds:

| | before | after |
|---|---|---|
| `SET`s a second, 50 clients sending 64 at a time | 400,240 / 418,848 / 423,819 | 470,146 / 471,032 / 479,846 |
| writing thread, ticks over two million writes | 353 / 355 / 349 | 297 / 299 / 294 |
| tree thread | 431 / 414 / 415 | 390 / 393 / 378 |
| whole server | 874 / 840 / 835 | 762 / 763 / 745 |

- **13 to 17% more writes a second, and the writing thread does 16%
  less for a write.** The rate follows that thread's time, as it did in
  every trial on the way.
- **On the laptop 2 to 3% more**: 203,874–211,730 before and
  207,297–218,962 after. Its syncs are slow and the writing thread
  waits for the disk more than half the time.
- **A commit in the process costs 10% less**: 2,668–2,707 ns before,
  2,395–2,404 after. This has no cells handed over to another thread,
  so it does not show the lookup among them that the change removes.
- **Naming a commit of one key**: 325–330 ns field by field, 285–287
  gathered.

On the x86 CI runner, three rounds:

| | before | after |
|---|---|---|
| history, 50 clients sending 64 at a time | 227,998 / 231,107 / 230,548 | 268,745 / 273,935 / 272,777 |
| writing thread, ticks | 777 / 757 / 764 | 641 / 607 / 641 |
| tree thread | 842 / 835 / 838 | 730 / 712 / 722 |
| history, 64 clients | 46,397 / 46,118 / 46,218 | 45,753 / 46,860 / 46,062 |
| history, 8 clients | 25,994 / 25,374 / 25,733 | 25,654 / 25,484 / 25,329 |
| plain, 50 clients sending 64 at a time | 629,921 / 642,261 / 650,830 | 774,893 / 756,430 / 770,416 |
| writing thread, ticks | 267 / 262 / 264 | 212 / 214 / 214 |

- **18% more writes a second with history**, and the writing thread
  does 17% less, as in the container.
- **The table without history gains as much** (18 to 23%): it names
  and places every commit too, and its writing thread does 20% less.
- The rows with one write per client in flight wait for the disk and
  do not move.

### Resting before the next cells (not taken)

The tree thread takes whatever cells wait as soon as it has brought a
tree: about 7,400 to 7,900 at a time under this load, each landing in a
leaf of its own nearly always, so each pays for a copy of a leaf. The
number of cells that must wait before they are handed over (8,192)
does not decide this: set anywhere from 8,192 to 524,288, the rate and
both threads' time stayed within what one run differs from the next,
and as many cells entered at a time, since the thread takes any cells
that wait once nothing is queued (`container-threshold-trial.txt`).

Having it rest first lets more cells share a leaf:

| rest | `SET`s a second | writing thread | tree thread | `SCAN` meanwhile, 99th percentile |
|---|---|---|---|---|
| none | 480,077 | 294 | 352 | 3.2 ms |
| 20 ms | 465,333 | 313 | 270 | 5.5 ms |
| 50 ms | 455,892 | 328 | 217 | 8.8 ms |
| 100 ms | 448,934 | 342 | 177 | 10.5 ms |
| 250 ms | 412,626 | 388 | 153 | 18.7 ms |
| 500 ms | 396,825 | 414 | 124 | 30.3 ms |
| 1 s | 365,230 | 453 | 113 | 171.1 ms |

- **The tree thread does up to two thirds less, and the writing thread
  pays for it.** Every write looks its key up among the cells that wait
  and puts its cell there; the more wait, the less of that map is in
  the processor's cache. The rate goes down with the writing thread's
  time, not up with what the tree thread saves.
- So the tree thread is not what the rate waits for on this machine,
  and making it faster, by larger batches or by more threads, would not
  raise the rate here. Where every processor is busy the time it saves
  may be worth something to the others; that was not measured.
