# GETs after many small writes, measured again

The change that has cells wait beside the tree and enter it together
(`2026-12-01-cells-enter-the-tree-together/`) was found to cost 2 to 8%
of `GET`s sent 16 at a time after many small writes, in a Linux
container with 2 processors. This measures the same row again, in a
container made afresh, six rounds instead of three.

## What ran

- Machine: an Apple M4 laptop; a Linux container under colima, 2
  processors, 4 GiB (Debian 12, kernel 6.8.0-117-generic, aarch64).
- Rust 1.99.1, Valkey 9.1.3 (`valkey-benchmark`).
- `before`: commit `0750e61`, the parent of the change. `after`: commit
  `6fca693` (develop with the change merged).
- The script is `gets-after-writes.sh` from the folder of the change,
  unchanged: three and a half million `SET`s and a few hundred
  thousand more from 8, 64, 256 and 1 clients, then two runs of
  `GET`s from 50 clients sending 16 at a time; then the server is
  restarted on the same log and the two runs are made again.
- `round-1.txt`: three rounds, `before` first in each. `round-2.txt`:
  three more, `after` first. Each line gives the two runs, `GET`s a
  second.

Hardware counters (cycles, cache and TLB misses) are not available in
this virtual machine, so only rates were taken.

## What it gave

| `GET`s a second, 12 runs each | after the writes | after a restart |
|---|---|---|
| before | 1,181,335–1,222,494 (mean 1,201,561) | 1,152,074–1,261,034 (mean 1,220,992) |
| after | 1,135,718–1,226,994 (mean 1,185,484) | 973,236–1,245,330 (mean 1,176,468) |

- **After the writes the change reads 1.3% fewer on average, and the
  ranges overlap.** In the second three rounds the six runs of
  `after` (1,182,033–1,193,317) lay together at the bottom of the six
  of `before` (1,186,943–1,222,494), two of which were lower than the
  fastest of `after`: a difference of about 1% may be there; the 2 to
  8% of the first measurement is not.
- **After a restart `after` was slower twice**, 1,011,122 and 973,236,
  each the first run after a restart; the second run of the same
  server read 1,157,407 and 1,104,362, and the other four restarts of
  `after` read as fast as `before`. It did not come back when looked
  for: `restarts.sh` fills a server with the first two runs of
  `SET`s, then restarts it five times on the same log and reads three
  times after each. The first run after a restart read
  1,205,546–1,262,626 for `after` and 1,226,994–1,252,348 for `before`
  (`restarts.txt`; `bc` was missing in the container, so the time to
  open is left empty).
