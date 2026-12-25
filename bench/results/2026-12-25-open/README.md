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
less, and a change was kept only if it took fewer of both in every round.

## The log

Written once as `bench/restart.sh` writes its history log: a server of
the commit this branch started from (`9f4b7d7`), on a branch made from
`main`, took `valkey-benchmark -n 5000000 -r 1000000 -c 50 -P 64 SET
key:__rand_int__ <32 bytes>`. 660,043,913 bytes once the zeros the server
left were cut. Every run below opened that same file with
`umbrachyx tables`, as `bench/restart.sh` does, timed from start to exit.

## Where opening went

A Time Profiler recording (`xcrun xctrace`) of `9f4b7d7` opening the log,
1 ms samples, 12.8 s of them, all on the main thread
(`profile-before.txt`; functions inlined into others count there):

| Part | Share |
|---|---|
| Putting waiting cells into the tree (`Head::settle`), 76 times; of it the inserts themselves 20%, and freeing the trees replaced | 32% |
| Applying commits (`apply_commit`), without putting cells in | 32% |
| — of it, naming each commit (`commit_id`, BLAKE3) | 18% |
| — of it, cells waiting beside the tree (`Head::wait`, a map put) | 6% |
| — of it, the table of commits by name (`HashMap::insert`) | 3% |
| Dropping the store before the command exits: every commit and tree node freed one at a time | 17% |
| Decoding records | 4% |
| Reading the file and checking each frame's checksum | under 1% |

Freeing memory (`sdallocx`, jemalloc) was 23% across all of these. A
commit's name is not in the log: it is worked out on opening from the
commit's fields and its parent's name, as it was when written, and
nothing is compared against it; a merge or a decision that names a
commit finds it by that name. So naming cannot be skipped on opening
without writing names into the log, which would change its format.

With up to 1,048,576 cells waiting (`profile-cells-wait.txt`, the machine
busier: 17.0 s of samples), putting cells in fell out of the profile;
naming commits was 22%, finding a key among the waiting cells
(`Head::before`, a lookup in a map of up to a million keys) 17%, dropping
the store 14%, decoding 6%.

## What was tried

Each against the one before it, rounds taken in turn, the order swapped
every round.

| Change | Instructions (billions) | Cycles (billions) | Peak footprint | Kept |
|---|---|---|---|---|
| Up to 1,048,576 cells wait while a log is replayed, not 65,536 (`cells-wait.csv`) | 97.6–98.1 → 75.5–75.6 | 36.3–44.4 → 33.6–39.7, fewer in all 4 rounds | 3,708 → 3,546 MB | yes |
| The command line does not drop the store before it exits (`not-freeing-at-exit.csv`, `.patch`) | 75.0–75.9 → 68.3–70.0 | more in round 3 of 4 (33.7 → 36.4) | same | no |
| Fewer allocations for each commit: a cell built in place, one key without a map, the cells boxed without a copy (`fewer-allocations.csv`, `.patch`) | 75.6–75.8 → 77.5–77.9 | more in 3 rounds of 4 | same | no |

The second did take fewer instructions in every round, as the work it
removes is plain in the profile, but on this machine its cycles did not
show it every time. The third took more instructions: a cell gathered a
byte at a time costs more than the allocation it saves.

The time on the clock for the kept change was 10.8–20.1 s against
12.7–20.1 s, and longer in round 1 of 4, which was the busiest.

## Linux CI, run 51655247087

GitHub's public CI, `ubuntu-latest` with four virtual CPUs, AMD EPYC
9V45 (`ci-run-51655247087/machine.txt`). Old is `develop` at `9f4b7d7`,
new is `a31239b` (built from `1478bac`, which only adds the CI job;
`commits.txt`). `trial-open.sh` in this folder writes the log of five
million `SET`s once and opens it with old and new in turn, five rounds,
timed by GNU time. Output in `ci-run-51655247087/open.csv`, unedited.

| | Old | New |
|---|---|---|
| Opening, s (median, range) | 16.08 (15.96–16.54) | 12.74 (12.70–13.23) |
| Peak memory | 3.81 GB | 3.66 GB |

New was faster in every round, by 21% at the median. The release
machines have not measured this.
