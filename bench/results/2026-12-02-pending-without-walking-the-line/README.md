# Listing the changes waiting, on a branch of millions of commits

`UMBRA.PENDING` took seconds on a branch of millions of commits, and a
question holds the writers, so every write waited for it (issue #60).
Three things in it grew with the branch's line, and none needed to.

## What ran

- Machine: an Apple M4 laptop; a Linux container under colima, 2
  processors, 4 GiB (Debian 12, kernel 6.8.0-117-generic, aarch64).
- Rust 1.99.1, Valkey 9.1.3 (`valkey-benchmark`, `valkey-cli`).
- `names`: develop at `aeded7c`. `kept`: the fix, on it.
- `pending-stages.sh`: a branch `bench` served, written to with `SET`s
  of 1,000,000 keys sent 64 at a time from 50 clients, each one commit;
  `UMBRA.PENDING` twice and `UMBRA.BRANCHES` once after 100,000,
  1,000,000 and 5,000,000 commits. Each answer is given as microseconds
  and the bytes it answered with.
- `pending-writing.sh`: a branch of 1,000,000 commits, then
  `UMBRA.PENDING` three times while 50 clients send 2,000,000 more
  `SET`s 64 at a time; the `SET`s' rate and latencies
  (`valkey-benchmark --csv`: requests a second, p50, p99, max ms).
- `develop-and-the-fix.txt`: three rounds of each script, `names` and
  `kept` taking turns. `develop-first-run.txt`: the run that found this,
  with the same build of `names` and `pending.sh`, which went on to
  ask while writing past five million commits, where the server
  outgrew the container's memory.

## What it gave

| | `names` (develop) | `kept` (the fix) |
|---|---|---|
| `UMBRA.PENDING`, 100,000 commits, ms | 82–96 | 47–52 |
| the same, 1,000,000 commits, ms | 843–913 | 346–419 |
| the same, 5,000,000 commits, ms | 3,204–3,496 | 616–684 |
| `UMBRA.PENDING` while writing, ms | 1,133–1,678 | 542–717 |
| slowest write meanwhile, ms | 1,204–1,389 | 374–483 |
| `SET`s a second meanwhile | 220,483–233,727 | 297,974–312,013 |
| p50 of those `SET`s, ms | 7.55–7.74 | 7.66–7.96 |

- **Checking a change for conflicts walked the branch's whole line**,
  to find where each key of a latest-value table started, even with no
  such table. It is looked for now only when such a key differs.
- **The changes were found twice**, once to count keys per table and
  once to check for conflicts. They are found once.
- **Who wrote the change, and when its first commit was made, were
  found by walking the line.** Each branch now keeps them as commits
  are written, and where it last shared a commit with `main`. A branch
  that merged another branch's line in, or that shares commits with a
  branch `main` took in, is walked as before.
- **What is left grows with the keys the change touched, not its
  commits.** `valkey-benchmark`'s keys hold no `/`, so each key counts
  as a table of its own, and the answer names about a million of them
  (19 MB). How much a list of changes should carry for a change that
  large is left open in issue #60.
- In the first round of `names` while writing, the three answers are
  the same size: they were answered before the second `SET`s had
  written anything new. The times of that round are still in the range.
