# Results of 2026-12-04 on AWS: one client's writes with history, build by build

Not a release run. On 2026-12-03 `bench/ab.sh` found one client's
durable `SET`s 5% slower at `c0c9de7` than at `0750e61`, in every round
(`bench/results/2026-12-03-aws-ab/`). This run asks which change since
`0750e61` did it, on the same machine type, with the builds in between
measured in turn.

A first try on a shared CI runner (AMD EPYC 9V74, six rounds) could not
tell: the same build ranged from 2,796 to 5,363 writes a second there.

## Machine

EC2 `m6id.xlarge` in Tokyo, 4 virtual CPUs (Intel Xeon Platinum 8375C),
16 GiB, Ubuntu 24.04.5 with Linux 7.0, the logs on the local NVMe disk.
Rust 1.98.0, Valkey 9.1.3 and its `valkey-benchmark` as the client.
Client and server on the one machine. Synthetic data only.
`machine.txt` is from the machine; the three runs were on it in turn.

## The builds

| Commit | What it adds |
|---|---|
| `0750e61` | The last commit measured before (2026-11-26) |
| `6fca693` | The cells commits write enter the tree together, on a thread of their own |
| `9367cb0` | A commit fits the allocator's 256-byte class |
| `aeded7c` | A branch named as a commit is found without walking its line |
| `c0c9de7` | Listing the changes waiting no longer walks each branch |

## Files

| File | What |
|---|---|
| `one-client.sh` | Builds each commit, then six rounds, the builds in turn: a fresh log, a million keys written 64 at a time from 50 clients, then 100,000 `SET`s from one client |
| `one-client-ab.sh` | The same, with the writes `bench/ab.sh` makes before its one-client row added between the two (two million more 64 at a time, 200,000 from 64 clients, 200,000 from 256), so about 3.4 million writes come first |
| `one-client-ab2.sh` | `one-client-ab.sh` with other builds |
| `fresh.csv` | `one-client.sh` |
| `after-many-writers.csv` | `one-client-ab.sh` |
| `after-many-writers-2.csv` | `one-client-ab2.sh` |

The scripts wrote to `~/umbrachyx-results/<name>/one-client.csv`; the
files were renamed here and not otherwise changed. In each, `fill_rps`
is the million keys written first, and `one_client_set_rps`, `p50_ms`
and `p99_ms` the row from one client.

## What it says

One client's `SET`s a second, six rounds; the median, and the lowest and
highest:

| Build | `fresh.csv` | `after-many-writers.csv` | `after-many-writers-2.csv` |
|---|---|---|---|
| `0750e61` | 9,067 (8,970–9,223) | 9,804 (9,648–10,132) | 9,715 (9,481–9,763) |
| `6fca693` | 8,987 (8,376–9,223) | | 9,207 (8,688–9,434), −5% |
| `9367cb0` | 9,179 (8,622–9,329) | 9,184 (8,790–9,544), −6% | 8,784 (8,454–9,117), −10% |
| `aeded7c` | | 8,902 (8,713–9,466), −9% | |
| `c0c9de7` | 8,794 (8,460–9,063) | 9,146 (8,675–9,398), −7% | |

- Right after a million keys are written into a fresh log, the builds
  are within what the rounds differ by.
- After the 3.4 million writes `bench/ab.sh` makes first, every build
  from `6fca693` on is slower than `0750e61`, and every one of their
  rounds is below the lowest round of `0750e61`. `6fca693`, the cells
  entering the tree together, is where it starts (5%).
- `9367cb0` was below `6fca693` in five of the six rounds of
  `after-many-writers-2.csv`, but in `after-many-writers.csv` it was
  6% below `0750e61`, about where `6fca693` was. Whether the smaller
  commit adds to it is not settled by these rounds.
- The later two changes, naming and listing, add nothing these rounds
  can see.

So the slower write from one client is not the hand-over to the tree's
thread on every write as such: that happens in `fresh.csv` too, where
the builds are level. It needs many writers to have come first. What
they leave behind (the shape of the tree, or cells still waiting to
enter it) is the next thing to look at.
