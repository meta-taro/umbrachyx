# Results of 2026-12-25 on a laptop: what opening a log of five million writes takes

Not a release run. One laptop, to find where opening a large log goes and
to try changes against it.

## Machine

A laptop: Apple M4 (4 performance and 6 efficiency cores), 32 GiB,
macOS 26.6.2. Rust 1.98.0, valkey-benchmark 9.1.3. Synthetic data only,
32-byte values. **Other work kept the machine busy throughout** (load
averages between 4 and 21), so the time on the clock moved by a factor of
two between runs of the same binary. The instructions retired and the
cycles of the process, as `/usr/bin/time -l` reports them, moved far
less, and are given beside it.

## The log

Written once as `bench/restart.sh` writes its history log: a server of
the commit this branch started from, on a branch made from `main`, took
`valkey-benchmark -n 5000000 -r 1000000 -c 50 -P 64 SET key:__rand_int__
<32 bytes>`. 660,043,913 bytes once the zeros the server left were cut.
Every run below opened that same file with `umbrachyx tables`, as
`bench/restart.sh` does, and was timed from start to exit.

## Files

| File | What |
|---|---|
| `cells-wait.csv` | The binary of the commit this branch started from (`base`) and the one with up to 1,048,576 cells waiting while a log is replayed (`wait1M`), four rounds taken in turn, the order swapped every round |
