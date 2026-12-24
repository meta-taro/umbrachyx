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

## Linux CI, run 51524264717

GitHub's public CI, `ubuntu-latest` with four virtual CPUs, Intel Xeon
6975P-C (`ci-run-51524264717/machine.txt` is from the runner). Old is
`develop` at `b59fe2e`, new is `6822ee5` (built from a trial commit on
top of it that only adds the CI job: `06f87ec` in `commits.txt`). The
command is `trial-overlap.sh <old> <new> 5` in this folder: a table
with history, a fresh log and a million keys for each build in each
round, old and new in turn, five rounds. Output in
`ci-run-51524264717/ab.csv`, unedited.

| Row | Old → new (medians) | Change | Rounds new was better |
|---|---|---|---|
| `SET`, 50 clients sending 64 at a time | 429,369 → 468,713 a second; p50 6.99 → 6.22 ms | +9.2% | 5 of 5 |
| `GET` from one client while 50 write | 32,900 → 33,602 | +2.1% | 4 of 5 |
| `SET`, 8 clients | 73,421 → 70,572 | −3.9% | 2 of 5 |
| `SET`, 64 clients | 124,069 → 123,762 | −0.2% | 3 of 5 |
| `SET`, 256 clients | 147,710 → 144,718 | −2.0% | 1 of 5 |

The row the change is for gained in every round. The rows of clients
that wait for each answer lost up to 3.9%, in fewer than half the
rounds for 8 and 256 clients; a waiting client is as fast as one
write's path and its sync, which this does not shorten, while the
serving threads, two on this machine, now seal too. These runs were
made before the fixes of the review (a `SET` refused for a key erased
meanwhile is sent again, and the check also asks the ring), which add
an allocation on the serving thread for each `SET` sent sealed.

## Linux CI, run 51528606729, after the review

The same command on the same kind of runner, which this time had an
AMD EPYC 9V45 (`ci-run-51528606729/machine.txt`). Old is `develop` at
`b59fe2e`, new is `bee42a6`, the fixes of the review included (built
from `253e39e`, which only adds the CI job). Output in
`ci-run-51528606729/ab.csv`, unedited.

| Row | Old → new (medians) | Change | Rounds new was better |
|---|---|---|---|
| `SET`, 50 clients sending 64 at a time | 280,820 → 314,021 a second | +11.8% | 5 of 5 |
| `SET`, 8 clients | 31,918 → 33,322 | +4.4% | 4 of 5 |
| `SET`, 64 clients | 68,989 → 69,493 | +0.7% | 4 of 5 |
| `GET` from one client while 50 write | 18,808 → 18,884 | +0.4% | 2 of 5 |
| `SET`, 256 clients | 72,124 → 72,020 | −0.1% | 2 of 5 |

The row the change is for gained in every round again; the allocation
the fixes add for each `SET` sent sealed did not show. This runner's
disk was slower than the first one's (old alone 280,820 against
429,369 sent 64 at a time), so the two runs' rates are not compared
with each other, only old with new within each.

The release machines have not measured this.
