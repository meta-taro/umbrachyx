# Results of 2026-12-15: serving threads sleep while the disk works

Not a release run. Under clients that each wait for their reply, from
64 clients up, Valkey 9.1.3 with `appendfsync always` served more `SET`s
a second than the server. These runs count what each does for a `SET`,
try four ways to close the gap, and keep one: a serving thread with 32
or more connections waiting for their `SET`s to be written sleeps at
once instead of looking for more work (`docs/decisions.md`, under the
serving threads).

## Machines

Runners of the public GitHub CI (`ubuntu-latest`), 4 virtual processors
that are 2 cores, x86, shared with others; the log on the runner's disk,
Valkey 9.1.3 built from its tag, `valkey-benchmark` as the client on the
same machine. Each run got whichever processor the runner had
(`machine.txt` in each folder). Synthetic keys and values only. The
release machines were not measured.

## Files

`base` is the server at the commit the trial branches start from. The
variants are trial switches read from the environment
(`variants.patch`), never merged.

| File | What |
|---|---|
| `trial.yml` | The workflow that ran them: builds the server and Valkey, lets `perf` read the system call counts |
| `syncs.sh` | 200,000 `SET`s from 8, 16, 32, 64 and 128 clients, twice, on each server, with the system calls each made over them (`perf stat`) |
| `variants.sh` | The same for each variant of the server and Valkey, a round at a time; the list of variants and of clients differed between the runs, as below |
| `variants.patch` | The trial switches |
| `ci-syncs/` | `syncs.sh`, AMD EPYC 7763 |
| `ci-gather/` | `base`, `sleep` (never look, sleep at once), `yield` (give the processor up between looks), `gather100` and `gather300` (the writing thread waits 100 or 300 µs before it writes), from 8, 64 and 128 clients; Intel Xeon 6975P-C |
| `ci-below/` | `base`, `sleep`, and `below1`, `below8`, `below32` (sleep at once while that many of a thread's connections wait for their `SET`s to be written), from 8, 16, 64 and 128 clients; Intel Xeon 6975P-C |
| `ci-threshold-1/`, `ci-threshold-2/` | `base`, `below16`, `below32`, `below64`, and `all16` (sleep at once while all of a thread's connections wait, 16 at least), from 8 to 256 clients; AMD EPYC 9V74, the same commit run twice |

In each folder, `rates.csv` has the `SET`s a second of each row
(`valkey-benchmark --csv` output in `ci-syncs/`), and
`<variant>-c<clients>-r<round>.txt` the counts.

## What it says

**What a `SET` costs** (`ci-syncs/`, both rounds):

| clients | `SET`s a second, server / Valkey | `SET`s a sync | looks for work a `SET` | processor time a `SET` |
|---|---|---|---|---|
| 8 | 20,464, 19,827 / 13,285, 13,644 | 5.1, 4.0 / 4.3, 4.3 | 61 / 0.23 | 84 µs / 28–36 µs |
| 32 | 38,476, 38,240 / 36,192, 38,842 | 25, 24 / 20, 20 | 39–40 / 0.05 | 50 µs / 15–20 µs |
| 64 | 42,292, 45,055 / 49,541, 47,415 | 31, 20 / 41, 43 | 34 / 0.02 | 44–45 µs / 14–23 µs |
| 128 | 49,900, 49,590 / 59,259, 64,020 | 16, 16 / 79, 83 | 27–29 / 0.01 | 42 µs / 12–13 µs |

From 64 clients, Valkey puts more `SET`s behind each sync, but the
server's syncs are not what holds it: it syncs every 0.3 ms or so where
Valkey takes about 1.3 ms. It spends three times the processor time on
a `SET`, much of it in serving threads asking for work that has not
come, on four processors one of which runs the client.

**The variants** (`ci-gather/`, then `ci-below/` after the semicolon;
`SET`s a second, round 1 / round 2):

| | 8 clients | 64 | 128 |
|---|---|---|---|
| base | 66,577 / 69,881; 69,905 / 70,921 | 112,549 / 100,908; 101,988 / 97,418 | 114,220 / 111,296; 112,485 / 106,666 |
| sleep | 49,043 / 49,007; 49,297 / 49,701 | 99,651 / 99,108; 97,228 / 95,969 | 119,760 / 119,760; 119,976 / 115,473 |
| yield | 69,783 / 70,126 | 107,584 / 114,547 | 109,649 / 118,623 |
| gather100 | 34,281 / 34,182 | 99,157 / 101,781 | 112,612 / 115,807 |
| gather300 | 18,411 / 18,540 | 100,553 / 101,010 | 110,314 / 108,636 |
| below1 | 50,505 / 49,529 | 90,661 / 92,038 | 121,580 / 118,976 |
| below8 | 68,941 / 68,799 | 91,407 / 93,109 | 118,483 / 117,785 |
| **below32** | **69,565 / 70,077** | **109,649 / 107,816** | **116,959 / 117,302** |
| Valkey | 33,892 / 33,272; 32,451 / 32,997 | 118,273 / 115,340; 111,919 / 118,694 | 142,146 / 138,026; 137,931 / 139,275 |

From 16 clients (`ci-below/`): base 77,489 / 80,289, below32 81,333 /
80,256.

- Gathering more `SET`s behind a sync does that (gather300 puts 43 to
  51 behind each) and does not raise the rate from 64 or 128; from 8 it
  halves it or worse.
- Sleeping at once costs a quarter or more from 8 clients and wins from
  128; sleeping only while many connections wait keeps the first and
  most of the second. From 32 waiting, 8 and 16 clients are where they
  were, 64 and 128 are 4 to 13% faster, and the server used 12 to 14%
  less processor time from 64 and 128.

**Where to sleep from** (`ci-threshold-1/`, `ci-threshold-2/`): the
rates on this runner differed one round from the next by as much as two
to one on the same row, Valkey's as much as the server's, and decide
nothing. The processor time the server used over the 200,000 agreed:

| seconds | 8 clients | 32 | 128 | 256 |
|---|---|---|---|---|
| base | 12.7–12.9 | 8.4–8.6 | 7.4–7.8 | 7.3–7.7 |
| below16 | 12.8 | 7.2–7.9 | 5.8–6.1 | 5.3–5.8 |
| below32 | 12.8–12.9 | 8.2–8.5 | 6.3–6.6 | 5.6–6.2 |
| below64 | 12.6–12.8 | 8.3–8.5 | 6.9–7.3 | 6.5–6.7 |
| all16 | 12.6–12.9 | 7.7–7.9 | 7.2–7.5 | 7.1–7.8 |

below16 saves a little more than below32 from 128, but below8, nearer
to it, lost a tenth from 64 on the quieter runner; 32 is taken. Valkey
still answers 128 clients about 15% faster on the runner whose rounds
agreed. What is left there is processor time a `SET`: the tree thread,
the writing thread and the replies.
