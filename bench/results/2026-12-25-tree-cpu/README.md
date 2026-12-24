# Less work for the thread that puts cells into the trees: none taken (2026-12-25)

Sent 64 at a time by 50 clients to a table with history, `SET`s leave
the thread that puts cells into the trees (`umbrachyx-tree`) as the
largest user of CPU in the server once the thread that writes does less
(#68). Three changes to what it does for each cell were measured one at
a time, old and new in turn. None was faster in every round, and none
was taken.

- Machine: a laptop, Apple M4 (10 cores), macOS 26.6.2, Rust 1.98.0,
  valkey-benchmark 9.1.3. It was far from quiet: the load average was
  between 3.5 and over 100 during the runs, with builds and a simulator
  running beside them. The CPU time of the measuring thread is given
  beside the wall time; the two hardly differ, so the spread between
  rounds comes from the memory the other programs share, not from
  waiting for a core.
- Old: `develop` at `9f4b7d7`. New: `develop` with one patch of this
  folder applied, nothing else.

## Where the time goes

`profile-p64-develop.txt` is Time Profiler on the server under the row
(`profile-p64.sh`, 5 s in the middle of 4,000,000 `SET`s), the
`umbrachyx-tree` thread opened up. In those 5 s the thread was busy 2.8
s. Putting the cells into the tree (`insert_into`) is 74% of it,
replacing a leaf's values for keys it holds (`with_values`) 22%, finding
each key in its leaf (`search`) 14%, letting the old tree go 9%.

The thread was handed 9,500 to 27,500 cells at a time, 18,700 at the
median (counted with a temporary print, not kept), with the tree at
about 630,000 keys. In the example below it grows from 630,000 to
950,000 keys, about 20,000 to 30,000 leaves, so nearly every cell
lands in a leaf of its own: each cell reads a leaf that has not been
touched since the last time, about 2.9 KB of values, and writes a new
one.

`examples/tree_cost.rs` (taken) does only that: a tree as the fill
leaves it, then groups of 18,000 keys drawn the same way put in one
after another, the old tree let go each time. Its profile
(`profile-tree-cost-develop.txt`) has the same shape as the server's
thread, with `with_values` at 44%.

## Results

`ab-tree-cost.sh <old> <new> <rounds>`: `tree_cost 1000000 18000 110`,
each build in turn, the order swapped every round. ns for each cell;
the CPU time where both are given, the wall time otherwise.

| Change | Patch | File | Old median | New median | Rounds new was faster |
|---|---|---|---|---|---|
| A leaf being cut again after a new key hashes only the new keys and its old last key to find where leaves end, not every key | `marked-ends.patch` | `tree-cost-marked-ends.csv` (wall) | 1,653 | 1,666 | 1 of 4 |
| New values of the same size as the old: the leaf's values copied in one go and the new ones written over them | `one-copy.patch` | `tree-cost-one-copy-1.csv` | 1,613 | 1,703 | 2 of 4 |
| The same, again | `one-copy.patch` | `tree-cost-one-copy-2.csv` | 1,861 | 1,845 | 4 of 8 |
| A leaf's values in runs of 8, each run its own counted buffer; a new value copies its run and shares the others | `shared-runs.patch` | `tree-cost-shared-runs.csv` | 1,610 | 1,680 | 1 of 6 |

What each says:

- **Marked ends.** Cutting a leaf again is 2–5% of the thread
  (`cut_gathered` in both profiles), and hashing the keys is a part of
  that. Nothing to see within the spread.
- **One copy.** `profile-tree-cost-one-copy.txt`: `with_values` stays at
  42%, now nearly all in `memmove`. Copying value by value was not the
  cost; reading 2.9 KB that no cache holds is, however it is copied.
  The earlier trial that copied runs of unchanged values together found
  it 2% slower.
- **Shared runs.** `profile-tree-cost-shared-runs.txt`: `with_values`
  goes from 44% to 30%, but letting the old tree go goes from 11% to
  21%. The tree a group replaces is let go after the whole group went
  in, when what each run's count sits on is no longer in a cache: four
  counts a leaf, each a miss, cost more than the 2.2 KB not copied.
  This is the same lesson as the counted pointer each value once had,
  at a quarter of the counts.

## What this points to

The thread's time for a cell is memory it has to fetch, not
instructions: a leaf's keys and their index, its values, and the nodes
above it, all cold because a group of 18,000 random keys touches most
of the tree. Doing fewer instructions on the same memory did not show,
and sharing memory between versions moves the misses to when the old
version goes. What would cut it is a cell touching less memory: smaller
leaves, or values kept outside the leaves. Both change the tree's shape
or layout, and the shape decides the hashes that name commits, so they
are a design decision, not a trial.

## Not kept here

The xctrace recordings and their exports (tens of MB) were not kept;
the `.txt` files are what `parse.py` (in this folder) printed from
them: `python3 -I parse.py <export>.xml 25 [thread]`. The rate in `profile-p64-develop-rate.csv` is under the profiler
and the load, and is not a result.
