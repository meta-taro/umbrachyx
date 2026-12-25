# Umbrachyx

**An in-memory database that keeps every change as history, where an AI
agent's writes wait on a branch until a person approves them.**

- **Every change is kept**, with who made it, why, and who approved it,
  to branch, diff, merge and undo: per key and per cell, the way git
  keeps files.
- **Reads never wait for writes.** While 50 clients write durably, a `GET`
  answers in tens of microseconds, about 26 times sooner than Valkey with
  every write synced, on the machine releases are measured on.
- **Agents write only to their own branch.** An agent's capability token
  names its branch; nothing it holds can write to `main` or approve a
  change. [`docs/agents.md`](docs/agents.md) lists what a hijacked agent
  was tested not to be able to do. The one exception is chosen table by
  table: a table declared to keep no history has no branches, and there
  the token decides only which keys.
- **A person sees a list of changes waiting, reads the diff, and approves
  or rejects.** What is approved is the diff that person saw: anything
  the agent wrote after it is refused, not merged unseen.
- **Nothing acknowledged is lost.** Killed mid-write 1,100 times with
  2,669,829 writes acknowledged on the release machine, and put through
  more than 580,000 simulated restarts after power cuts and disk faults:
  not one acknowledged write went missing. A table can be declared to
  answer before the disk instead (`plain-async`); then a failure loses
  its last second of writes and nothing else, and no other table is
  affected.

It is not a faster Valkey everywhere. In three runs on the release
machine, with the history kept, one client reads about 1.5 times as many
values a second as with Valkey and writes durably about 1.4 times as
many, and 8 writers get 1.7 times as many writes through; 50 readers get
9% fewer. From 64 writers at once it gets about 1.5 times fewer writes
through, writes sent 64 at a time about 3.3 times fewer, and keeping
history costs far more memory (about 620 bytes a write against 16). A
table declared to keep no history is the kind of table Valkey is: with
reads in the load it does 1.7 to 2.1 times what Valkey does. With writes
alone, one that answers before the disk, as Valkey's default does, is
ahead of it on every row once the benchmark's client has a machine of
its own (1.6 to 1.7 times from 64 clients up); one that syncs every
write is ahead from one and 8 clients and 2 to 7% behind from 64 up. All
of these are in [the same tables](#numbers-so-far) as the rows where
Umbrachyx is ahead, measured on AWS and Google Cloud against Valkey,
PostgreSQL and Dolt, with the raw output published.

**Two yardsticks.** Operations a second, next to Valkey, is the one
experience with databases teaches a person to ask for, and the tables
below hold Umbrachyx to it. The other came from the AI agent this
project is built with: to an agent, speed is less how many operations a
second than how cheap one round of read, try and check is, and how cheap
a mistake is. The first release is measured by the first; the direction
after it is ordered by the second
([`docs/concept.md`](docs/concept.md), "Where it starts, and where it is
going").

The same in one page, in English and Japanese:
<https://meta-taro.github.io/umbrachyx/>.

## How a change gets in

```
agent ──writes──▶ its own branch ──waits──▶ a person: list ▶ diff ▶ approve ──▶ main
                                                              └──▶ reject (kept, with why)
```

1. **A person issues the agent a token** for one branch, some keys and
   columns, a purpose and an expiry (`umbrachyx token issue`). The agent
   reaches the database through MCP (`umbrachyx mcp`) or the Redis
   protocol with `AUTH <token>`.
2. **The agent commits to its branch**, each commit with a reason.
   Production (`main`) does not change.
3. **The person asks what is waiting.** `UMBRA.PENDING` lists each
   change: who wrote it and why, how many keys it touches in which
   table, and whether it would conflict with what `main` did meanwhile.
   `UMBRA.DIFF` shows it key by key.
4. **The person approves or rejects**, with a token that may approve and
   cannot write (`UMBRA.APPROVE`, `UMBRA.REJECT`). An approval is a
   merge into `main` that names the approver; a rejection is kept with
   its reason. A conflict merges nothing and names the keys.

A database viewer can do steps 3 and 4 as a screen:
[dbboard](https://github.com/meta-taro/dbboard) has a tab for it. From
the command line they are `umbrachyx diff` and `umbrachyx merge
--approved-by`, as in the quick start below and in
[`docs/examples/`](docs/examples/).

## Install

There are two ways today. There is no package for `dnf`, `apt` or
Homebrew and no prebuilt binary yet.

| Way | What it needs |
|---|---|
| **The container image**, `ghcr.io/meta-taro/umbrachyx` ([In a container](#in-a-container)) | Docker, on amd64 or arm64. It holds the server and the command-line tool. |
| **From source**, `cargo build --release` in a checkout ([Quick start](#quick-start)) | Rust through [rustup](https://rustup.rs), which fetches the version this repository pins (1.98.0); on Linux and macOS also a C compiler and `make`, for the memory allocator. The binary is `target/release/umbrachyx`. |

Where it has been run, and what was run there:

| System | What ran |
|---|---|
| Ubuntu 24.04 on x86-64 (AWS and Google Cloud) | Built from source; every benchmark and robustness test, at each release |
| Ubuntu on x86-64 (GitHub's runner) | Built from source; all tests and the robustness tests, on every change |
| Windows Server on x86-64 (GitHub's runner) | The same tests and robustness tests, on every change |
| macOS 26 on Apple silicon | Built from source and the tests run while developing; not in CI |
| The image (Debian 12) on amd64 and arm64 | Started, written to, killed, started again and read back, on every change |
| Fedora, RHEL and its relatives, other distributions | Not tried. The image should run wherever Docker does; nobody has built it from source there yet |

## Quick start

Five minutes, with the command-line tool: write, let an agent change a
branch, read the diff, and merge it as a person.

```console
$ cargo build --release && export PATH="$PWD/target/release:$PATH"
$ export UMBRACHYX_DB="$PWD/quick.log"
$ umbrachyx table pos latest --who you --why "positions need no past"
declared pos latest
$ umbrachyx commit main player/42/gems=100 pos/42/x=10 --who you --why "first data"
committed 186dd36a0364 to main
$ umbrachyx branch agent/support --from main
created agent/support from main
$ umbrachyx commit agent/support player/42/gems=150 --who agent:support --why "ticket 8812"
committed 63d11a6ea0f1 to agent/support
$ umbrachyx diff main agent/support
~ player/42/gems: 100 -> 150
$ umbrachyx merge main agent/support --who you --why "checked ticket 8812"
merged fae80a1d255d
$ umbrachyx history main player/42/gems
2026-11-11T07:43:46Z  fae80a1d255d  150  by you  "checked ticket 8812"
2026-11-11T07:43:45Z  186dd36a0364  100  by you  "first data"
$ umbrachyx history agent/support player/42/gems
2026-11-11T07:43:45Z  63d11a6ea0f1  150  by agent:support  "ticket 8812"
2026-11-11T07:43:45Z  186dd36a0364  100  by you  "first data"
```

- **Declare a table before its first write.** `pos` keeps only its latest
  values; once a table has keys, its engine can no longer be declared
  and `table` refuses. Undeclared tables keep their history.
- **Not every table needs a past.** `umbrachyx table session plain --who
  you --why "sessions need no past"` declares one that keeps none: no
  commits, no branches, no review, each key just holds its current value,
  written with `SET` or `umbrachyx put session/1/token=abc`. Declared
  `plain-async` instead, a `SET` is also answered before it is on disk
  and written within a second, as Valkey does with `appendfsync
  everysec`. What each kind of table keeps and gives up is in
  [`docs/decisions.md`](docs/decisions.md#tables-that-keep-no-history-plain-and-plain-async).
- **`umbrachyx backup <directory>` copies the log and the keys as they
  are at one moment**, and `umbrachyx restore <directory>` writes a new
  store from the copy. Running it again adds what was written since;
  `umbrachyx backup <directory> --check` says whether the backup would
  restore, without restoring it. A
  subject erased since has no key in the backup afterwards; older copies
  of the backup still do, so keep them only as long as an erasure may
  take. `umbrachyx serve --backup-to <directory>` keeps the backup up
  to date while the server runs, without holding writes for the copy;
  `umbrachyx backup --status` asks that server how many records its
  backup holds and whether backups fail. Both are in versions from 0.3.0
  on ([`docs/decisions.md`](docs/decisions.md#backup-and-restore)).
- **A second server can follow the first and answer reads.** Restore a
  backup on another machine and start it with `umbrachyx serve <branch>
  --follow <host:port>`; the first server is started with
  `--feed-replicas-on <port>`, a port to open to its replicas only. The replica asks for the records it lacks, holds
  the same commits under the same ids, and refuses writes with
  `READONLY`; `UMBRA.REPLICATION` says how far it is, and `umbrachyx
  replication --port <port>` prints the same for a running server and
  exits with 1 if its replication is not going well. Given a
  certificate, its key and an authority's certificate each
  (`--replication-cert`, `--replication-key`, `--replication-ca`, PEM
  files you make), the two servers speak TLS 1.3, answer nobody whose
  certificate that authority did not sign, and the replica is sent the
  keys of subjects first written after its backup. Without them nothing
  between the servers is encrypted and no key is sent: such a subject
  stops the replica, which says so. Started with
  `--current-values-only` as well, a replica keeps in memory only the
  values as they are now: after two million SETs over a million keys it
  held 193 MB where one that keeps the history held 1,432 MB (one
  laptop, both servers on it), and it answers questions about the past
  with `NOHISTORY`; its log on disk is whole all the same. Still for
  trials: a replica far behind can
  still be stopped for good by erasures it missed (16 MiB or more
  between a value and its erasure, or an erased subject written again
  next to one erased for good). Measured once on separate machines (a
  primary and one, two and four replicas on `m6id.xlarge`, a client
  with 8 virtual CPUs,
  [`bench/results/2026-11-26-aws-replicated/`](bench/results/2026-11-26-aws-replicated/)):
  the replicas answered 247,961, 452,243 and 657,152 reads a second
  (Valkey's 192,576, 367,354 and 641,189), and while eight clients
  wrote, 217,431, 417,112 and 634,102 (Valkey's 88,425, 180,869 and
  356,469); a replica had a write 0.14 to 0.15 ms after it was answered
  at the median, as Valkey's had. Writes from many clients are where it
  loses: from 256, 38,849 to 53,385 a second against Valkey's 129,129
  to 136,937, and with a replica's disk waited for 34,903 to 37,424
  against 69,114 to 72,060. Started with
  `--wait-for-replica <seconds>`, the first server answers a write only
  once a replica holds it; killed in the middle of writes, every write
  it acknowledged was on the replica (100 rounds, 72,964 writes, both
  servers on one laptop; over TLS with every write to a new subject,
  100 rounds, 23,596 writes; on the release machine, 1,273,673 writes in
  plain text and 532,457 over TLS). In versions from 0.3.0 on
  ([`docs/decisions.md`](docs/decisions.md#replication-being-built)).
- **`umbrachyx export` prints the whole log as JSON Lines**, one record a
  line, to search with `jq` or `grep`:
  `umbrachyx export | jq 'select(.who == "agent:support")'`.
- **On `main`, a merge is the change.** It is credited to whoever merged;
  the agent's own commit, with its reason, stays on its branch.
- Here the agent is played by hand with `--who`. A real agent gets a token
  for its branch and talks to `umbrachyx mcp`; [`docs/agents.md`](docs/agents.md)
  sets one up. To watch the same history in a viewer, `umbrachyx serve
  <branch>` speaks the Redis protocol with `UMBRA.*` commands for history.
- **[`docs/examples/`](docs/examples/) has three small systems built this
  way**, each run by the tests as written: a game's inventory, a support
  desk, and settings rolled out in stages.
- **A later version opens a log this one wrote**, from 0.2.0 on. The key
  file kept beside the log, which values encrypted per subject need, and
  the `UMBRA.*` commands may still change.

### In a container

The server alone, with its log on a volume. Each version's image is
published for amd64 and arm64 (`ghcr.io/meta-taro/umbrachyx:0.3.0`;
without a version, the newest); `docker build -t umbrachyx .` in a
checkout builds the same from source.

```console
$ docker run -d --name umbrachyx -p 127.0.0.1:6380:6380 -v umbrachyx-data:/data ghcr.io/meta-taro/umbrachyx
$ valkey-cli -p 6380 set player/42/gems 100
OK
$ valkey-cli -p 6380 umbra.history app player/42/gems
{"branch":"app","changes":[{"approved_by":[],"commit":"0bc77a4dff61","erased":false,"time_us":1794570631599977,"value":"100","who":"unauthenticated","why":"SET"}],"key":"player/42/gems","more":false}
```

- **Publish the port to `127.0.0.1` only, as above.** Whoever reaches the
  port reads every value and its history without a token, and nothing on
  the connection is encrypted. `-p 6380:6380` would open it to the
  network the machine is on.
- **The volume holds the log and, next to it, the keys.** Keep both
  together: without its keys a log cannot be read. A container killed
  mid-write loses nothing it acknowledged; the next one on the same
  volume starts from the log.
- **Clients write to a branch**, `app` unless `-e UMBRACHYX_BRANCH=<name>`
  says otherwise, made from `main` on the first start.
- **Options for `serve` go after the image**, for instance
  `umbrachyx serve --public-key ed25519/… --require-auth` to answer reads
  and take writes only from connections that `AUTH` with a token.

Umbrachyx is meant to read and write at memory speed. Behind every value sits
its full history: when it changed, from what, to what, who changed it, why,
and who approved the change. That history is kept per record and per cell,
and you can branch it, diff it and merge it, the way git handles files.

The name comes from *umbra* (shadow) and *tachyon* (the hypothetical particle
faster than light). The current value is the light. Its history is the shadow
that is already there before the light arrives.

> **Status: 0.3.0.** A core with one server taking the writes, so the
> design can be tried: a durable log, a tree with branches, diffs and merges, values
> encrypted per subject so that a subject can be erased, a command-line
> tool, a server for one branch that speaks enough of the Redis protocol
> for existing clients and answers questions about the history, and an MCP
> session through which an agent reads only what its capability token
> allows and writes only to its own branch
> ([`docs/agents.md`](docs/agents.md) shows what a hijacked agent cannot
> do). [`docs/demo.md`](docs/demo.md) walks through all five questions
> below with it. A first comparison with Valkey and Dolt,
> and what it shows still needs work, is in
> [`docs/comparison.md`](docs/comparison.md). A later version opens the
> log this one wrote; the key file and the `UMBRA.*` commands may still
> change. Every write goes to one server; a second server can follow it
> and answer reads, and a backup can be kept while it runs, both still
> for trials (above): try it and measure it, and do not make it the only
> copy of data you need.
> The design starts at [`docs/concept.md`](docs/concept.md).
> What each version added is in [`CHANGELOG.md`](CHANGELOG.md).

## Numbers so far

One machine, the one every release is measured on: an EC2 `m6id.xlarge`
in Tokyo (four virtual CPUs, 16 GiB, Ubuntu 24.04, the logs on its local
NVMe disk), three runs on 2026-12-07 at commit `b42f862`, the version
0.3.0, the median in each cell. Synthetic data, 32-byte values,
1,000,000 keys present
([`bench/results/2026-12-07-aws-m6id.xlarge/`](bench/results/2026-12-07-aws-m6id.xlarge/)).

First, tables that keep their history, which is what a table does unless
it is declared otherwise. Every write on every side is on disk before it
is acknowledged (Valkey with `appendfsync always`, PostgreSQL as it
ships). PostgreSQL reads and updates one row by its primary key with
prepared statements; it keeps no history, and is here as the database
without one. Valkey keeps only the current value too.

| A second, unless it says otherwise | Umbrachyx, with history | Valkey | PostgreSQL | Against Valkey |
|---|---|---|---|---|
| `GET` while 50 clients write: median / p99 | **0.023 / 0.49 ms** | 0.59 / 0.97 ms | 0.19 / 0.83 ms | **~26× sooner** |
| `GET`s while 50 clients write | **24,004** | 1,845 | 3,984 | **~13× more** |
| `GET` p99 with 10,000 connections | **100 ms** | 141 ms | | **~1.4× sooner** |
| `GET` p99 with 5,000 connections | **51 ms** | 100 ms | | **~2.0× sooner** |
| `GET` p99 with 1,000 connections | **8.6 ms** | 12.7 ms | | **~1.5× sooner** |
| `GET`s, one client | **55,310** | 37,864 | 27,513 | **~1.5× more** |
| Durable writes, one client | 9,458 | 6,804 | **11,061** | **~1.4× more** |
| Durable writes, 8 clients | **43,346** | 26,212 | 33,549 | **~1.7× more** |
| `GET`s, 50 clients | 145,349 | **160,256** | 69,715 | 9% fewer |
| `GET`s, 50 clients sending 16 at a time | 1,062,699 | **1,248,440** | | 15% fewer |
| Durable writes, 64 clients | 67,797 | **100,351** | 42,503 | **~1.5× fewer** |
| Durable writes, 256 clients | 76,104 | **117,855** | 32,021 | **~1.5× fewer** |
| Durable writes, 50 clients sending 64 at a time | 197,883 | **648,508** | | **~3.3× fewer** |
| The same on a server with fewer keys, without and with a capability token | 179,905 / 45,348 | | | |
| Diff of 10 changes in two commits, vs Dolt | **2.4 µs** | | | Dolt: 306 µs (1,000,000 records) |
| Loading 1,000,000 records, vs Dolt | **3.1 s** | | | Dolt: 7 s |

On `develop`, not yet released, the same machine measured again on
2026-12-22 at commit `518129e`
([`bench/results/2026-12-22-aws-m6id.xlarge/`](bench/results/2026-12-22-aws-m6id.xlarge/)):
durable writes from 64 clients 89,807 a second (91% of Valkey's
98,184), from 256 clients 101,833 (87% of 116,414), from 8 clients
49,751, and sent 64 at a time 298,329 (47% of 640,205). Two read rows
went down: 50 clients sending 16 at a time 980,392 (Valkey 1,219,512),
and `GET`s while 50 clients write 19,365 (Valkey 1,820).

Where Umbrachyx is ahead, the design is why. Valkey answers on one
thread, after the sync of the writes around it; Umbrachyx reads a
published snapshot that a write replaces by swapping one pointer, on
every serving thread at once, so a read never waits for a write and many
connections share the processors. Writes are grouped into one sync, and
the cells a group writes enter the tree together on a thread of their
own: from 8 writers that gives 1.6 times the writes of 0.2.0 (26,706),
and sent 64 at a time 2.3 times (84,221).

Where it is behind, one thread is still the reason: every commit is
applied by a single thread, which hashes it and checks the token, and
the tree's thread puts its cells in. With a million keys and their
history held, writes from separate clients top out near 76,000 a second
and sent 64 at a time near 198,000, however many clients send them;
Valkey appends to a buffer and syncs once for all of them. A capability
token costs each write a further check, three quarters of the rate sent
64 at a time. One client's write is about 5% slower than before the
tree's thread came in, because each write now wakes it
([`bench/results/2026-12-07-aws-two-machines/`](bench/results/2026-12-07-aws-two-machines/));
it is still 1.4 times Valkey's.

Second, tables declared to keep no history, which is the kind of table
Valkey is. A `plain` table still syncs every write before it answers,
and is set against Valkey with `appendfsync always`; a `plain-async`
table answers first and syncs within a second, and is set against
Valkey's default, `appendfsync everysec`. The history column is the
table above again, for the price of the history.

| Writes a second | With history | Plain | Valkey `always` | Plain-async | Valkey `everysec` |
|---|---|---|---|---|---|
| One client | 9,458 | **11,538** | 6,804 | **58,038** | 34,223 |
| 8 clients | 43,346 | **49,652** | 26,212 | **165,700** | 157,604 |
| 64 clients | 67,797 | 95,102 | **100,351** | 150,489 | **165,289** |
| 256 clients | 76,104 | 109,230 | **117,855** | 117,716 | **127,959** |
| 50 clients sending 64 at a time | 197,883 | 637,755 | **648,508** | **1,239,926** | 665,336 |

| Reads and writes mixed, 50 clients, operations a second | With history | Plain | Valkey `always` | Plain-async | Valkey `everysec` |
|---|---|---|---|---|---|
| 95% reads | 142,130 | **176,566** | 85,683 | **185,757** | 107,992 |
| 80% reads | 134,456 | **153,678** | 81,476 | **184,006** | 106,092 |
| 50% reads | 97,073 | **133,442** | 75,799 | **177,720** | 101,072 |

Writes alone, a plain table is ahead of Valkey from one and eight
clients, 5 to 7% behind from 64 and 256, and 2% behind sent 64 at a
time. A plain-async table is ahead of Valkey's `everysec` from one
client (1.7 times), from 8 (5%) and sent 64 at a time (1.9 times), and
behind from 64 and 256 in this table; but in those rows the benchmark's
client, one thread on the same four processors, used 0.91 to 0.99 of a
processor against both servers, so they say how fast the client went.
With reads mixed in, every kind of table is ahead: a plain table does
1.8 to 2.1 times what Valkey does with `always`, a plain-async table 1.7
to 1.8 times what it does with `everysec`, and a table that keeps its
history 1.3 to 1.7 times `always`. The mixed rows are sent by one
program for both servers (`bench/mixed.sh`), one command at a time from
each of 50 clients.

**With the client on a machine of its own** (an `m6id.2xlarge` with 8
virtual CPUs, the same day, the same commit), the rows that measured the
client measure the server
([`bench/results/2026-12-07-aws-two-machines/`](bench/results/2026-12-07-aws-two-machines/)):

| Writes a second, the client on another machine | Plain-async | Valkey `everysec` | With history | Valkey `always` |
|---|---|---|---|---|
| One client | **17,024** | 14,824 | 5,151 | 5,161 |
| 8 clients | **96,787** | 83,153 | 17,046 | **25,556** |
| 64 clients, a client of 4 threads | **266,596** | 153,775 | 58,748 | **86,881** |
| 256 clients, a client of 4 threads | **266,454** | 166,445 | 86,790 | **133,120** |
| 50 clients sending 64 at a time | **967,820** | 709,408 | 150,580 | **613,685** |
| `GET`s, 50 clients sending 16 at a time | **1,332,667** | 1,102,840 | 666,001 | **1,141,552** |

A plain-async table is ahead of Valkey's default on every one of these
rows, by 1.6 to 1.7 times from 64 clients up, where its two serving
threads take the writes Valkey's one thread takes. A table that keeps
its history is level from one client and behind from 8 up. One client
over the network gets fewer writes through than on the server's own
machine, from both servers: the round trip is most of each write.

Starting again after five million writes takes 31.3 s when the keys
keep their history (57.5 s in 0.2.0) and 2.8 s when they are in a plain
table: the log keeps every write of both (655 MB and 455 MB), and the
history is what takes the time to rebuild. `umbrachyx compact`, run
with the store closed, brings the puts to a plain table down to each
key's last: on a laptop the same 455 MB came to 90 MB and opened in 0.6
to 0.7 s instead of 2.6 to 2.8 s
([`bench/results/2026-12-18-laptop-compact/`](bench/results/2026-12-18-laptop-compact/));
the release machines have not measured it yet. A table that keeps its
history is not shortened. A backup of a compacted store holds the base
too; a backup taken before compacting is kept as it was, and the next
goes to a new place.

The second machine a release is measured on, a Google Cloud
`n2-standard-4` with a slower disk, gives lower numbers and mostly the
same picture
([`bench/results/2026-12-07-gcp-n2-standard-4/`](bench/results/2026-12-07-gcp-n2-standard-4/)):
with history, one client's and 8 clients' writes 1.5 to 1.6 times
Valkey's, 64 and 256 clients' 16% and 40% fewer, sent 64 at a time 3.2
times fewer, and a `GET` while 50 clients write 38 times sooner at the
median. Two instances of one machine type differ too
([`bench/results/2026-11-17-aws-m6id.xlarge-ab/`](bench/results/2026-11-17-aws-m6id.xlarge-ab/)):
a factor between two servers holds on one machine; a number alone does
not carry over to the next.

Next to noisy neighbours on the same machine (other programs keeping
every processor busy, syncing files on the same disk, churning 70% of
the memory and talking over the network; `bench/colocated.sh`), the
server kept answering, at a seventh to a sixth of its rate: 1,336
durable writes a second from one client instead of 9,558, and 27,840
`GET`s from 50 clients instead of 164,480, with the slowest percent of
those `GET`s at 7.4 ms. Killed 100 times mid-write beside them, it lost
none of 574,878 acknowledged writes. Given 1 GiB of memory and filled
until it could get no more, it stopped saying `memory allocation of
145920 bytes failed`, and all 296,000 writes it had acknowledged were
there when it started again
([`colocated.txt`](bench/results/2026-12-07-aws-m6id.xlarge/colocated.txt)).

A server that keeps a backup while it runs (`--backup-to`) took as many
writes with history as one that does not. A plain-async table sending
64 at a time lost a third of its rate with the backup on the log's own
disk (780,065 a second against 1,245,244, the slowest write 543 to 829
ms), and almost nothing with it on another disk
(`backup-*.csv` in the same folder).

In memory, per key written once and per later overwrite
(`bench/memory.sh`, 200,000 keys, each written twice):

| | A million keys, each written once | Each overwrite after that |
|---|---|---|
| Umbrachyx, history | about 0.8 GB | about 610 to 630 bytes |
| Umbrachyx, latest-value table on a branch | about 0.7 GB | about 580 to 610 bytes |
| Umbrachyx, plain table | about 0.16 GB | 5 to 16 bytes |
| Valkey | about 54 MB | about 16 bytes |

Memory is still where a table with history is furthest behind: about 40
times Valkey's per overwrite, 14 times per key. Valkey keeps only the
current value of each key; Umbrachyx keeps every commit (who, why, when)
and the values it replaced. A plain table keeps neither, and takes about
what Valkey takes per overwrite and 2.9 times per key. A latest-value
table keeps no past on `main`; on any other branch it keeps the cells
the branch wrote, for merges, which is why it saves nothing here, where
the server writes to a branch. Nothing is dropped from a history yet; a
retention policy is designed but not built.

The same server as first measured (2026-11-11), on this machine, a
laptop and a Linux CI runner, with how each number was taken and what it
does not show: [`docs/comparison.md`](docs/comparison.md). The raw
output, machine and versions: [`bench/results/`](bench/results/) (this
run in `2026-12-07-aws-m6id.xlarge/`, 0.2.0's in
`2026-11-17-aws-m6id.xlarge/`, the first in
`2026-11-11-aws-m6id.xlarge/`). The scripts are in [`bench/`](bench/),
and CI runs them against Valkey on every change.

## Robustness

| Test | Runs | Result |
|---|---|---|
| Kill the server with SIGKILL while 16 clients send `SET`s (half pipelined) | 100 | 2,590,671 acknowledged, none lost |
| Kill a primary while it sends to a replica, in plain text and over TLS | 100 each | 1,806,130 acknowledged, every one on the replica |
| Kill a process appending to the log | 1,000 | 79,158 acknowledged, none lost |
| Simulated disk: power cuts tearing writes at any sector, failed syncs, bit flips | 10,000 seeds | 130,306 restarts; every acknowledged record back, 6,647 corruptions and 198 damaged file headers refused |
| Simulated store: commits, branches, merges, reverts, approvals and rejections through crashes and a clock that goes back, with a replica following its log over a link that loses, delays, cuts and flips answers | 10,000 seeds | 596,193 commits, 152,028 restarts, 4,536 approvals, 10,530 rejections; every branch as acknowledged, every rejection kept; the replica never held a record the store did not, and ended with all 459,601 |
| Simulated encrypted store: commits, erasures and failed key file writes through crashes | 10,000 seeds | 406,973 commits, 70,090 erasures, 120,619 restarts; every value as acknowledged, no erased value read again |
| Simulated tables without history: puts answered before they are on disk and writes that wait for it, through failed syncs, crashes and power cuts, with a replica following the log | 10,000 seeds | 432,586 groups of puts answered early, 346,772 writes that waited, 180,642 restarts; 80,795 of them lost the last puts answered early and never anything else |
| Simulated backups: commits and erasures while a backup runs, backups stopped part way, power cuts, restores | 10,000 seeds | 80,202 backups finished and 53,889 stopped part way; 115,061 restores to a finished backup and 13,778 to a stopped one's own moment, each checked against it |
| Simulated keys sent to a replica, some lost, late, cut short or damaged on the way | 10,000 seeds | 563,213 commits, 51,145 erasures, 132,841 keys sent; at the end of 9,820 runs the replica read what its primary reads, and in the others it had stopped and said why |

CI runs all of them on Linux and Windows for every change. The server test
and the simulations were also run against deliberately broken versions
(acknowledging before the write is durable, skipping a sync, misreading
damage) and caught each of them. The table is the run on the AWS release
machine on 2026-12-07
([`bench/results/2026-12-07-aws-m6id.xlarge/robustness.txt`](bench/results/2026-12-07-aws-m6id.xlarge/robustness.txt));
all of it passed the same day on the Google Cloud machine too
([`robustness.txt`](bench/results/2026-12-07-gcp-n2-standard-4/robustness.txt)).
Earlier output: 0.2.0's in
[`bench/results/2026-11-17-aws-m6id.xlarge/robustness.txt`](bench/results/2026-11-17-aws-m6id.xlarge/robustness.txt),
the first on the same machine in
[`bench/results/2026-11-11-aws-m6id.xlarge/robustness.txt`](bench/results/2026-11-11-aws-m6id.xlarge/robustness.txt),
[`bench/results/2026-11-04/robustness.txt`](bench/results/2026-11-04/robustness.txt),
and for the encrypted store
[`bench/results/2026-11-05-sealed/robustness.txt`](bench/results/2026-11-05-sealed/robustness.txt).

Not tested yet: power cuts on real hardware (only simulated), runs longer
than minutes, and writes taken by more than one machine. A replica
following its primary is tested by killing the primary on one machine
and in simulation, and measured once on separate machines
([`bench/results/2026-11-26-aws-replicated/`](bench/results/2026-11-26-aws-replicated/)).
A restart replays the whole log: 31.3 s after five million writes to
tables with history, 2.8 s after as many to a plain table.

## What it is for

The first target is **game operations**: items, in-game currency and player
state. These need memory-speed access, and they also raise questions a plain
cache cannot answer:

- "My item disappeared." *When, and through which change?*
- "This account gained currency it should not have." *By what path?*
- "We granted the wrong reward to everyone." *Undo exactly that grant, and
  nothing else.*
- "Try the new event against real data." *On a branch, without touching
  production.*
- "Delete my account." *Make that player's data unreadable for good, while the
  rest of the history stays intact.*

## Principles

1. **Do not trust the caller.** AI agents are fast, numerous and fallible, and
   they can be hijacked. Every caller holds a scoped capability (which rows,
   which columns, until when, for what purpose), and least privilege is built
   into the structure rather than left to configuration.
2. **Agents write to branches.** A person reviews the diff and merges it. Any
   point in time can be restored.
3. **Every value knows where it came from:** who wrote it, from which session
   or instruction, and who approved it.
4. **Deleting means destroying the key.** Data is encrypted per subject. To
   erase a subject, its key is destroyed: the shape of the history stays, and
   the content can never be read again.
5. **Trust comes from evidence, not age.** Formal models, deterministic
   simulation testing and published test results replace "it has run for
   years".

## Relationship to dbboard

[dbboard](https://github.com/meta-taro/dbboard) is a desktop SQL editor and
viewer from the same author. The two are separate products in separate
repositories. dbboard connects to `umbrachyx serve` as it would to a Redis
server and reads the history with the `UMBRA.` commands described in
[`docs/decisions.md`](docs/decisions.md): a key's history, a diff between
branches or commits, and the list of changes waiting, with approve and
reject. Nothing in those commands is specific to dbboard; any client that
speaks the Redis protocol can send them.

## Working on it

CI runs `cargo fmt --check`, `cargo clippy` and `cargo test` on Linux and
Windows. To run the same three before each commit, enable the hook once per
clone:

```sh
git config core.hooksPath .githooks
```

Commits that touch no Rust or Cargo file skip the checks.

The same hooks keep names and in-house terms out of the repository: every
commit's added lines and message are read against a list of words kept
outside it (`UMBRACHYX_DENY_WORDS`, by default `~/.claude/deny-words.txt`),
a message needs a body saying why, and each comment a commit adds needs one
line under `Comment intent:` saying why it is there. A push is refused while
the list is missing or empty. CI reads each pull request and push against
the same list, kept as a repository secret, without printing the words.
`.githooks/guard.py` holds the checks and `.githooks/test_guard.py` their
tests.

## License

[MIT](LICENSE)
