# Umbrachyx — concept

This is the working concept. It is expected to change. When a part of it is
settled, that part moves into a decision record and this page points to it.

## One line

A database that assumes the caller cannot be trusted. Every write can be
undone, every read is recorded, and both of those facts are backed by
machine-checked evidence. It runs at memory speed.

## Why another database

Most databases are built on four assumptions:

1. **A caller who has logged in can be trusted** with everything its role
   allows.
2. **A write is final.** Undoing one means a person restoring a backup.
3. **Privileges start broad** and a person narrows them by configuration.
4. **Correctness is shown by age**, by how many years the database has run.

AI agents break all four. They are fast and numerous, they make mistakes, and
a prompt injection can hijack them. So logging in is no longer a reason for
trust. Agents also write more than a person can review one change at a time,
and the people setting their privileges cannot narrow them all correctly. And
a new database has no years to point to.

## Where it starts, and where it is going

It starts from two things: **the history of every value, and memory
speed**. They are what exists today, and what the measurements and the
tests are about.

Where it is going is **a database an AI agent would choose to work
against**. An agent is not a person at a screen. It keeps no memory from
one session to the next, it reads, computes and writes with other work in
between, it retries, it guesses when something is left unsaid, and
everything it reads costs it context. So the measure is less how many
operations a second than **how cheap one round of read, try and check is,
and how cheap a mistake is**.

| What an agent is like | What it needs of a database | Today |
|---|---|---|
| Fast, many, sometimes wrong | Mistakes that cannot reach production: a branch of its own, a person's approval, undo | Built |
| Can be hijacked | Privileges narrow by structure; no way to write to production at all | Built |
| No memory across sessions | Who changed a value and why, kept with the value and asked of it | Built |
| Computes from what it read a while ago | A write that states its premise ("8 if it is still 3") or its intent ("add 5"), refused at once when the premise is gone | Not built: a stale premise is caught only when the change is approved |
| Fills gaps by guessing | A database that does not guess: conflicts stop, and erased, removed and never-set are told apart | Built |
| Reads wording poorly | Refusals in fixed words | Built over the Redis protocol |
| Pays for every byte it reads | Small answers, in pages, and only what changed | Partly: counts per table for a change waiting; large diffs are not paged |
| Probing by failing is costly | Asking what its token allows before trying | Built for MCP (`permissions`), after 0.3.0 |
| Moves on while a change waits | Reading the decision and its reason later, by itself | Built for MCP (`status`), after 0.3.0 |
| Sends again after a timeout | A write that is safe to send twice | Not built |
| May leak what it reads | Reads recorded as writes are | Built: every read under a token is in the log with its holder, keys and time; a person who may approve everything asks who read what (`UMBRA.READS`, the MCP `reads` tool). A replica, which cannot record them, refuses reads under a token |
| Acts on what the documentation says | Documentation that is run, limits that are written down, and the losing numbers published | Built |

The rows marked "not built" are the direction after the first release;
their order is not settled.

### What speed means changes

This project is built by a person and an AI agent together, and the
second yardstick came out of that. The person asked for what experience
with databases teaches one to ask for: keep the history, and be fast,
counted in operations a second and set next to Valkey. The first release
is held to that, and the tables say where it is met and where it is not.

Then the agent was asked to write the page that introduces the database,
and it did not open with history or with speed. It opened with a write
nobody had looked at, and with a branch where being wrong costs nothing.
Asked why, its answer was that it is the one who writes: history and
operations a second are good to have, and whether a mistake can reach
production decides whether it can work at all. Asked what speed is to an
agent, it said: **not how many operations a second, but how cheap one
round of read, try and check is.**

What people ask of a database is what the past taught them. An agent has
no such past: it meets the database new in every session, and what it
asks for is what its next hour of work needs. Both are kept. Operations a
second stay in the tables, because a database for hot operational data
has to be fast in the old sense too. The round trip is the new measure,
and it is what the direction above is ordered by: a write refused at once
when its premise is stale saves a whole round; an answer of two lines
where two thousand were sent saves most of the cost of the check; a
mistake that waits on a branch costs one more round and no damage.

It is not measured yet. Measuring it means giving an agent a task against
the database and counting what the task took: calls, bytes read, rounds
before the result was right, and what a wrong attempt left behind
(see "How 'better' will be measured").

## Prior art

Each of the ideas here already exists somewhere. What does not yet exist is
the combination at memory speed.

| System | What it keeps | What it lacks for this purpose |
|---|---|---|
| Dolt | Commits, branches, merges and cell-level diffs over MySQL | Not built for memory-speed access; history records the author only, not the reason or the approver |
| Datomic | Immutable facts per attribute (effectively per cell) | No branch or merge; not SQL |
| TerminusDB | History per fact, with branch and merge | Graph model; not aimed at hot operational data |
| XTDB | Bitemporal history per document | Per record, not per cell; no branch or merge |
| SQL:2011 system-versioned tables (MariaDB, SQL Server, Db2) | Past versions of each row | No branch, merge, diff or provenance |
| Postgres audit extensions (pgMemento, supa_audit) | A trigger-written log of row changes | Bolted on after the fact; costs write speed |
| Redis / Valkey | Memory speed | No history at all |
| Amazon MemoryDB | Memory speed, with every write in a durable log replicated across availability zones before it is acknowledged | The log serves recovery only: past values cannot be read, diffed or branched; a managed cloud service only |
| Irmin | A git-like store as a library | A library, not a database server |

## Architecture sketch

```
write ─▶ (1) append-only log, synchronous, on disk   ← "committed" once written here
             │  carries who / why / approved-by
             ▼
         (2) in-memory persistent tree (current state) ← reads and writes served here
             │  asynchronous
             ▼
         (3) content-addressed store (git-like)        ← commits, branches, diffs, past states
```

- **(1) is the truth.** A write is acknowledged once it is in the log. If the
  process crashes, (2) and (3) are rebuilt from (1). This closes the gap that a
  purely asynchronous "memory first, persist later" design leaves open, where
  a crash loses recent writes and the history silently misses them.
- **(2) and (3) are the same structure.** The in-memory state is an immutable
  Merkle tree. A change creates new nodes only along the changed path and
  shares everything else with the previous version. Then:
  - a commit is one root hash,
  - a branch is one more pointer to a root, with no copying,
  - a diff walks two roots and descends only where the hashes differ, so its
    cost grows with the size of the change rather than the size of the data,
  - persisting to (3) means writing out the nodes that are not on disk yet.
- **Not everything has to fit in memory.** Hot branches stay in memory. Cold
  ones are read from (3) when needed. This tiering is designed in from the
  start, not added later.

## Granularity

```
commit (when / who / why / approved by)
 └ table
    └ record   ← a leaf of the tree is a record
       └ cell  ← inside the leaf: per-cell "last changed by / at / because"
```

The leaves are records, which keeps the tree, diffs and sync cheap. Inside
each leaf, every cell records its own last change, so "who changed this value,
and when?" is answered directly and diffs can mark changed cells.

**Retention is chosen per column.** For example:

| Column kind | Example | History |
|---|---|---|
| Must never be lost | Paid currency, items | Every change, kept |
| Changes often, matters in aggregate | Stamina | Compacted to one entry per interval |
| Ephemeral | Position | Current value only, no history |

The same record can mix all three. The record-level version list still runs
through every column.

## Sync and scale

Fast writes and "every node always sees the same value" pull against each
other. The speed of light sets a floor on how fast a remote node can confirm a
write. So the strength of consistency is chosen per kind of value:

1. **Strongly consistent (currency, items).** Each owner, such as a player,
   has a home node that commits their writes. Most writes therefore touch one
   node and stay fast, and double-spending is ruled out.
2. **Mergeable (leaderboards, counters).** These use CRDTs: each node applies
   writes locally, and the replicas converge without coordination.
3. **Anti-entropy.** Nodes compare root hashes, and when the roots differ they
   descend only into the subtrees that differ. This is the same Merkle
   structure that serves the history, so the structure chosen for history is
   also what makes sync cheap.

## Interface

- **The core is key/value.** A small core is easier to make fast and easier to
  verify. A SQL layer is built on top of it afterwards, following the
  layered approach FoundationDB showed works.
- **MCP from the start, with every tool scoped by capability.** Adding tools
  must not widen what a hijacked agent can reach. A capability states which
  data, until when and for what purpose, and it can only be narrowed when it
  is handed on. Agent writes always land on a branch.

## Deleting what must be deleted

Keeping every change forever makes two things worse: a leak exposes past
values as well as current ones, and a request to delete personal data cannot
be honoured by rewriting history.

The answer is **crypto-shredding**. Values are encrypted under a key per
subject, such as a player. To erase a subject, its key is destroyed. The
history keeps its shape (what changed, and when), and the content becomes
permanently unreadable. Fully homomorphic computation over the encrypted
values is not attempted. It is still too slow, so the line between what can be
computed over encrypted values and what cannot will be drawn explicitly.

## Non-goals

- Being the fastest database at everything. "Fast enough at memory speed",
  together with full history, is the claim.
- Competing with Postgres on general-purpose breadth.
- Being a cache. A committed write is durable.
- Claiming safety because an AI wrote it. The claim rests on the evidence.

## How "better" will be measured

| Compared with | Measure |
|---|---|
| Redis / Valkey | p99 read and write latency |
| Dolt | Speed of history, diff and merge |
| Postgres with audit triggers | Effort and write cost for the same history |
| All of them | **What a hijacked agent can damage or leak**, a measure existing databases are rarely tested against |
| All of them | **What one round of read, try and check costs an agent**: for a set task, the calls, the bytes read, the rounds until the result is right, and what a wrong attempt left behind. Not measured yet |

## Open questions

- Is the time model transaction time only, or bitemporal? The current plan is
  transaction time only, with room left to add valid time later.
- What does a capability token look like (macaroon-style attenuation,
  biscuit, or something of its own)?
- How do retention policies interact with branches? Is a compacted column
  still diffable across the compaction point?
- What is the merge conflict model? It can be richer than git's: constraint
  and foreign-key violations can be detected, not only overlapping edits.
- What is the first deterministic-simulation target: the log, the tree, or
  sync?
- **Do rules have history too?** History makes it possible to keep logic
  that depends on past data inside the database instead of in application
  code. "A player who has had an account before gets no first-time bonus" is
  one query rather than a side table the application maintains. If the rule
  itself is versioned, a decision's provenance can name the version of the
  rule that produced it, and "why was this decided that way?" stays answerable
  after the rule changes. How rules are stored, versioned and referenced from
  provenance is still open.
- **What is kept after a subject is erased, and who declares it?**
  Crypto-shredding makes an erased subject's past values unreadable, so they
  cannot be used to treat that person differently when they come back. Doing
  so would also break the promise the erasure made. Some legitimate purposes
  still need a trace, such as stopping repeated abuse of first-time bonuses.
  The proposal is that such a trace is a minimal, one-way value, for example a
  hashed device identifier. It would be declared per column as "retained after
  erasure" together with its purpose, so the boundary between what is erased
  and what is kept can be audited rather than assumed. What a declaration
  contains, and what may be declared, is still open.
