# Changelog

## Unreleased

- **A log opens faster.** Opening let 65,536 cells wait beside the tree
  before putting them in, which rebuilt most of the tree dozens of times
  for a log over a million keys; up to 1,048,576 now wait, and the tree
  made is the same. Opening a log of five million `SET`s with history
  took 12.7 s where it took 16.1 on a 4-processor Linux CI runner
  (−21%, every round), peaking at 3.66 GB where it peaked at 3.81.
  `docs/decisions.md`, under "Opening a log puts its cells in once".
- **The thread that writes does less for each `SET`.** A serving thread
  seals the value of a `SET` to a table with history itself, once the
  store has sealed for the key's subject, as it already did for
  `plain-async` puts. Naming a commit hashes its fields in place and
  copies the fixed-size ones as arrays; every name is the same as
  before. On a 4-processor x86 CI runner, 50 clients sending 64 `SET`s
  at a time were served 9.2% faster (429,000 to 469,000 a second, every
  round) and, with the fixes of the review, 11.8% faster on a second
  runner (281,000 to 314,000); clients that wait for each reply moved
  between −3.9% and +4.4%. A `SET`
  whose value was sealed under a key erased meanwhile is sent again for
  the store to seal, so clients see no new error. `docs/decisions.md`,
  under the serving threads (#68).
- **A `SCAN ... MATCH` pattern is matched in time linear in the key.**
  The matcher tried every way each `*` could stretch, so a pattern such
  as `*?*?*?*?*?*?*?*?*?*?*?*?*?*?x` took about a second for one 30-byte
  key, on the serving thread. It now keeps only the last `*` to go back
  to, and answers the same for every pattern; the same matcher finds
  which recorded listings a key may have come back in.
- **Reads are recorded.** Every read made under a capability token (an
  MCP session, or a Redis connection that sent `AUTH`) is a record in
  the log: the token's holder, the time, the branch or revisions, the
  command or tool, and the key, or for a listing what it asked and how
  many keys it returned; never a value. A read is answered without
  waiting for its record, which goes to disk with the next write, or
  alone within 100 ms: a crash can lose only read records not yet
  synced. A read whose record cannot be kept is refused. Reads without
  a token are not recorded, and a `GET` without one costs what it did;
  one under a token costs about 9% more. Writes carry the reads noted
  before them, and reads are synced alone only once the oldest has
  waited 100 ms, so with a token reading 100,000 times a second a
  `SET`'s answer took what it did, and at 1.3 million a second its 99th
  percentile half a millisecond more. `UMBRA.READS KEY <key> | HOLDER <holder>` and the
  MCP `reads` tool say who read what, to a token that may approve every
  key and to no other. Compaction, replicas, backups and the export keep
  them. Every command and tool that reads is recorded, `UMBRA.PENDING`,
  `UMBRA.DECISIONS`, `UMBRA.BACKUP`, `UMBRA.REPLICATION`, a conflicting
  `UMBRA.APPROVE` and the MCP `status` and `permissions` among them, and
  so is a read the token refused, marked refused with the key asked for;
  the caller is told the same words as before. A diff's two revisions
  are fields of their own. A run of reads names its holder, branch and operation once:
  about 30 bytes a `GET` in the log and 39 in memory. A replica cannot
  record reads, so it refuses those made under a token; reads without
  one are answered there as before. A connection without `AUTH`
  may ask `UMBRA.READS` where the server does not require
  authentication, as it may read everything. The log format stays
  version 4, and older logs open as before; **a log holding reads cannot
  be opened by an earlier version, so upgrade replicas before their
  primary.** Only the newest 32 MiB of reads are held in memory; older
  ones are read from the log when asked about, and `UMBRA.READS` asks
  without the store or a sync, a page looking at a million reads at
  most. A read whose own record would pass 64 KiB is refused; a
  record the log refuses leaves its reads held again. `docs/agents.md`;
  `docs/decisions.md`, "Reads are recorded".
- **The same write sent twice counts once.** The MCP `commit` tool takes
  an optional `once`, and `SET` takes `ONCE id`: a name the writer
  chooses per write, such as a UUID. Sent again by the same writer, after
  a timeout or a lost answer, the write is not made again and is answered
  with the first commit (`already_written: true` from the MCP tool), also
  after a restart, on a replica and from a restored backup; the same name
  with another write is refused. The name is kept in the log with the
  commit. **The log format is now version 4**: logs written before still
  open, but a log written by this version cannot be opened by an earlier
  one. Tables without history (`put`, `plain`, `plain-async`) take no
  `once` yet. `docs/agents.md`; `docs/decisions.md`, "Writes sent again
  (`once`)".
- **A compacted store is backed up and restored with its base.** The
  base is copied beside the backup's copy of the log as `base-N`,
  checked against the copy's header when the backup is checked or
  restored, and moved into place before the log on restore. A backup
  taken before a compaction is refused further additions, left as it
  was and still restorable. `docs/decisions.md`, "Compaction" (#4).
- **`umbrachyx compact` shortens the log of tables that keep no
  history.** With the store closed, every record so far becomes a base
  beside the log, which keeps each key's last put and every other
  record as it was, and the log goes on after it; record numbers and
  the chain are unchanged. On a laptop, five million puts over a
  million keys went from a 455 MB log to a 90 MB base, and opening from
  2.6 to 2.8 s to 0.6 to 0.7 s. A replica that holds fewer records than
  the cut is refused with `COMPACTED`. `docs/decisions.md`, "Compaction" (#4).
- **Replies to durable `SET`s go out after each sync, not after the
  last one queued.** The thread that writes woke the serving threads
  only once it had written every group queued, so a group already on
  disk waited for the syncs behind it; now it wakes them after each
  group, and only those with `SET`s out. On a 4-processor x86 CI runner,
  with the log on disk and clients that wait for each reply, 16 to 256
  clients were served 24 to 38% faster. `docs/decisions.md`, under the
  serving threads (#68).
- **A write copies less of the tree.** A child of an internal node held
  its node and that node's last key, each counted; it now holds only the
  node, and the parent's key index, which lookups already route by,
  holds the keys. A write that changes one key copies, and later drops,
  about 32 counted things per internal node above it instead of 64. On
  a laptop a history commit in groups of 16 took about a tenth less
  time when every write overwrote a key and about a twentieth less with
  new keys among them. Over the Redis protocol on an x86 CI runner the
  rates and processor time did not change measurably. Node hashes and
  the tree's shape are unchanged (#68).
- **A serving thread with 32 or more connections waiting for their
  `SET`s to be written sleeps instead of looking for more work.** The
  thread that writes wakes it when the replies are ready. On 4-processor
  x86 CI runners, with the log on disk, 64 and 128 clients that wait for
  each reply were served 4 to 13% faster, and from 128 clients the server
  used 12 to 25% less processor time; 8 to 32 clients were served as
  before. `docs/decisions.md`, under the serving threads.
- **Reads over the Redis protocol ask the token too.** A connection that
  sent `AUTH` is answered what its token may read, as the MCP session
  answers the same token; until now `AUTH` bound only its writes, and it
  read every key and its history. `GET`, `TYPE`, `TTL` and
  `UMBRA.HISTORY` of a key outside the token are `NOPERM`, in the same
  words whether or not the key holds a value. `SCAN`, `UMBRA.CELLS`,
  `UMBRA.DIFF`, `UMBRA.LOG` and `UMBRA.TABLES` leave out what the token
  cannot read, and a `SCAN` cursor, `next` and `more` count only its
  keys. `UMBRA.PENDING` and `UMBRA.DECISIONS` show a token that may
  approve everything and any other token its own branch's, with the
  keys and tables of a change counted as far as that token reads, and a
  change it reads no key of not listed. A token its holder kept off a
  branch is refused a listing of it whatever the branch holds, and a
  diff by a commit's id whether or not the commit exists. An expired token is refused. **A `SET` with `NX`,
  `XX`, `IFEQ` or `GET` now needs a token that reads the key as well as
  writes it** (`NOPERM` otherwise): whether such a write is made says
  what the key holds, and a token that only writes learned values that
  way. `UMBRA.BACKUP` and `UMBRA.REPLICATION` are answered to a
  connection that sent `AUTH` only if its token may approve.
  **`--require-auth` now refuses reads without `AUTH` as well as
  writes** (`NOAUTH`), those two commands included; `PING` and `AUTH`
  are still answered. A connection without `AUTH`
  to a server not started with `--require-auth` reads everything, as
  before. A read from a token as `umbrachyx token issue` and `narrow`
  make it is decided from what the token allows, taken out of it once,
  and tested to be what biscuit decides; a token that holds anything
  else is decided by biscuit for every read, at about 18 µs. On a busy
  laptop, 50 clients sending 16 `GET`s at a time got 1.54 million a
  second with `AUTH` and 1.64 million without, where they got 1.52 and
  1.54 million before, when a read did not ask the token (medians of 36
  rows each, single rows from 0.6 to 2.0 million;
  [`bench/results/2026-12-14-reads-ask-the-token/`](bench/results/2026-12-14-reads-ask-the-token/);
  [`docs/decisions.md`](docs/decisions.md), "The server"). A read of a
  branch the token's holder kept it off, or a diff with a side there, is
  refused as `the token does not reach a branch this request touches`,
  over the Redis protocol and in the MCP session; it was refused in the
  words for a write to `main`.
- **A busy machine no longer refuses a valid token, and a token built to
  be expensive is refused before it is evaluated.** Checking a token had
  50 ms on the wall clock, and running out was reported as `the token is
  not valid`. A check takes about 20 µs, but with four busy threads for
  each processor a thread was kept waiting longer than that about once in
  25,000 checks, and each time a valid token was refused. Time is no
  longer limited. What a token may cost is counted from what it carries
  when it is read: its facts, and the combinations of facts its rules and
  checks could be tried against. A token over the bound is refused as
  `the token asks for more work than one check may take`, at `AUTH`
  (after `WRONGPASS`) and when an MCP session starts. Until now such a
  token was evaluated first: 1.2 kB with a check joining 30 facts five at
  a time held a thread for 13.8 s whatever the time limit, since biscuit
  looks at the clock only between steps. Tokens as `umbrachyx` issues and
  narrows them are far under the bound, and the token format is
  unchanged. A check that gives no answer for lack of time, which should
  not happen now, says `the check did not finish in time; send the
  request again`, and is `TRYAGAIN` over the Redis protocol, not `NOPERM`.
- **A write that makes a new key costs the tree less.** The nodes
  above the leaf a new key lands in are no longer cut again, nor their
  index rebuilt, when they end where they did, which is nearly always;
  and the leaf rebuilt around the key is given its room at once. A
  commit of one key, three in eight of them new, takes 29 to 34% fewer
  instructions in the process (62,649 to 41,244 with cells entering the
  tree 8 at a time); overwrites cost what they did. In a Linux
  container with 2 processors the tree thread used 20 to 30% less
  processor time for `SET`s from 8 and 64 clients that wait for each
  reply. From 8 clients the `SET`s a second went from 43,946–45,589 to
  45,076–46,926; from 64 they did not move beyond what the runs differ
  by, 110,132–123,839 and 120,120–122,624
  (`bench/results/2026-12-11-a-new-key-costs-the-tree-less/`).
  On an x86 CI runner with 4 processors the tree thread's time fell
  the same way and the rate did not move from 8 clients or from 64.
  Not measured on the release machines yet. The tree's shape and
  hashes are unchanged.
- **The MCP `history` and `diff` tools answer a page at a time.** An
  agent holds everything it reads as context, and both tools answered
  with every change at once. An answer is now 50 rows unless the call
  gives `limit` (200 at most), ends early once it reaches about 64 KiB,
  and carries two new fields: `more`, whether rows remain, and `next`,
  to send back as the new argument `after` for the page that follows
  (`null` on the last page). `next` names commits, not a position: a
  history goes on after the commit of the last change shown, and a diff
  keeps comparing the two commits its first page compared, so writes
  made meanwhile neither repeat a row nor skip one. It allows nothing:
  the token is asked again on every page, and an `after` naming commits
  the call's own arguments do not lead back to is refused. **A caller
  that read the whole answer in one call must now follow `next`.** With
  100,000 changes to a key the first answer went from 14.3 MB to 7,291
  bytes and from 227–741 ms to under a millisecond; with a diff of
  100,000 keys, from 7.7 MB to 3,779 bytes and from 1.6–4.7 s to
  30–86 ms, on a laptop busy with other work
  (`bench/results/2026-12-11-mcp-pages/`). Each page of a diff works
  the diff out again, about 30 ms for 100,000 keys. The server's
  `UMBRA.*` commands are unchanged.
- **An agent's write can say what it expects a key to hold: `only_if` on
  the MCP tools `commit` and `put`.** `"only_if": {"key": K, "value": V}`
  makes the write only if `K` still holds `V`: on the agent's branch for
  a commit (on `main` before its first commit, which is what the branch
  starts from), and in a table that keeps no history for a put. A key
  that holds nothing matches no value; `"only_if": {"key": K, "absent":
  true}` is how to ask for "only if the key does not exist" (below). A
  refusal writes nothing, not the branch
  either, and says so, with the key and what it holds now, which is the
  value to try again from. The token must be allowed to read the key,
  as for `get`: otherwise the call is refused before anything is
  compared, the same whether the value was guessed right or wrong, so a
  write cannot be used to learn a value. A commit still goes only to
  the token's branch. In the library, `Store::commit_if` and
  `Store::put_if` do the same without a committer. Its speed has not
  been measured.
- **The MCP `diff` tool asks the token about both sides.** Each row
  holds a value from `from` and a value from `to`; the token was asked
  whether it may read the key on `to` only. It is now asked about both,
  and a side named by a commit's id is asked about on every branch, so a
  token whose holder kept it off a branch is shown nothing from that
  branch. A key readable on one side only is left out, and so is a
  table in `omitted_tables`. Tokens as `umbrachyx` issues and narrows
  them read every branch alike and see the same diffs as before.
- **An agent can ask what became of its change, and what its token
  allows.** Two MCP tools, neither taking arguments. `status` answers for
  the agent's own branch: whether its change is waiting, approved or
  rejected, and for each decision who made it, why, and the merge commit
  of an approval, so an agent that moved on while a change waited reads
  the rejection's reason when it comes back. `permissions` answers from
  the token: who holds it, the branch its writes go to, whether it reads
  and writes, the key prefix and columns left after any narrowing, when it
  expires, and the declared tables it reaches with whether each is written
  with `commit` or `put`. Neither can be pointed at another agent's
  branch, `status` names no key, and `permissions` names no table the
  token does not reach. The token format and the log are unchanged: the
  reason for a decision was already recorded.
- **A write can say what it expects the key to hold: `SET key value IFEQ
  comparison-value`, as Valkey 8.1 takes it.** The key is set only if it
  holds the comparison value when the write is applied; a key that holds
  nothing is not set. The reply is `OK`, or nil if the key was not set.
  With `GET` the reply is what the key held before instead, set or not:
  the key was set if that is the comparison value, and otherwise it is
  the value to try again from. The comparison is made by the thread
  that applies writes, in order with every other write, so of the
  clients that read one value and each write another, exactly one is
  answered `OK`. It works on every kind of table; on a plain-async
  table such a `SET` is answered only once it is on disk, unlike the
  others there. Other `SET` options (`EX`, `GET` alone) are still
  refused. In the library, `Writer::send_if` and
  `Writer::put_if` do the same for a commit and for puts. Its speed has
  not been measured.
- **A write can say the key must not exist yet, or must exist: `SET key
  value NX` and `SET key value XX`, as Valkey takes them.** Until now a
  precondition could only name a value, and a key that holds nothing
  equals no value, so "create this only if nobody has" could not be
  said: claiming a slot, or creating a record once. With `NX` the key
  is set only if it holds nothing; with `XX` only if it holds a value.
  The reply is `OK`, or nil if the key was not set. `NX` with `GET`
  replies what the key held before instead: nil says the key was set,
  and a value is what was in the way. The key is looked at by the
  thread that applies writes, in order with every other write, so of
  the clients that create one key, exactly one is answered `OK`; on a
  plain-async table the answer waits for the disk, as with `IFEQ`.
  `NX`, `XX` and `IFEQ` exclude each other (a syntax error, as in
  Valkey). A key that was removed, or whose value was erased with its
  subject, holds nothing. `XX` with `GET` is refused with the other
  options not taken: the reply would be the value replaced, which a
  write that was made does not carry back yet. In the library,
  `Expected` now says what the key holds with `Holds::Value`,
  `Holds::Nothing` or `Holds::Anything` in place of a `value` field.
  Its speed has not been measured.
- **An agent can create a key only if nobody has: `"only_if": {"key": K,
  "absent": true}` on the MCP tools `commit` and `put`.** The write is
  made only if `K` holds nothing where `only_if` looks: the agent's
  branch for a commit (`main` before its first commit), a table that
  keeps no history for a put. If it holds a value, nothing is written
  and the result says `nothing was written: "K" holds "V" on <branch>,
  where only_if expected it to hold nothing. Read it again and retry
  from what it holds.` `value` and `absent` cannot be given together,
  `absent` can only be `true`, and a `null` value is refused with what
  to send instead, not read as absent. Whether a key holds anything is
  a read: the token must be allowed to read the key, as for `get`, and
  is refused the same way whether or not the key holds a value. In the
  tool schema, `only_if` now requires only `key`.
- **Writes with history sent many at a time cost the writing thread
  less.** The thread that applies commits no longer works out a key's
  fingerprint for every value it seals, hashes a commit's name in one
  call, places a commit in its table by the first bytes of its name,
  and no longer looks every key up among the cells on their way into
  the tree. In a Linux container with 2 processors, `SET`s sent 64 at a
  time from 50 clients went from 400,240–423,819 a second to
  470,146–479,846; on a laptop, where the disk decides, from
  203,874–211,730 to 207,297–218,962; on an x86 CI runner, from
  227,998–231,107 to 268,745–273,935, and to a table without history
  from 629,921–650,830 to 756,430–774,893
  (`bench/results/2026-12-09-less-work-for-the-writing-thread/`). Not
  measured on the release machines yet. Commit names and the log are
  unchanged.
- **Both threads that write a table with history do less per batch.**
  Cells waiting beside the tree are changed in place when no reader
  holds the old version, instead of copying the path each time, and the
  tree thread learns what each key held on the same walk that puts the
  batch in. On a shared CI runner (AMD EPYC 7763), `SET`s sent 64 at a
  time from 50 clients went from 203,252–206,996 a second to
  227,842–243,813; the rows bound by the disk did not move. Not measured
  on the release machines yet.

## 0.3.0

Backups, read-only followers and faster writes, on the single node of
0.2.0. A later version still opens the log an earlier one wrote; the key
file and the `UMBRA.*` commands may still change. Measured for release
on 2026-12-07 on AWS and Google Cloud at commit `b42f862`
(`bench/results/2026-12-07-aws-m6id.xlarge/`,
`bench/results/2026-12-07-gcp-n2-standard-4/`, and with the client on a
machine of its own `bench/results/2026-12-07-aws-two-machines/`); the
commits after it change documents and the version number only. Every
robustness test passed on both machines.

What changed against 0.2.0 on the release machine: writes with history
from 8 clients 1.6 times as many (43,346 a second), sent 64 at a time
2.3 times (197,883); a `plain-async` table's writes from one client 2.0
times (58,038) and sent 64 at a time 2.2 times (1,239,926), ahead of
Valkey's `everysec` on every row once the client has a machine of its
own; opening five million writes with history 31.3 s where it took
57.5. Slower: one client's write with history, about 5% against the
commit measured before cells entered the tree on a thread of their own,
since each write now wakes that thread (issue #57); and a `SCAN` asked
for while writes pour in takes up to 10 ms where it took up to 4.

- **A change waiting names a hundred tables at most.** `UMBRA.PENDING`
  named every table a change touched; a change whose keys hold no `/`
  counts each key as a table, and a change of a million keys answered
  with 19 MB. It now names the hundred tables with the most keys, and
  adds `keys` (every key the change touches) and `tables_more` (the
  tables left out). The answer for that change is 2 KB, and took
  338–415 ms where it took 564–637 ms
  (`bench/results/2026-12-07-pending-names-a-hundred-tables/`).
- **Listing the changes waiting no longer walks each branch.**
  `UMBRA.PENDING` walked every commit on a branch to say who wrote its
  change, and held every write meanwhile: with five million commits on
  a branch it took 3.2–3.5 s, and now 616–684 ms; asked while writes
  pour in, the slowest write went from 1.2–1.4 s to 374–483 ms.
  Approving and rejecting a change no longer walk it either
  (`bench/results/2026-12-02-pending-without-walking-the-line/`).
- **Naming a commit by its branch no longer walks the branch.** A
  diff to `bench`, or from `bench~3`, listed every commit on the
  branch first, and held every write meanwhile: with five million
  commits an empty `UMBRA.DIFF` took about 4 s, and now 23 to 26 ms.
  Asked while writes pour in, the slowest write went from 1.9–2.0 s to
  157–164 ms
  (`bench/results/2026-12-02-whole-tree-questions-while-writing/`).
- **A commit is held in 64 bytes less.** It fits the allocator's
  256-byte class where it took one of 320. After three and a half
  million `SET`s a server held 8.8% less, 2,228,812–2,241,616 KiB where
  it held 2,448,416–2,458,140
  (`bench/results/2026-12-02-a-commit-in-fewer-bytes/`).
- **Writes to a table that keeps its history are faster, sent many at
  a time about twice.** The cells commits write now wait beside the
  tree and enter it together, put in by a thread kept for that, where
  each group of writes paid for its own walk down the tree and its own
  copies of it, and its answer waited for them. A write is read back
  the moment it is answered, as before. On a CI runner with four
  virtual processors, durable `SET`s from 8 clients went from
  22,873–23,063 a second to 31,990–33,069, from 64 clients from
  47,037–48,508 to 59,666–62,054, and sent 64 at a time from
  104,493–113,475 to 218,150–247,249. It costs 32 bytes a write (755
  held where 723 were), 1 to 8% of `GET`s sent 16 at a time after many
  small writes (in Linux containers; 1.3% in six rounds measured
  again), and a `SCAN` asked for while
  writes pour in takes up to 10 ms where it took up to 4. A log of
  three million `SET`s opens in 7.7 to 7.9 s where it took 14.0
  (`bench/results/2026-12-01-cells-enter-the-tree-together/`).
- **Sealing and opening a short value take about a fifth less.** Two of
  the eight block encryptions a 32-byte value cost depended only on
  its key and were made for every value; they are made once a key now.
  Sealing 32 bytes went from 95–97 ns to 76–79 on a CI runner and
  opening from 109–111 to 93–94. At 4,096 bytes a laptop is about 5%
  slower and the runner the same to 3% slower. Sealed bytes are
  unchanged (`bench/results/2026-11-30-cmac-subkeys-once/`).
- **Up to 48 MiB of writes to plain-async tables may be answered and
  not yet on disk, where it was 4 MiB.** A failure can lose that much
  of them at most, and still never more than `--sync-every` of them in
  time. Sent many at a time to a slow disk, a write that found no room
  waited for it: on a CI runner, writes sent 64 at a time went from a
  median of 685,401 a second to 1,047,669, and the wait of one in a
  hundred from 78–154 ms to 5.6–7.1
  (`bench/results/2026-11-30-ci-runner-bound-on-held-puts/`).
- **A `SET` to a plain-async table that arrives as a sync begins no
  longer queues behind it.** Two or three puts for each sync found the
  turn just taken, joined the queue and waited for as long as the disk
  took. On a CI runner whose syncs took 19 to 39 ms, the slowest write
  from 64 and 256 clients was 1.0 to 5.1 ms in eight rounds of eight
  (`bench/results/2026-11-30-ci-runner-puts-queued-behind-a-sync/`).
- **A `SET` to a plain-async table no longer waits for the sync of
  the ones before it.** Once every `--sync-every`, and whenever 4 MiB
  was held ahead of the disk, no write was answered for as long as the
  disk took. A put that comes during a sync is now held beside the
  store and answered, and the held puts are written once they are half
  of what may be held. On a CI runner of four virtual CPUs the slowest
  write from 64 clients went from 94–97 ms to 3.0–4.3 in three rounds
  of four, and writes sent 64 at a time from 773,000–807,000 a second
  to 983,000–1,035,000; on a laptop, from 1,283,000–1,294,000 to
  1,682,000–1,898,000
  (`bench/results/2026-11-26-puts-through-a-sync/`). What a plain-async
  table promises is unchanged.
- **A `GET` copies its value once.** It is opened straight from where
  it is stored into the bytes that are sent, where it was copied to be
  shared, opened into new memory, and copied twice more on the way out.
- **A write to a new subject on a plain-async table no longer waits for
  the key file.** The subject's key is held with the put and written
  before it, with one write for all the keys held, where each new
  subject synced the key file at once. On one laptop, writes with a
  subject for every key: 690 a second to 39,300–40,000 from one client
  (`bench/results/2026-11-26-laptop-new-subjects/`).
- **The map of tables that keep no history hashes a key once and
  writes a short value over where it is.** On one laptop, writes to a
  plain-async table sent 64 at a time: 1,190,000 to 1,280,000 a second
  with 32-byte values; other rows and reads the same
  (`bench/results/2026-11-26-laptop-plain-map/`).
- **A `SET` to a plain-async table is held by the thread that read
  it.** It was handed to the one thread that writes and the serving
  thread woken with the answer. A serving thread now seals the value
  and holds the put itself, those of one connection together, and
  answers at once; it still goes to the thread that writes if it would
  have to wait. On one laptop: 42,500 to 64,000 writes a second from one
  client, 145,000 to 221,000 from eight, 1,000,000 to 1,200,000 sent 64
  at a time (`bench/results/2026-11-25-laptop-plain-async/`). What a
  plain-async table promises is unchanged.
- **A socket that said it has no more is not read again until it says
  otherwise.** A connection waiting for its `SET`s to be written was
  read each time the thread that writes finished a group, to hear only
  that nothing had arrived: one system call a `SET` for nothing.
- **Sealing and opening a value set its key up once.** The store puts
  AES-SIV together from RustCrypto's `aes`, `cmac` and `ctr` itself,
  where it used their `aes-siv`, which expands a key for every value.
  The bytes are the same, and the tests hold them to `aes-siv`'s. On
  one laptop a value of 32 bytes is sealed in 56–57 ns where it took
  185–191, and opened in 72–73 where it took 181–196
  (`bench/results/2026-11-25-laptop-siv/`).
- **Backup and restore.** `umbrachyx backup <directory>` copies the log
  and the keys as they are at one moment, and adds only what was written
  since when run again; `umbrachyx restore <directory>` writes a new
  store from it and checks every record on the way; `umbrachyx backup
  <directory> --check` makes the same checks and writes nothing, to ask
  whether a backup would restore without restoring it. Both read the
  backup's copy of the log a megabyte at a time, not whole: on one
  laptop, for a backup of 1,000,000 SETs, 8 MB where it was 590 MB
  (`bench/results/2026-11-25-laptop-restore/`). A restored store is
  written beside its place and moved there when it is whole, so a
  restore that is stopped leaves no store with only some of its
  records, and one made there meanwhile is not replaced. A backup stopped
  part way stays what it was before. An erasure reaches a backup with
  the next one begun after it. `umbrachyx serve --backup-to <directory>
  [--backup-every <seconds>]` keeps such a backup up to date while the
  server runs: a backup holds the moment it began, the log is copied a
  part at a time between writes, and no client can ask for one or name
  the place. `UMBRA.BACKUP` says to any client how many of the store's
  records the backup holds, how long ago the last one ran to its end
  and whether backups fail, and not where it is kept or why one failed;
  `umbrachyx backup --status [--host <address>] [--port <port>]` asks it
  from the command line and exits with 1 if backups fail.
- **A server that follows another.** `umbrachyx serve <branch> --follow
  <host:port>` serves a restored backup of another server as its
  replica: it asks that server, on the port it was given with
  `--feed-replicas-on <port>`, for the
  records after the ones it holds, answers reads with the same commits
  under the same ids, and refuses writes with `READONLY`.
  `UMBRA.REPLICATION` says how far it is, and why it stopped if it did;
  `umbrachyx replication [--host <address>] [--port <port>]` asks a
  running server the same from the command line, opens no log, and
  exits with 1 if a replica stopped or cannot reach its primary, or a
  primary refuses writes because no replica keeps up. Both say how
  many records the log held once its last erasure was written, and a
  server that feeds replicas how many are asking now and how many of
  those hold fewer: of the replicas asking, not of every copy there is.
  A replica holding another log, more records than its primary, or
  records its primary does not hold is sent nothing. For trials:
  measured once on separate machines
  (`bench/results/2026-11-26-aws-replicated/`).
- **TLS between a server and its replicas, and keys that travel on
  it.** `--replication-cert`, `--replication-key` and `--replication-ca`
  name three PEM files: the server's certificate, its private key, and
  the certificate of the authority that signed the other servers'. Given
  to both, the servers speak TLS 1.3 on the replicas' port, each shows
  its certificate, and neither answers one whose certificate that
  authority did not sign; a replica also requires its primary's to name
  the host in `--follow`. On such a connection a replica is sent the
  keys of subjects first written after its backup, and reads them.
  Without the options nothing between the servers is encrypted, no key
  is sent, and `serve` says so when it starts. `UMBRA.REPLICATION` has
  `encrypted`. A replica sent values whose key was destroyed before it had
  them asks for everything through the erasure, up to 16 MiB at once.
  Not yet handled: more than that between a value and its erasure
  (`TOOFAR`), and an erased subject written again in the same answer as
  one erased for good; either stops the replica, which then has to be
  made again from a new backup.
- **A replica that keeps current values only.** `umbrachyx serve
  <branch> --follow <host:port> --current-values-only` holds in memory
  every value as it is now and nothing of the past, so what it holds
  does not grow with every write: 40 bytes for a SET to a key it
  already has, against 676 for a replica that keeps the history (one
  laptop). It answers `GET` and `SCAN` as before and every question
  about the past with `NOHISTORY`. Its log on disk is whole: started
  without the option it answers those too.
- **Opening a store takes less memory.** The log is replayed a record
  at a time instead of decoded whole first: a store opened from a 107 MB
  log held 1,313 MB right after opening and now holds 946 MB, in the
  same time (one laptop). A log that is refused is left as it was
  found, a torn tail included.
- **Answering a write only once a replica holds it.** `umbrachyx serve
  --feed-replicas-on <port> --wait-for-replica <seconds>` holds each
  answer until a replica has said the write is on its disk. A write no
  replica held in time is answered `NOTREPLICATED` (it is in this
  server's log); the writes after it are answered `NOREPLICA` and not
  written, until a replica holds everything. Puts to `plain-async`
  tables do not wait.

## 0.2.0

The first tagged version: a single node, to try the design on. From this
version on, a later version opens the log this one wrote; the layout of
the log may still change. The key file kept beside the log and the
protocol extensions (`UMBRA.*`) are not stable yet. Measured for release
on 2026-11-17 on AWS and Google Cloud at commit `20b1673`
(`bench/results/2026-11-17-aws-m6id.xlarge/` and
`bench/results/2026-11-17-gcp-n2-standard-4/`); the commits after it
change documents and the version number only.

- **A durable log is the truth.** A write is acknowledged only once it is
  synced to an append-only log (except to a table declared `plain-async`,
  below); the tree and the history are rebuilt from
  it on open. Group commit puts many writers into one sync.
- **History for every value.** Commits record who, why and who approved;
  branches, diffs, three-way merges (conflicts are detected, not resolved)
  and reverts work on a Merkle prolly tree.
- **Engines per table.** A table can be declared to keep only its latest
  values, held in a HAMT, for about a fifth of the memory per write.
  Tables without a declaration keep their full history.
- **Tables that keep no history.** A table declared `plain` holds the
  current value of each key and nothing else: no commits, no branches, no
  review, one value read on every branch, changed in place. Declared
  `plain-async`, a `SET` is answered before it is on disk and written
  within `--sync-every` milliseconds (a second by default); a power cut
  loses the last writes answered and nothing else. An agent's token still
  decides which keys it may write there, through the MCP `put` tool or
  the server's `SET`.
- **Erasure.** Values are encrypted per subject (AES-SIV); destroying a
  subject's key makes its values unreadable while the shape of the history
  stays.
- **A server for one branch** that speaks enough of the Redis protocol
  (RESP2: `GET`, `SET`, `PING`, `SCAN`, `TYPE`, `TTL`) for existing
  clients, plus `UMBRA.LOG`, `UMBRA.HISTORY`, `UMBRA.CELLS`, `UMBRA.DIFF`,
  `UMBRA.BRANCHES` and `UMBRA.TABLES` for the history. It listens on
  127.0.0.1 only.
- **An MCP session for agents**, authorized by biscuit capability tokens:
  an agent reads only what its token allows and writes only to its own
  branch, never to `main`. [`docs/agents.md`](docs/agents.md) lists what a
  hijacked agent was tested not to be able to do.
- **A command-line tool**, `umbrachyx`, for the log, keys, tokens, tables
  and the server. [`docs/demo.md`](docs/demo.md) walks through it.
- **Robustness tests**: the server killed mid-write 100 times, the log
  killed 1,000 times, and 10,000 deterministic simulation seeds, on Linux
  and Windows in CI.
- **Numbers**, with the slower rows included, are in
  [`docs/comparison.md`](docs/comparison.md) and
  [`bench/results/`](bench/results/).
