# Less work for the thread that writes (2026-12-24)

Sent 64 at a time by 50 clients to a table with history, `SET`s wait on
the one thread that writes: what it does for each caps the rate once the
disk is fast enough (#68). Three changes were measured one at a time,
old and new in turn on the same machine; two were taken.

- Machine: a laptop, Apple M4 (10 cores), macOS 26.6.2, Rust 1.98.0,
  valkey-benchmark 9.1.3. It was not quiet: other programs ran beside
  every run (`load.txt` has the load before and after the last runs), so
  only differences that held in every pair of rounds are read as real.
- Old: `develop` at `b59fe2e`. New: the commits named below.

## What was measured

| File | Command | What it says |
|---|---|---|
| `laptop-p64.csv` | `ab64.sh <old> <new> 6` (in this folder) | The row of `bench/umbrachyx.sh` with 50 clients sending 64 `SET`s at a time, a fresh log of a million keys for each build in each round, both changes taken. Besides the rate, the CPU time for each `SET` of the thread that writes, of the thread that puts cells into the trees and of the whole process, from `ps -M` |
| `laptop-writer-cost-sealing.txt` | `writer_cost 1000000 plain` and `sealed`, one build | `examples/writer_cost.rs`: four threads send commits of one key as serving threads do, one thread writes them, storage syncs for free. `writer_ns` is the time of the thread that writes for each commit. `plain` lets it seal every value, `sealed` has the senders seal |
| `laptop-writer-cost-naming.txt` | `writer_cost 1000000 sealed`, two builds | The same, before and after the change to naming a commit |
| `laptop-writer-cost-handback-not-taken.txt` | `writer_cost 1000000 sealed`, two builds | The same, without and with each commit written handed back to its sender to be freed (not taken) |

## Results

| Change | Measure | Old → new (medians) |
|---|---|---|
| Both taken | `SET`s a second, P64 row | 224,000 → 233,000 (+4%, every round) |
| Both taken | Thread that writes, ns per `SET`, P64 row | 1,372 → 1,225 (−11%, every round) |
| Both taken | Whole process, ns per `SET`, P64 row | 3,750 → 3,800 (the sealing moved, it did not go away) |
| Senders seal the values of commits | Thread that writes, ns per commit | 1,346 → 1,259 (−6.5%, every pair) |
| Naming a commit hashes its fields in place | Thread that writes, ns per commit | 1,303 → 1,273 (−2.3%, every pair) |
| Naming a commit, alone | `cargo test --release -p umbrachyx --lib what_naming_a_commit_costs -- --ignored --nocapture`, two runs each (output not kept) | about 294 → 259 ns (−12%) |
| Commits freed by their sender (not taken) | Thread that writes, ns per commit | 1,286 → 1,268 (−1.4%, not in every pair) |

Freeing each commit on the thread that sent it was also measured on the
server alone, before the senders sealed, six rounds in turn on the P64
row: 202,500 `SET`s a second old and 203,900 new on average, the
rounds spread from 183,500 to 215,300 (output not kept). Most likely,
what the thread that writes allocated, such as the sealed values, was
then freed on other threads, so it found less of its own to reuse. The
gain, if any, was within the noise, and the change was not kept.

The senders seal a value only once the store has sealed for its
subject, since only the store makes keys. The thread that writes checks
each such value against the key its subject has now and refuses the
commit, with nothing written, if the key was erased in between. The
check cost about 1.5% of the time of the thread that writes (1,285 →
1,303 ns in an earlier run of the same kind, whose output was not
kept); it is in every number of the "both taken" rows.

The cells of a commit could not be made by the senders: each begins
with the commit's name, which is a hash over the commit before it on
the branch, known only to the thread that writes.

The release machines have not measured this.
