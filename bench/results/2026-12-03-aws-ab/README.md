# Results of 2026-12-03 on AWS: the changes since `0750e61`, before and after

Not a release run. `bench/ab.sh old new 3` on the machine the releases
are measured on, to ask whether the changes made since the last commit
measured there (`0750e61`) are faster there too: writes with history
entering the tree together, commits in fewer bytes, branches named
without walking their line, and the list of changes waiting no longer
walking each branch. `new` is `c0c9de7`.

## Machine

EC2 `m6id.xlarge` in Tokyo, 4 virtual CPUs (Intel Xeon Platinum 8375C),
16 GiB, Ubuntu 24.04.5 with Linux 7.0, the logs on the local NVMe disk.
Rust 1.98.0, Valkey 9.1.3 and its `valkey-benchmark` as the client.
Synthetic data only. `machine.txt` is from the machine; `ab.err` was
empty.

## What it says

Three rounds each, old and new in turn; the ranges are the lowest and
highest of them.

| Row | `0750e61` | `c0c9de7` | |
|---|---|---|---|
| `SET`, 50 clients, 64 at a time | 93,062–94,616 | 194,420–195,160 | 2.1× |
| `SET`, 64 clients | 54,171–55,804 | 67,317–68,074 | +22% |
| `SET`, 256 clients | 66,007–67,454 | 80,192–81,235 | +21% |
| `SET`, 1 client | 10,368–10,500 | 9,828–9,901 | **5% lower, every round** |
| `GET`, 50 clients, 16 at a time | 1,034,661–1,083,424 | 1,000,500–1,033,058 | 2–4% lower, overlapping |
| Resident after 3.5 million `SET`s | 2,242,300–2,248,216 KiB | 2,176,148–2,180,844 KiB | 3% less |

The rows for `plain` and `plain-async` tables, and `GET` from one and
from 50 clients, moved within what the rounds differ by.

The `SET` from one client is lower in every round. Measured build by
build the next day (`bench/results/2026-12-04-aws-one-client/`), it
starts with the cells entering the tree together (`6fca693`), and only
after many writers have written first: on a fresh log the builds are
level, so it is not the hand-over to the tree's thread as such.
