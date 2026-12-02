# Questions about a whole tree while writes pour in

One question was left untimed when cells came to wait beside the tree
(`2026-12-01-cells-enter-the-tree-together/`): one that needs a whole
tree, asked while writes pour in. Timing it found something older and
larger: naming a commit by its branch walked the branch's whole line,
with the writers held meanwhile.

## What ran

- Machine: an Apple M4 laptop; a Linux container under colima, 2
  processors, 4 GiB (Debian 12, kernel 6.8.0-117-generic, aarch64).
- Rust 1.99.1, Valkey 9.1.3 (`valkey-benchmark`, `valkey-cli`).
- `before`: commit `0750e61`, before cells waited beside the tree.
  `smaller`: develop at `9367cb0`, with them. `names`: the fix, on it.
- `whole-tree.sh`: a million `SET`s, then four million more sent 64 at
  a time from 50 clients. Meanwhile, five times: the first page of
  `UMBRA.CELLS bench`, and `UMBRA.DIFF <a commit 0.3 s before> bench`.
  Then the same five times with no writes; the commit is then the
  branch's last, so the diff is empty. Each answer is given as
  microseconds and the bytes it answered with.
- `before-and-develop.txt`: three rounds of `before` and `smaller`.
  `develop-and-the-fix.txt`: two rounds of `smaller` and `names`, with
  the lines cargo printed while building left out.

## What it gave

| | `before` | `smaller` (develop) | `names` (the fix) |
|---|---|---|---|
| first page of `UMBRA.CELLS`, writing, ms | 5.6–22.4 | 22.8–42.0 | 21.6–44.0 |
| the same at rest, ms | 9.4–14.4 | 7.4–15.0 | 10.6–14.7 |
| `UMBRA.DIFF` from 0.3 s back, writing, ms | 1,160–1,511 | 1,370–1,975 | 136–164 |
| the same at rest (an empty diff), ms | 4,221–4,944 | 3,903–4,169 | 23.0–26.0 |
| slowest write meanwhile, ms | 1,413–1,513 | 1,932–1,975 | 157–164 |
| `SET`s a second meanwhile | 151,063–154,083 | 215,645–216,849 | 367,107–374,462 |

- **Naming a commit by its branch walked the whole branch.** The diff
  names its end `bench`, and finding the branch's last commit listed
  every commit on its line, five million by the end, before taking the
  first. A question holds the writers, so every write waited for it:
  the slowest write is the diff's time. Now the walk goes only as far
  back as `bench~n` asks. Naming a commit by the start of its id still
  looks at every commit, now without spelling each id out: that is
  most of the 25 ms left at rest.
- **A page of cells asked for while writes pour in takes about twice as
  long since cells wait beside the tree**, 22.8–42.0 ms where it took
  5.6–22.4: the cells waiting are put into a copy of the tree for it.
  At rest the times are the same.
