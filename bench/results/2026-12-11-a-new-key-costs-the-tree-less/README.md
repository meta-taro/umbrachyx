# Results of 2026-12-11: a new key costs the tree less

Not a release run. Under clients that each wait for their reply, the
thread that puts written cells into the tree spends more processor time
than any other thread of the server, and a write that makes a new key
cost it about twice what an overwrite does. The change stops cutting
the nodes above a new key again when they end where they did, and gives
the leaf rebuilt around the key its room at once (`docs/decisions.md`,
"A new key costs the tree less"). Measured before and after, in turn.

## Machines

- A Linux container on a laptop: 2 processors (ARM), Debian 12, kernel
  6.8.0-117-generic, Rust 1.99.1; Valkey 9.1.3's `valkey-benchmark` as
  the client, on the same two processors. Synthetic data only. The
  laptop was building other things for much of the day, which moves
  both the rates and the processor time counted inside the container,
  so each side was measured in turn and every round is kept.
- The laptop itself: Apple M4, macOS 26.6.2, Rust 1.98.0, for counts of
  instructions only.
- A shared GitHub Actions runner, measured on 2026-12-14: 4 processors
  (Intel Xeon 6975P-C, x86, two cores with two threads each), Ubuntu
  24.04 (`ci-x86-machine.txt`). The three builds ran on the one runner
  in turns, three rounds with the log on the runner's disk and three
  with it in memory, then Valkey 9.1.3 with `appendfsync always` on the
  same disk. CI runners differ by about a third from one to the next,
  so only the rows of this run are compared with each other.

The release machines were not measured.

## Files

`before` is `51c064c`. `after` is the change, the commit that adds this
folder.

| File | What |
|---|---|
| `container-profile.txt` | `perf record -F 2000 -g` of the server at `51c064c` in the container over 300,000 `SET`s from 64 clients that wait for each reply, after a million keys were written: samples by thread, and what the tree thread and the serving thread spend them in |
| `ab.sh` | The rows measured in the container, and each thread's processor time over them |
| `container-disk.txt` | `ab.sh 3 before after` with the log on the container's disk |
| `container-memory.txt` | The same with the log in memory (`TMPDIR` on a tmpfs), where a sync costs nothing and the processor is all there is to wait for |
| `container-earlier-*.txt` | Runs made earlier in the day with a form of the change that gave a rebuilt leaf room for any number of entries; the change gives it for up to 1,024, more than any leaf these rows make. `disk` and `memory-3` are three rounds each, `memory-1` and `memory-2` four, the second with `after` first in each round. The laptop was busier during those two: whole rounds are slow on every row, `GET`s included, which the change does not touch |
| `rest-trial.patch` | A trial, not taken: the tree thread rests 2 ms after it has put in fewer than 1,024 cells, so that the cells of a few groups enter together |
| `container-rest-trial.txt` | `ab.sh 3 before after after-resting` with the log in memory; `after-resting` is the change with `rest-trial.patch` |
| `ci-x86-disk.csv`, `ci-x86-memory.csv` | `ab.sh 3 before after resting` on the CI runner, the log on its disk and in memory (`/dev/shm`); `before` is `1f5c8ce`, the development branch just before the change, and `resting` the change with `rest-trial.patch` |
| `ci-x86-valkey.csv` | Valkey with `appendfsync always` on the same runner and disk, the two `SET` rows from clients that wait for each reply, after the same million writes, three rounds |
| `instructions.sh` | Counts the instructions of `commit_cost` on macOS |
| `laptop-instructions.txt` | `instructions.sh before/commit_cost after/commit_cost`: instructions and cycles a commit of one key costs in the process |

## What it says

**The profile.** Of the server's samples, the tree thread has 42%, the
serving thread 39% and the writing thread 19%. A fifth of the tree
thread's went to cutting nodes above the leaf again and building their
index again (`split_internal`, and `KeyIndex::new` over a node's
children), and a sixth to growing vectors (`do_rallocx`). Two fifths of
the serving thread's are in `Poll::poll`.

**Instructions a commit, in the process** (a million keys among 1.6
million, so 3 commits in 8 make a new key at first):

| cells enter the tree | before | after |
|---|---|---|
| after each group of 8 | 62,649 | 41,244 |
| after each group of 64 | 55,175 | 39,323 |
| groups of 8, once 512 cells wait | 50,537 | 39,438 |
| groups of 64, once 512 cells wait | 49,720 | 38,904 |
| after each group of 8, every commit an overwrite | 32,957 | 32,900 |
| after each group of 64, every commit an overwrite | 31,069 | 31,054 |

**In the container, log on its disk**, three rounds:

| | before | after |
|---|---|---|
| `SET`s a second, 8 clients | 45,589 / 43,946 / 44,004 | 46,926 / 46,838 / 45,076 |
| tree thread, ticks over those 200,000 | 95 / 102 / 101 | 71 / 72 / 78 |
| whole server | 398 / 414 / 417 | 372 / 374 / 391 |
| `SET`s a second, 64 clients | 123,839 / 121,877 / 110,132 | 121,581 / 122,624 / 120,120 |
| tree thread, ticks over those 200,000 | 70 / 75 / 80 | 54 / 55 / 56 |
| whole server | 171 / 176 / 190 | 160 / 158 / 166 |
| `GET`s a second, 50 clients sending 16 at a time | 1,250,782 / 1,318,392 / 1,226,242 | 1,297,017 / 1,280,410 / 1,287,001 |
| `SET`s a second, sent the same way | 415,455 / 412,371 / 392,773 | 413,565 / 401,445 / 412,201 |
| tree thread, ticks over that million | 222 / 228 / 235 | 217 / 224 / 220 |

**Log in memory**, three rounds:

| | before | after |
|---|---|---|
| `SET`s a second, 8 clients | 91,659 / 93,197 / 93,897 | 99,602 / 107,527 / 107,875 |
| tree thread, ticks | 91 / 88 / 87 | 68 / 70 / 68 |
| whole server | 336 / 332 / 333 | 291 / 288 / 279 |
| `SET`s a second, 64 clients | 143,575 / 147,059 / 135,501 | 132,100 / 139,082 / 131,579 |
| tree thread, ticks | 71 / 70 / 71 | 56 / 55 / 56 |
| serving thread, ticks | 72 / 68 / 74 | 81 / 79 / 83 |
| whole server | 171 / 166 / 172 | 163 / 160 / 166 |
| `GET`s a second, 50 clients sending 16 at a time | 1,317,523 / 1,282,051 / 1,310,616 | 1,143,511 / 1,276,324 / 1,302,083 |
| `SET`s a second, sent the same way | 450,045 / 446,628 / 468,384 | 425,894 / 427,350 / 465,983 |
| tree thread, ticks over that million | 208 / 209 / 201 | 215 / 214 / 196 |

- **The tree thread does 20 to 30% less for a write from clients that
  wait for each reply**, and a commit that may make a new key takes 29
  to 34% fewer instructions. Overwrites cost what they did.
- **From 8 clients the writes a second rose**, 2 to 7% on the disk and
  9 to 15% with the log in memory.
- **From 64 clients they did not.** On the disk the rate is where it
  was. With the log in memory it is 3 to 8% lower in these three
  rounds, and lower in thirteen of the seventeen rounds made in memory
  that day (the trial's included), while the server as a whole used
  less processor time: the tree thread gave up 15 ticks and the serving
  thread, which looks for work for a while before it sleeps, took 9
  more. In this container one client program fills one of the two
  processors. Why less work for one thread took a little from the rate
  there was not found. Whether the rate rises where four threads and a
  client share four processors is for the release machines to say.
- **`GET`s and writes sent many at a time are where they were**, within
  what the runs differ by.

**The rest trial**, log in memory, three rounds
(`container-rest-trial.txt`):

| | before | after | after, resting |
|---|---|---|---|
| `SET`s a second, 8 clients | 90,621 / 85,837 / 91,954 | 100,452 / 106,045 / 105,988 | 87,108 / 94,340 / 91,324 |
| whole server, ticks | 345 / 349 / 333 | 291 / 290 / 287 | 245 / 222 / 234 |
| `SET`s a second, 64 clients | 123,916 / 154,440 / 134,409 | 134,048 / 135,593 / 127,714 | 140,845 / 143,062 / 140,944 |
| whole server, ticks | 183 / 163 / 175 | 164 / 163 / 173 | 146 / 145 / 146 |
| serving thread, ticks | 77 / 65 / 73 | 82 / 78 / 82 | 65 / 63 / 66 |

Resting, the server used 11 to 23% less processor time and
answered 64 clients 5 to 10% faster than without, and 8 clients 11 to
14% slower, for a reason not found. Not taken.

**On an x86 CI runner with 4 processors**, three rounds each
(`ci-x86-*.csv`), `SET`s a second:

| | before | after | after, resting | Valkey, `appendfsync always` |
|---|---|---|---|---|
| 8 clients, log on disk | 70,348–73,421 | 71,480–72,860 | 58,190–63,131 | 32,626–34,935 |
| 64 clients, log on disk | 107,239–111,982 | 96,200–113,572 | 100,000–104,767 | 114,351–120,482 |
| 8 clients, log in memory | 82,001–84,211 | 83,403–84,890 | 85,470–87,260 | |
| 64 clients, log in memory | 111,794–114,943 | 110,193–115,207 | 115,009–117,096 | |
| 50 clients sending 16 at a time, disk | 325,309–331,345 | 324,992–332,005 | 325,839–328,731 | |

- **The change takes the tree thread's time down here too**: over
  200,000 writes from 8 clients, 212–218 ticks before and 159–186
  after; from 64, 153–160 and 128–140. **The rate does not move.**
  With four processors the tree thread is not what the writes wait
  for: the two serving threads use the most time, about 250 ticks each
  over 200,000 writes from 8 clients, most of it looking for work
  before they sleep.
- **The rest trial slows 8 clients on the disk by 12 to 20%**, and
  64 clients there were below `before` in all three rounds
  (100,000–104,767 against 107,239–111,982). In memory it was 0 to 6%
  faster on both rows. With the log on the disk, the writing thread's
  time over the 8-client row rose from 88–89 ticks to 106–115 with the
  rest; why was not found. Still not taken.
- **Beside Valkey on the same disk**, Umbrachyx answers 8 clients that
  wait for each reply about twice as fast (median 72,280 against
  33,653) and 64 clients about an eighth slower (median 103,681 against
  119,904). The 64-client row is the one issue #68 is about.
