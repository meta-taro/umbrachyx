# Applying a group while the next one is synced: tried, not taken (2026-12-22)

The thread that writes takes a group of writes, appends it to the log,
syncs, puts it in the tree, publishes the view and only then answers.
The trial let it put group N in the tree and answer it while group N+1
was being synced on another thread, falling back to the old order
whenever group N+1 needed N's result to be decided (a conditional
write, a write with `once`, a `plain-async` put, held early puts). The
code is on the branch `trial/apply-beside-sync` (commits `8911ee3`, then
`68ac7cd`, which also syncs on the writing thread when there is nothing
to apply beside it); old is `develop` at `f299294`.

- Machines: GitHub's public CI, `ubuntu-latest` with four virtual CPUs,
  AMD EPYC 9V45 (run 51015229863) and 9V74 (run 51017999649); each
  folder's `machine.txt` is from the runner.
- Command: `trial-overlap.sh <old> <new> 5` in this folder: a table with
  history, a fresh log and a million keys for each build in each round,
  old and new in turn. Output in each folder's `ab.csv`, unedited.

## Run 51015229863 (`8911ee3`), five rounds

| Row | Change of the median | p50 old → new |
|---|---|---|
| `SET`, 8 clients | −10.2% | 0.183 → 0.199 ms |
| `SET`, 64 clients | −10.6% | 0.439 → 0.519 ms |
| `SET`, 256 clients | −4.1% | 1.431 → 1.567 ms |
| `SET`, 50 clients sending 64 at a time | +1.2% (every round) | 6.94 → 6.83 ms |
| `GET` from one client while 50 write | +13.4% | 0.023 → 0.023 ms |

## Run 51017999649 (`68ac7cd`)

The runner's disk spread widely (old alone 9,381 to 23,759 `SET`s a
second from 8 clients), so the rates say little; the p50 of every row
of clients that wait for their answer was worse (0.207 → 0.271,
0.551 → 0.735 and 1.887 → 2.103 ms).

## Why

A client that waits for its answer is as fast as one write's path, and
the sync bounds that path. The overlap does not shorten it: group N's
answer now also waits for group N+1 to be prepared and written and for
a hand-off between threads, and the clients split into smaller groups
taking turns, so more syncs carry fewer writes each. Sent 64 at a time
the writing thread is busy and there is work to overlap, but most of a
group's cost in the tree is already on the tree's own thread. The `GET`
row rose most likely because the writing thread did less at once; the
rate of the writes behind it was not recorded.

Every test and the ten-thousand-seed simulations passed on the trial
branch; crash safety did not change, since nothing was answered before
it was synced and applied.
